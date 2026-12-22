//! Foreground client and privacy-preserving session summaries.
use crate::{
    launch::{Handoff, invalid, receive, send},
    recovery::{Recovery, recover},
    store::{State, Store, runtime_root},
    tmux::Tmux,
    wire::{Channel, Control, Decoder, Role},
};
use std::{
    fs,
    io::{ErrorKind, Result},
    path::Path,
    time::Duration,
};
use tokio::{
    process::Child,
    time::{Instant, sleep_until, timeout},
};

#[derive(Debug, Eq, PartialEq)]
pub enum Status {
    Available,
    Busy,
    Unmanaged,
    Expired,
}

pub struct Summary {
    pub id: String,
    pub status: Status,
}

pub(crate) fn status(store: &Store) -> Result<Status> {
    if store.load()?.state != State::Released || store.result()?.is_some() {
        return Ok(Status::Expired);
    }
    let target = Tmux::recorded_upper(store)?;
    if store.claim().is_ok() {
        return Ok(Status::Unmanaged);
    }
    Ok(if target.dead {
        Status::Expired
    } else if target.clients > 0 || store.dir().join("reserved").exists() {
        Status::Busy
    } else {
        Status::Available
    })
}

pub fn list(root: &Path) -> Result<Vec<Summary>> {
    let entries = match fs::read_dir(root) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(vec![]),
        other => other?,
    };
    let mut summaries = vec![];
    for entry in entries {
        let Ok(id) = entry?.file_name().into_string() else {
            continue;
        };
        let Ok(store) = Store::open(root, &id) else {
            continue;
        };
        summaries.push(Summary {
            id,
            status: status(&store).unwrap_or(Status::Expired),
        });
    }
    summaries.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(summaries)
}

pub async fn attach(id: &str) -> Result<i32> {
    attach_with(&runtime_root(), id).await
}

pub async fn attach_with(root: &Path, id: &str) -> Result<i32> {
    let store = Store::open(root, id)?;
    drive(&store, None, None).await
}

// Only stop the client we created. A retained server may still have other panes.
async fn stop(client: &mut Child) {
    if let Some(pid) = client.id() {
        // SAFETY: this child is owned and has not been reaped.
        unsafe {
            libc::kill(pid as _, libc::SIGTERM);
        }
        if timeout(Duration::from_secs(1), client.wait())
            .await
            .is_err()
        {
            let _ = client.kill().await;
        }
    }
}

async fn interrupted(store: &Store, client: Option<&mut Child>) -> Result<i32> {
    let saved = store.result().or_else(|_| store.result()).ok().flatten();
    if let Some(client) = client {
        stop(client).await;
    }
    if let Some(code) = saved {
        return Ok(code);
    }
    eprintln!("HUD control interrupted. Session {}", store.id());
    Ok(125)
}

/// The initial launcher already has a reservation on its inherited socket.
/// Both callers confirm it immediately before starting the tmux client.
pub async fn join(store: &Store, control: impl Into<Handoff>) -> Result<i32> {
    drive(store, Some(control.into()), None).await
}

pub(crate) async fn attach_project(store: &Store, revision: u64) -> Result<i32> {
    let socket = timeout(
        Duration::from_secs(1),
        tokio::net::UnixStream::connect(store.control()),
    )
    .await??;
    drive(store, Some(socket.into()), Some(revision)).await
}

async fn drive(
    store: &Store,
    mut initial: Option<Handoff>,
    mut revision: Option<u64>,
) -> Result<i32> {
    let mut online = initial.is_some();
    let mut client: Option<Child> = None;
    let mut detached = None;
    'connect: loop {
        let (mut control, pending, mut queued) = if let Some(mut handoff) = initial.take() {
            let request = revision.map_or(Control::Attach, Control::ProjectAttach);
            if send(&mut handoff.socket, request).await.is_err() {
                continue;
            }
            (handoff.socket, handoff.pending, None)
        } else {
            // Project lookup must never elect a replacement or replay an
            // ambiguous attempt as an unchecked manual attach.
            if revision.is_some() {
                return Err(invalid());
            }
            match recover(store, client.as_ref().and_then(Child::id)).await {
                Ok(Recovery::ResultCode(code)) => {
                    if let Some(child) = &mut client {
                        stop(child).await;
                    }
                    return Ok(code);
                }
                Ok(Recovery::Managed(socket, first)) => (socket, None, Some(first)),
                Err(e) if !online => return Err(e),
                _ => return interrupted(store, client.as_mut()).await,
            }
        };
        online = true;
        let mut release_pending = pending.is_some();
        let mut decoder =
            pending.unwrap_or_else(|| Decoder::new(Channel::Control, Role::Supervisor));
        let mut deadline = Some(Instant::now() + Duration::from_secs(3));
        loop {
            let message = if let Some(first) = queued.take() {
                first
            } else {
                tokio::select! {
                    result = receive(&mut control,&mut decoder) => match result {
                        Ok(msg) => msg,
                        Err(_) => continue 'connect,
                    },
                    _ = async { sleep_until(deadline.unwrap()).await }, if deadline.is_some() => {
                        let Some(child) = &mut client else {return interrupted(store,None).await};
                        // Another client can have been admitted after our grant expired.
                        // Check this child, never just the session's client count.
                        if child.id().is_some_and(|pid| matches!(Tmux::attached(store,pid), Ok(false))) {
                            let _ = child.kill().await;
                            return interrupted(store,None).await
                        }
                        deadline = None;
                        continue;
                    }
                    status = async {client.as_mut().unwrap().wait().await}, if client.is_some() => {
                        client = None;
                        deadline = Some(Instant::now()+Duration::from_secs(3));
                        detached = Some(status?.success());
                        if send(&mut control,Control::ClientGone).await.is_err() {
                            continue 'connect
                        }
                        continue
                    }
                }
            };
            match message {
                Control::Resumed if client.is_some() => deadline = None,
                Control::Reserved(_) if detached.is_some() => {
                    return interrupted(store, None).await;
                }
                Control::Released if release_pending && client.is_none() && detached.is_none() => {
                    release_pending = false;
                }
                Control::Reserved(ticket) if client.is_none() && detached.is_none() => {
                    let Ok(target) = Tmux::recorded_upper(store) else {
                        // A fast exit may already be queued ahead of cleanup.
                        detached = Some(false);
                        let _ = send(&mut control, Control::ClientGone).await;
                        continue;
                    };
                    if target.dead
                        || target.clients != 0
                        || deadline.is_some_and(|at| Instant::now() >= at)
                    {
                        detached = Some(false);
                        let _ = send(&mut control, Control::ClientGone).await;
                        continue;
                    }
                    if let Some(expected) = revision.take()
                        && !crate::project::Project::load(store)?
                            .confirmed(expected, target.upper_pid)
                    {
                        return Err(invalid());
                    }
                    client = Some(Tmux::attach(store, &target, ticket)?);
                }
                Control::Deny => {
                    if let Some(child) = &mut client {
                        let _ = child.kill().await;
                    }
                    return Err(ErrorKind::WouldBlock.into());
                }
                Control::Detached if detached == Some(true) => {
                    eprintln!("Detached. Session {}", store.id());
                    return Ok(0);
                }
                Control::Detached => return Err(invalid()),
                Control::Retained => eprintln!(
                    "Private tmux targets remain. Check {}",
                    store.tmux().display()
                ),
                Control::End(code) => {
                    let _ = send(&mut control, Control::Receipt).await;
                    if let Some(client) = &mut client {
                        stop(client).await;
                    }
                    if code == 125 {
                        eprintln!(
                            "Session {} ended with status 125 or was interrupted.",
                            store.id()
                        );
                    }
                    if revision.is_some() {
                        return Err(invalid());
                    }
                    return Ok(code.into());
                }
                _ => return Err(invalid()),
            }
        }
    }
}

pub enum ProjectAction {
    // Only the automatic no-match path holds the project lock until Release.
    Launch(Option<fs::File>),
    Done(i32),
}

pub async fn select_project(root: &Path, auto: bool) -> Result<ProjectAction> {
    use ProjectAction::{Done, Launch};
    let mut items = crate::project::candidates(root)?;
    if auto && items.is_empty() {
        let guard = match crate::project::launch_lock(root) {
            Ok(lock) => lock,
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                eprintln!("当前项目正在启动，请稍后重试。");
                return Ok(Done(1));
            }
            Err(e) => return Err(e),
        };
        items = crate::project::candidates(root)?;
        if items.is_empty() {
            return Ok(Launch(Some(guard)));
        }
        // Never hold a lock while waiting for input or a tmux client.
    }
    if items.is_empty() {
        eprintln!("当前项目没有会话。使用 codex-hud-rs 新建。");
        return Ok(Done(1));
    }
    let index = if items.len() == 1 && items[0].ready() {
        0
    } else {
        eprintln!("当前项目的 Codex 会话");
        for (i, item) in items.iter().enumerate() {
            eprintln!("  {:>2}  {}", i + 1, item.describe());
        }
        if !auto && !items.iter().any(|item| item.ready()) {
            eprintln!("使用 codex-hud-rs 新建，或用 codex-hud-rs attach ID 手动接回。");
            return Ok(Done(1));
        }
        let new = if auto { "，n 新建" } else { "" };
        eprint!("输入编号接回{new}，回车取消 > ");
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        if auto && line.trim().eq_ignore_ascii_case("n") {
            return Ok(Launch(None));
        }
        let Some(index) = line
            .trim()
            .parse::<usize>()
            .ok()
            .and_then(|n| n.checked_sub(1))
            .filter(|&i| items.get(i).is_some_and(|item| item.ready()))
        else {
            return Ok(Done(1));
        };
        index
    };
    let target = items.remove(index);
    let id = target.store.id().to_owned();
    target.attach().await.map(Done).inspect_err(|_| {
        eprintln!("会话 {id} 不再可用，请重新选择。");
    })
}

//! Rejoin the lock owner or elect one detached replacement. There is no
//! invocation, release permit or executable argument on this path.
use crate::{
    launch::{background, invalid, receive, send},
    store::{State, Store},
    tmux::Tmux,
    wire::{Channel, Control, Decoder, Role},
};
use std::{
    env,
    io::{ErrorKind, Result},
    process::Command,
    time::Duration,
};
use tokio::{
    net::UnixStream,
    time::{sleep, timeout},
};

pub type ClientId = u32;
pub enum Recovery {
    ResultCode(i32),
    Managed(UnixStream, Control),
    Detached,
}

// An atomic record replacement can race Store's stat/open identity check.
// Repeat the full validation once. Never relax checks on either snapshot.
fn check(store: &Store) -> Result<Option<i32>> {
    let validate = || {
        if let Some(code) = store.result()? {
            return Ok(Some(code));
        }
        if store.load()?.state != State::Released {
            return Err(invalid());
        }
        Tmux::recorded_upper(store)?;
        Ok(None)
    };
    validate().or_else(|_| validate())
}

pub async fn recover(store: &Store, client: Option<ClientId>) -> Result<Recovery> {
    match timeout(Duration::from_secs(3), reconnect(store, client)).await {
        Ok(result) => result,
        Err(_) => Ok(store
            .result()
            .ok()
            .flatten()
            .map_or(Recovery::Detached, Recovery::ResultCode)),
    }
}

fn successor(store: &Store) -> Result<UnixStream> {
    background(
        Command::new(env::current_exe()?)
            .arg("__recover")
            .arg(store.control()),
    )
}

async fn reconnect(store: &Store, client: Option<ClientId>) -> Result<Recovery> {
    loop {
        if let Some(code) = check(store)? {
            // Deliver immediately, even if a crashed owner left work behind.
            if store.claim().is_ok() {
                let _ = successor(store);
            }
            return Ok(Recovery::ResultCode(code));
        }
        // The lock must never cross exec. Only the helper's own claim grants
        // authority to touch the listener, record or tmux server.
        let socket = match store.claim() {
            Ok(owner) => {
                drop(owner);
                successor(store)
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                UnixStream::connect(store.control()).await
            }
            Err(e) => return Err(e),
        };
        if let Ok(mut socket) = socket {
            let mut decoder = Decoder::new(Channel::Control, Role::Supervisor);
            if send(&mut socket, client.map_or(Control::Attach, Control::Resume))
                .await
                .is_ok()
            {
                match receive(&mut socket, &mut decoder).await {
                    Ok(Control::Deny) if client.is_none() => {
                        return Err(ErrorKind::WouldBlock.into());
                    }
                    Ok(Control::Deny) | Err(_) => (),
                    Ok(message) => return Ok(Recovery::Managed(socket, message)),
                }
            }
        }
        // EOF before the first reply may mean the elected process died.
        // Recheck the result and lock within the same recovery deadline.
        sleep(Duration::from_millis(40)).await;
    }
}

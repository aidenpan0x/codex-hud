//! Project lookup metadata is separate from the backward-compatible lifecycle record.
use crate::{
    metrics::AuthVersion,
    store::{self, Store},
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{ErrorKind, Result},
    os::unix::fs::MetadataExt,
    path::Path,
};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct FileId(u64, u64);

impl FileId {
    fn of(dir: &Path) -> Result<Self> {
        let m = fs::metadata(dir)?;
        if !m.is_dir() {
            return Err(ErrorKind::NotADirectory.into());
        }
        Ok(Self(m.dev(), m.ino()))
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Identity {
    root: FileId,
    home: FileId,
}

impl Identity {
    fn resolve(cwd: &Path, home: &Path) -> Result<Self> {
        // Stop at the nearest worktree marker (including gitfiles for linked
        // worktrees and submodules). Do not spawn Git on the launch path.
        let cwd = cwd.canonicalize()?;
        let mut root = cwd.as_path();
        for parent in cwd.ancestors() {
            match fs::symlink_metadata(parent.join(".git")) {
                Ok(m) if m.is_dir() || m.is_file() => {
                    root = parent;
                    break;
                }
                Ok(_) => return Err(ErrorKind::InvalidData.into()),
                Err(e) if e.kind() == ErrorKind::NotFound => (),
                Err(e) => return Err(e),
            }
        }
        Ok(Self {
            root: FileId::of(root)?,
            home: FileId::of(home)?,
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Project {
    version: u8,
    id: String,
    upper_pid: u32,
    key: Identity,
    auth: Option<AuthVersion>,
    revision: u64,
    verified: bool,
}

impl Project {
    pub(crate) fn load(store: &Store) -> Result<Self> {
        let p: Self = store::read(&store.dir().join("project.json"))?;
        if p.version != 1 || p.id != store.id() {
            return Err(ErrorKind::InvalidData.into());
        }
        Ok(p)
    }

    pub(crate) fn update(&mut self, store: &Store, verified: bool) -> Result<()> {
        self.verified = verified;
        self.revision += 1;
        store::atomic(&store.dir().join("project.json"), self)
    }

    pub(crate) fn confirmed(&self, revision: u64, pid: u32) -> bool {
        self.verified && self.revision == revision && self.upper_pid == pid && self.auth_current()
    }

    // Metadata only. A token refresh can conservatively require manual attach.
    fn auth_current(&self) -> bool {
        std::env::current_dir()
            .ok()
            .and_then(|cwd| crate::entry::codex_home(&cwd))
            .is_some_and(|home| AuthVersion::try_read(&home).is_ok_and(|auth| self.auth == auth))
    }

    pub(crate) fn record(store: &Store, pid: u32) -> Result<()> {
        let cwd = std::env::current_dir()?;
        let home = crate::entry::codex_home(&cwd).ok_or(ErrorKind::NotFound)?;
        let project = Self {
            version: 1,
            auth: AuthVersion::try_read(&home)?,
            revision: 0,
            verified: false,
            id: store.id().to_owned(),
            upper_pid: pid,
            key: Identity::resolve(&cwd, &home)?,
        };
        store::atomic(&store.dir().join("project.json"), &project)
    }
}

pub(crate) struct Candidate {
    pub store: Store,
    pub status: crate::session::Status,
    pub panel: bool,
    project: Project,
}

impl Candidate {
    pub fn ready(&self) -> bool {
        self.status == crate::session::Status::Available
            && self.project.verified
            && self.panel
            && self.project.auth_current()
    }

    pub fn describe(&self) -> String {
        use crate::session::Status;
        let status = match self.status {
            Status::Busy => "使用中",
            Status::Unmanaged => "需按 ID 恢复管理",
            Status::Expired => "已失效",
            Status::Available if !self.project.auth_current() => "账号文件已变化，请按 ID 确认会话",
            Status::Available if !self.panel => "仅 Codex，底栏不可用，请按 ID 接回",
            Status::Available if !self.project.verified => "工作区未确认，请按 ID 接回",
            Status::Available => "可接回",
        };
        format!(
            "{}   PID {:>6}   {}",
            self.store.id(),
            self.project.upper_pid,
            status
        )
    }

    pub async fn attach(self) -> Result<i32> {
        let record = self.store.load()?;
        let current = Project::load(&self.store)?;
        if !self.ready()
            || !current.confirmed(self.project.revision, record.upper_pid)
            || current.key != Identity::current()?
            || record.state != store::State::Released
            || record.panel.is_none()
            || self.store.result()?.is_some()
        {
            return Err(ErrorKind::WouldBlock.into());
        }
        self.store.check_sockets()?;
        crate::session::attach_project(&self.store, current.revision).await
    }
}

impl Identity {
    fn current() -> Result<Self> {
        let cwd = std::env::current_dir()?;
        Self::resolve(
            &cwd,
            &crate::entry::codex_home(&cwd).ok_or(ErrorKind::NotFound)?,
        )
    }
}

pub(crate) fn launch_lock(root: &Path) -> Result<fs::File> {
    let Identity {
        root: FileId(rd, ri),
        home: FileId(hd, hi),
    } = Identity::current()?;
    store::lock_project(root, &format!(".auto-{rd:x}-{ri:x}-{hd:x}-{hi:x}"))
}

pub(crate) fn candidates(root: &Path) -> Result<Vec<Candidate>> {
    if !root.try_exists()? {
        return Ok(vec![]);
    }
    store::check_dir(root)?;
    let key = Identity::current()?;
    let mut items = Vec::new();
    for entry in fs::read_dir(root)? {
        let name = entry?.file_name();
        let Some(id) = name.to_str() else { continue };
        if id.len() != 16 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let store = Store::open(root, id)?;
        let project = match Project::load(&store) {
            // Pre-index builds remain accessible by explicit ID.
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            result => result?,
        };
        if project.key != key {
            continue;
        }
        let record = store.load()?;
        if project.upper_pid != record.upper_pid {
            return Err(ErrorKind::InvalidData.into());
        }
        if record.state == store::State::Exited {
            continue;
        }
        let status = crate::session::status(&store)?;
        items.push(Candidate {
            store,
            project,
            status,
            panel: record.panel.is_some(),
        });
    }
    items.sort_by(|a, b| a.store.id().cmp(b.store.id()));
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worktree_boundaries_symlinks_home_and_directory_replacement() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let home = root.join("home");
        let repo = root.join("repo");
        let sub = repo.join("src");
        let linked = repo.join("other");
        for p in [&home, &repo, &sub, &linked, &repo.join(".git")] {
            fs::create_dir(p)?;
        }
        fs::write(linked.join(".git"), "gitdir: ../.git/worktrees/other")?;
        let key = Identity::resolve(&repo, &home)?;
        assert_eq!(key, Identity::resolve(&sub, &home)?);
        assert_ne!(key, Identity::resolve(&linked, &home)?);
        assert_ne!(key, Identity::resolve(&repo, root)?);
        std::os::unix::fs::symlink(&repo, root.join("alias"))?;
        assert_eq!(key, Identity::resolve(&root.join("alias"), &home)?);
        let old = Identity::resolve(&sub, &home)?;
        fs::rename(&repo, root.join("retired"))?;
        fs::create_dir(&repo)?;
        fs::create_dir(repo.join(".git"))?;
        assert_ne!(old, Identity::resolve(&repo, &home)?);
        assert_ne!(
            Identity::resolve(root, &home)?,
            Identity::resolve(&home, &home)?
        );
        Ok(())
    }
}

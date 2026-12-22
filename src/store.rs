//! Session identity and supervisor ownership. Live targets come from tmux,
//! while a retained exit result must remain readable after the server is gone.
use crate::tmux::Targets;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{Error, ErrorKind, Read, Result},
    os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

#[derive(Clone)]
pub struct Store {
    dir: PathBuf,
    id: String,
    lock: (u64, u64),
}

pub struct Owner {
    store: Store,
    lock: File,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum State {
    Preparing,
    Released,
    Exited,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub id: String,
    pub tmux: PathBuf,
    pub session: String,
    pub window: String,
    pub upper: String,
    pub upper_pid: u32,
    pub panel: Option<String>,
    pub state: State,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Exit {
    id: String,
    code: u8,
}

fn invalid() -> Error {
    Error::new(ErrorKind::InvalidData, "invalid HUD session identity")
}

fn uid() -> u32 {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() }
}

pub fn runtime_root() -> PathBuf {
    PathBuf::from(format!("/private/tmp/codex-hud-{}", uid()))
}

fn private(meta: &Metadata, expected_uid: u32, mode: u32) -> bool {
    meta.uid() == expected_uid && meta.mode() & 0o7777 == mode
}

pub(crate) fn check_dir(dir: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() || !private(&meta, uid(), 0o700) {
        return Err(invalid());
    }
    Ok(())
}

fn file_identity(meta: &Metadata) -> Result<(u64, u64)> {
    if !meta.is_file() || !private(meta, uid(), 0o600) || meta.nlink() != 1 {
        return Err(invalid());
    }
    Ok((meta.dev(), meta.ino()))
}

fn open_private(path: &Path, writable: bool) -> Result<File> {
    // A snapshot can be replaced between lstat, open and fstat. Recheck
    // both identities on a fresh open. The writable lock must never rotate.
    for _ in 0..3 {
        let named = fs::symlink_metadata(path)?;
        // On macOS a concurrent rename can unlink the old snapshot while
        // lstat itself is running, before we even get to open it.
        if !writable && named.nlink() == 0 {
            continue;
        }
        let identity = file_identity(&named)?;
        let file = OpenOptions::new()
            .read(true)
            .write(writable)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)?;
        let opened = file.metadata()?;
        if !writable && opened.nlink() == 0 {
            continue;
        }
        if file_identity(&opened)? == identity {
            return Ok(file);
        }
        if writable {
            break;
        }
    }
    Err(invalid())
}

pub(crate) fn read<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let file = open_private(path, false)?;
    if file.metadata()?.len() > 4096 {
        return Err(invalid());
    }
    serde_json::from_reader(std::io::BufReader::new(file)).map_err(|_| invalid())
}

pub(crate) fn atomic(path: &Path, value: &impl Serialize) -> Result<()> {
    let temp = tempfile::NamedTempFile::new_in(path.parent().ok_or_else(invalid)?)?;
    file_identity(&temp.as_file().metadata()?)?;
    serde_json::to_writer(temp.as_file(), value)?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

fn target(id: &str, prefix: char) -> bool {
    id.strip_prefix(prefix)
        .and_then(|s| s.parse::<u32>().ok())
        .is_some_and(|n| format!("{prefix}{n}") == id)
}

fn directory(root: &Path, id: &str) -> Result<PathBuf> {
    if !root.is_absolute()
        || id.len() != 16
        || !id.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(invalid());
    }
    let parent = root.parent().ok_or_else(invalid)?;
    if parent.canonicalize()?.as_os_str() != parent.as_os_str()
        || parent
            .join(root.file_name().ok_or_else(invalid)?)
            .as_os_str()
            != root.as_os_str()
    {
        return Err(invalid());
    }
    let dir = root.join(id);
    // macOS sockaddr_un.sun_path has 104 bytes, including the terminator.
    for name in ["tmux", "control", "data"] {
        if dir.join(name).as_os_str().as_encoded_bytes().len() >= 104 {
            return Err(ErrorKind::InvalidInput.into());
        }
    }
    Ok(dir)
}

// Never unlink a lock file on release. A second opener could otherwise
// acquire a new inode while the original file is still locked.
pub(crate) fn lock_project(root: &Path, name: &str) -> Result<File> {
    directory(root, "0000000000000000")?;
    if let Err(e) = fs::DirBuilder::new().mode(0o700).create(root)
        && e.kind() != ErrorKind::AlreadyExists
    {
        return Err(e);
    }
    check_dir(root)?;
    let path = root.join(name);
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(&path)?;
    if file_identity(&file.metadata()?)? != file_identity(&fs::symlink_metadata(path)?)? {
        return Err(invalid());
    }
    file.try_lock()?;
    Ok(file)
}

impl Store {
    pub fn create(root: &Path) -> Result<Self> {
        let mut bytes = [0u8; 8];
        File::open("/dev/urandom")?.read_exact(&mut bytes)?;
        let id = format!("{:016x}", u64::from_ne_bytes(bytes));
        let dir = directory(root, &id)?;
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        if let Err(e) = builder.create(root)
            && e.kind() != ErrorKind::AlreadyExists
        {
            return Err(e);
        }
        check_dir(root)?;
        builder.create(&dir)?;
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(dir.join("lock"))?;
        Self::open(root, &id)
    }

    pub fn open(root: &Path, id: &str) -> Result<Self> {
        let dir = directory(root, id)?;
        check_dir(root)?;
        check_dir(&dir)?;
        let lock = file_identity(&fs::symlink_metadata(dir.join("lock"))?)?;
        Ok(Self {
            dir,
            id: id.into(),
            lock,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn dir(&self) -> &Path {
        &self.dir
    }
    pub fn tmux(&self) -> PathBuf {
        self.dir.join("tmux")
    }
    pub fn control(&self) -> PathBuf {
        self.dir.join("control")
    }
    pub fn data(&self) -> PathBuf {
        self.dir.join("data")
    }

    fn validate(&self) -> Result<()> {
        if Self::open(self.dir.parent().ok_or_else(invalid)?, &self.id)?.lock != self.lock {
            return Err(invalid());
        }
        Ok(())
    }

    pub fn claim(&self) -> Result<Owner> {
        self.validate()?;
        let file = open_private(&self.dir.join("lock"), true)?;
        if file_identity(&file.metadata()?)? != self.lock {
            return Err(invalid());
        }
        file.try_lock()?;
        Ok(Owner {
            store: self.clone(),
            lock: file,
        })
    }

    /// Check before contacting the private service. Control and data may be
    /// absent during recovery or when the panel is collapsed.
    pub fn check_sockets(&self) -> Result<()> {
        self.validate()?;
        for (path, required) in [
            (self.tmux(), true),
            (self.control(), false),
            (self.data(), false),
        ] {
            match fs::symlink_metadata(path) {
                Err(e) if !required && e.kind() == ErrorKind::NotFound => (),
                Err(e) => return Err(e),
                Ok(meta) if meta.file_type().is_socket() && meta.uid() == uid() => (),
                _ => return Err(invalid()),
            }
        }
        Ok(())
    }

    pub fn record(&self, actual: &Targets, state: State) -> Result<Record> {
        self.check_sockets()?;
        let record = Record {
            id: actual.marker.clone(),
            tmux: self.tmux(),
            session: actual.session.clone(),
            window: actual.window.clone(),
            upper: actual.upper.clone(),
            upper_pid: actual.upper_pid,
            panel: actual.panel.clone(),
            state,
        };
        self.check_record(&record)?;
        Ok(record)
    }

    fn check_record(&self, r: &Record) -> Result<()> {
        if r.id != self.id
            || r.tmux.as_os_str() != self.tmux().as_os_str()
            || !target(&r.session, '$')
            || !target(&r.window, '@')
            || !target(&r.upper, '%')
            || r.upper_pid == 0
            || r.panel
                .as_ref()
                .is_some_and(|p| !target(p, '%') || *p == r.upper)
        {
            return Err(invalid());
        }
        Ok(())
    }

    pub fn load(&self) -> Result<Record> {
        self.validate()?;
        let record = read(&self.dir.join("record.json"))?;
        self.check_record(&record)?;
        Ok(record)
    }

    pub fn verify(&self, actual: &Targets) -> Result<()> {
        let expected = self.load()?;
        if self.record(actual, expected.state)? != expected {
            return Err(invalid());
        }
        Ok(())
    }

    pub fn result(&self) -> Result<Option<i32>> {
        self.load()?;
        let exit: Exit = match read(&self.dir.join("exit.json")) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            other => other?,
        };
        if exit.id != self.id {
            return Err(invalid());
        }
        Ok(Some(exit.code.into()))
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        // A concurrent spawn may still share this file description until exec.
        // Release ownership now instead of waiting for the last copy to close.
        let _ = self.lock.unlock();
    }
}

impl Owner {
    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn save(&self, record: &Record) -> Result<()> {
        if record.state == State::Exited {
            self.store.validate()?;
        } else {
            self.store.check_sockets()?;
        }
        self.store.check_record(record)?;
        match self.store.load() {
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            Err(e) => return Err(e),
            Ok(old)
                if old.session != record.session
                    || old.window != record.window
                    || old.upper != record.upper
                    || old.upper_pid != record.upper_pid =>
            {
                return Err(invalid());
            }
            Ok(_) => (),
        }
        atomic(&self.store.dir.join("record.json"), record)
    }

    pub fn save_result(&self, code: i32) -> Result<()> {
        if let Some(saved) = self.store.result()? {
            return if saved == code {
                Ok(())
            } else {
                Err(invalid())
            };
        }
        let exit = Exit {
            id: self.store.id.clone(),
            code: code.try_into().map_err(|_| invalid())?,
        };
        atomic(&self.store.dir.join("exit.json"), &exit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::{
        Serializer,
        ser::{Error as _, SerializeSeq},
    };

    #[test]
    fn release_during_concurrent_spawn() {
        let dir = tempfile::tempdir_in("/private/tmp").unwrap();
        let store = Store::create(&dir.path().join("private")).unwrap();
        let owner = store.claim().unwrap();
        // Model the open file description shared between fork and exec.
        let inherited = owner.lock.try_clone().unwrap();
        assert!(store.claim().is_err());
        drop(owner);
        let successor = store.claim().expect("reclaim before exec closes the copy");
        drop(inherited);
        assert!(store.claim().is_err());
        drop(successor);
        store.claim().unwrap();
    }

    #[test]
    fn lock_descriptor_is_close_on_exec() {
        use std::os::fd::AsRawFd;
        let dir = tempfile::tempdir_in("/private/tmp").unwrap();
        let store = Store::create(&dir.path().join("private")).unwrap();
        let owner = store.claim().unwrap();
        // SAFETY: the descriptor is live and F_GETFD takes no third argument.
        let flags = unsafe { libc::fcntl(owner.lock.as_raw_fd(), libc::F_GETFD) };
        assert!(flags >= 0);
        assert_ne!(flags & libc::FD_CLOEXEC, 0);
    }

    #[test]
    fn reject_another_uid_even_when_mode_is_private() {
        let dir = tempfile::tempdir_in("/private/tmp").unwrap();
        let file = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        let meta = file.as_file().metadata().unwrap();
        assert!(private(&meta, meta.uid(), 0o600));
        assert!(!private(&meta, meta.uid() ^ 1, 0o600));
    }

    #[test]
    fn interrupted_write_preserves_committed_record() {
        struct Broken;
        impl Serialize for Broken {
            fn serialize<S: Serializer>(
                &self,
                serializer: S,
            ) -> std::result::Result<S::Ok, S::Error> {
                let mut sequence = serializer.serialize_seq(None)?;
                sequence.serialize_element(&123)?;
                Err(S::Error::custom("interrupted"))
            }
        }

        let dir = tempfile::tempdir_in("/private/tmp").unwrap();
        let dest = dir.path().join("record.json");
        fs::write(&dest, b"previous").unwrap();
        assert!(atomic(&dest, &Broken).is_err());
        assert_eq!(fs::read(&dest).unwrap(), b"previous");
    }
}

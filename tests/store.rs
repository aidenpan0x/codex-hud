use codex_hud_rs::{
    store::{State, Store},
    tmux::Targets,
};
use std::{
    fs::{self, File, Permissions},
    io::Read,
    os::unix::{
        fs::{MetadataExt, PermissionsExt, symlink},
        net::UnixListener,
    },
    path::Path,
    process::{Command, Stdio},
};

fn fixture() -> (tempfile::TempDir, Store) {
    let temp = tempfile::tempdir_in("/private/tmp").unwrap();
    let store = Store::create(&temp.path().join("private")).unwrap();
    (temp, store)
}

fn actual(store: &Store) -> Targets {
    Targets {
        marker: store.id().into(),
        session: "$1".into(),
        window: "@2".into(),
        upper: "%3".into(),
        upper_pid: 456,
        panel: Some("%4".into()),
        extra: false,
        clients: 1,
        width: 90,
        height: 24,
        upper_height: 20,
        panel_height: 3,
        active: true,
        zoomed: false,
        dead: false,
        exit_code: None,
    }
}

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().mode() & 0o7777
}

#[test]
fn reject_alias_and_double_owner() {
    let (temp, store) = fixture();
    let root = temp.path().join("private");
    assert_eq!(mode(&root), 0o700);
    assert_eq!(mode(store.dir()), 0o700);
    let owner = store.claim().unwrap();
    assert!(
        store.claim().is_err(),
        "a second supervisor can take ownership"
    );
    let other = Store::open(&root, store.id()).unwrap();
    assert!(other.claim().is_err());
    let symlink_id = "fedcba0987654321";
    symlink(store.dir(), root.join(symlink_id)).unwrap();
    for id in [
        "../foreign",
        symlink_id,
        &format!("{}/.", store.id()),
        "ABCDEF0123456789",
    ] {
        assert!(Store::open(&root, id).is_err());
    }
    let overlong_root = temp.path().join("根".repeat(24));
    assert!(Store::create(&overlong_root).is_err());
    assert!(!overlong_root.exists());
    drop(owner);
    assert!(store.claim().is_ok());
}

#[test]
fn directories_and_lock_must_stay_private() {
    let (temp, store) = fixture();
    let root = temp.path().join("private");
    let alias = temp.path().join("alias");
    symlink(&root, &alias).unwrap();
    assert!(Store::create(&alias).is_err());
    assert!(Store::open(&alias, store.id()).is_err());
    for dir in [&root, store.dir()] {
        fs::set_permissions(dir, Permissions::from_mode(0o755)).unwrap();
        assert!(Store::open(&root, store.id()).is_err());
        assert!(store.claim().is_err());
        fs::set_permissions(dir, Permissions::from_mode(0o700)).unwrap();
    }
    let lock = store.dir().join("lock");
    fs::rename(&lock, store.dir().join("original")).unwrap();
    symlink("original", &lock).unwrap();
    assert!(store.claim().is_err());
    assert!(Store::open(&root, store.id()).is_err());
}

#[test]
fn exec_does_not_inherit_lock() {
    let (_temp, store) = fixture();
    let owner = store.claim().unwrap();
    let mut child = Command::new("/bin/cat")
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    drop(owner);
    let acquired = store.claim();
    assert!(child.try_wait().unwrap().is_none());
    child.stdin.take();
    assert!(child.wait().unwrap().success());
    acquired.unwrap();
}

#[test]
fn verify_identity_and_socket_types() {
    let (_temp, store) = fixture();
    let tmux = UnixListener::bind(store.tmux()).unwrap();
    let actual = actual(&store);
    let owner = store.claim().unwrap();
    let record = store.record(&actual, State::Released).unwrap();
    owner.save(&record).unwrap();
    store.verify(&actual).unwrap();
    for forged in [
        Targets {
            marker: "other".into(),
            ..actual.clone()
        },
        Targets {
            session: "$0".into(),
            ..actual.clone()
        },
        Targets {
            window: "@0".into(),
            ..actual.clone()
        },
        Targets {
            upper: "%0".into(),
            ..actual.clone()
        },
        Targets {
            upper_pid: 123,
            ..actual.clone()
        },
        Targets {
            panel: Some("%5".into()),
            ..actual.clone()
        },
    ] {
        assert!(store.verify(&forged).is_err());
    }
    let mut forged = record.clone();
    forged.tmux = store.data();
    assert!(owner.save(&forged).is_err());
    for path in [store.control(), store.data()] {
        let listener = UnixListener::bind(&path).unwrap();
        store.verify(&actual).unwrap();
        drop(listener);
        fs::remove_file(&path).unwrap();
        symlink(store.tmux(), &path).unwrap();
        assert!(store.verify(&actual).is_err());
        fs::remove_file(&path).unwrap();
        fs::write(&path, b"fake").unwrap();
        assert!(store.verify(&actual).is_err());
        fs::remove_file(&path).unwrap();
    }
    drop(tmux);
    fs::remove_file(store.tmux()).unwrap();
    assert!(store.verify(&actual).is_err());
    fs::write(store.tmux(), b"fake").unwrap();
    assert!(store.verify(&actual).is_err());
}

#[test]
fn atomic_record_replacement() {
    let (_temp, store) = fixture();
    let _tmux = UnixListener::bind(store.tmux()).unwrap();
    let owner = store.claim().unwrap();
    let mut record = store.record(&actual(&store), State::Preparing).unwrap();
    owner.save(&record).unwrap();
    let path = store.dir().join("record.json");
    assert_eq!(mode(&path), 0o600);
    let mut old = File::open(&path).unwrap();
    let original = fs::read(&path).unwrap();
    record.state = State::Released;
    owner.save(&record).unwrap();
    let mut previous = Vec::new();
    old.read_to_end(&mut previous).unwrap();
    assert_eq!(previous, original);
    assert_eq!(store.load().unwrap().state, State::Released);
}

#[test]
fn concurrent_panel_updates_keep_the_record_readable() {
    let (_temp, store) = fixture();
    let _tmux = UnixListener::bind(store.tmux()).unwrap();
    let owner = store.claim().unwrap();
    let mut record = store.record(&actual(&store), State::Released).unwrap();
    owner.save(&record).unwrap();
    std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            for i in 0..64 {
                record.panel = (i % 2 == 0).then(|| "%4".to_owned());
                owner.save(&record).unwrap();
            }
        });
        while !writer.is_finished() {
            let snapshot = store.load().unwrap();
            assert_eq!(snapshot.state, State::Released);
            assert!(matches!(snapshot.panel.as_deref(), None | Some("%4")));
        }
    });
}

#[test]
fn exit_requires_private_matching_record_but_no_live_service() {
    let (temp, store) = fixture();
    let tmux = UnixListener::bind(store.tmux()).unwrap();
    let owner = store.claim().unwrap();
    let mut record = store.record(&actual(&store), State::Released).unwrap();
    owner.save(&record).unwrap();
    assert_eq!(store.result().unwrap(), None);
    assert!(owner.save_result(256).is_err());
    owner.save_result(143).unwrap();
    drop(tmux);
    fs::remove_file(store.tmux()).unwrap();
    let reader = Store::open(&temp.path().join("private"), store.id()).unwrap();
    assert_eq!(reader.result().unwrap(), Some(143));
    let result = store.dir().join("exit.json");
    let path = store.dir().join("record.json");
    for file in [&result, &path] {
        assert_eq!(mode(file), 0o600);
        fs::set_permissions(file, Permissions::from_mode(0o644)).unwrap();
        assert!(reader.result().is_err());
        fs::set_permissions(file, Permissions::from_mode(0o600)).unwrap();
        let original = file.with_extension("old");
        fs::rename(file, &original).unwrap();
        symlink(&original, file).unwrap();
        assert!(reader.result().is_err());
        fs::remove_file(file).unwrap();
        fs::rename(original, file).unwrap();
    }
    record.id = "0123456789abcdef".into();
    fs::write(path, serde_json::to_vec(&record).unwrap()).unwrap();
    assert!(reader.result().is_err());
}

#[test]
fn root_ancestor_must_not_be_an_alias() {
    let temp = tempfile::tempdir_in("/private/tmp").unwrap();
    let alias = temp.path().join("alias");
    symlink(temp.path(), &alias).unwrap();
    assert!(Store::create(&alias.join("root")).is_err());
    assert!(!temp.path().join("root").exists());
}

#[test]
fn saved_identity_cannot_be_redirected() {
    let (_temp, store) = fixture();
    let _tmux = UnixListener::bind(store.tmux()).unwrap();
    let owner = store.claim().unwrap();
    let mut record = store.record(&actual(&store), State::Released).unwrap();
    owner.save(&record).unwrap();
    record.upper = "%14".into();
    assert!(owner.save(&record).is_err());
    store.verify(&actual(&store)).unwrap();
    let path = store.dir().join("record.json");
    let backup = store.dir().join("backup");
    fs::rename(&path, &backup).unwrap();
    symlink(backup, path).unwrap();
    assert!(
        owner
            .save(&store.record(&actual(&store), State::Released).unwrap())
            .is_err()
    );
}

#[test]
fn live_record_cannot_be_saved_after_socket_substitution() {
    let (_temp, store) = fixture();
    let tmux = UnixListener::bind(store.tmux()).unwrap();
    let owner = store.claim().unwrap();
    let record = store.record(&actual(&store), State::Released).unwrap();
    drop(tmux);
    fs::remove_file(store.tmux()).unwrap();
    fs::write(store.tmux(), b"fake").unwrap();
    assert!(owner.save(&record).is_err());
}

#[test]
fn retained_result_cannot_be_substituted_or_rewritten() {
    let (_temp, store) = fixture();
    let _tmux = UnixListener::bind(store.tmux()).unwrap();
    let owner = store.claim().unwrap();
    owner
        .save(&store.record(&actual(&store), State::Released).unwrap())
        .unwrap();
    owner.save_result(42).unwrap();
    owner.save_result(42).unwrap();
    assert!(owner.save_result(125).is_err());
    assert_eq!(store.result().unwrap(), Some(42));
    let result = store.dir().join("exit.json");
    fs::write(&result, br#"{"id":"0123456789abcdef","code":0}"#).unwrap();
    assert!(store.result().is_err());
    assert!(owner.save_result(0).is_err());
}

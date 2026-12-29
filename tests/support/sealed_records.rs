//! Records that Windows encrypts: with Windows itself there, and with a stand-in
//! elsewhere ([crate::service::sealed]).
use super::*;
use crate::service::sealed;

/// As a person can type it: nowhere is that the key it is stored by.
const DOCUMENT: &str = "/./a.obi.json";

fn store(root: &Path) -> Store {
    Store {
        dir: root.join("contexts"),
        profile: None,
        // Elsewhere a new record would go to the system's own store.
        forced_files: cfg!(not(windows)),
    }
}
fn key() -> Key {
    Key::new(DOCUMENT, "s", "k", None).ok().unwrap()
}
fn file(store: &Store) -> PathBuf {
    store.dir.join(record_id(&key().document, "s"))
}
/// A record goes on in the store it is in, so one that is there makes the next
/// writes the encrypted ones on every system.
fn begun(store: &Store) {
    let _lock = store.lock(true).ok().unwrap();
    let mut write = RecordWrite::nothing(&key());
    write.record.entry = key().entry;
    write.backend = Backend::Sealed;
    write.save(store).ok().unwrap();
}
fn context(text: &str) -> Context {
    Context::try_from(openbindings::JsonValue::parse(text).unwrap()).unwrap()
}
fn token(text: &str) -> Context {
    context(&serde_json::json!({"token": text}).to_string())
}
fn set(store: &Store, text: &str) -> std::result::Result<(), Error> {
    store.set(&key(), &token(text), false).map(drop)
}
fn read(store: &Store) -> Result<Option<Found>> {
    store.get_record(DOCUMENT, "s", "k", None)
}
fn held(store: &Store) -> String {
    let found = read(store).ok().unwrap().unwrap();
    found.context.value().value().text().into()
}
fn listed(store: &Store) -> (usize, usize) {
    let (there, unread) = store.list(None, |_, _, _, _| ()).ok().unwrap();
    (there.len(), unread.len())
}

#[test]
fn an_encrypted_record_is_replaced_as_a_whole() {
    let root = tempfile::tempdir().unwrap();
    let store = store(root.path());
    #[cfg(windows)]
    assert!(store.default_backend() == Backend::Sealed);
    begun(&store);
    // 100 KB, some ordinary tokens, and hardly anything.
    for text in ["x".repeat(100_000), "y".repeat(3_000), "z".into()] {
        store.set(&key(), &token(&text), true).ok().unwrap();
        set(&store, &text).ok().unwrap();
        assert!(held(&store).contains(&text));
        let bytes = fs::read(file(&store)).unwrap();
        assert!(bytes.starts_with(sealed::MARK));
        let shows = |part: &[u8]| bytes.windows(part.len()).any(|it| it == part);
        assert!(!shows(b"token") && !shows(b"a.obi.json") && !shows(b"xxxx"));
        let _lock = store.lock(false).ok().unwrap();
        let (record, _) = store.read_for(&key().document, "s").ok().unwrap().unwrap();
        let more = bytes.len() - record.bytes().ok().unwrap().len();
        assert!(more as u64 <= sealed::ADDS, "{more}");
    }
    let before = fs::read(file(&store)).unwrap();
    store.set(&key(), &token("other"), true).ok().unwrap();
    assert!(fs::read(file(&store)).unwrap() == before);
    let goes = store.destination(&key()).ok().unwrap();
    assert_eq!(
        goes,
        format!("{} (encrypted by Windows)", store.dir.display())
    );

    assert!(store.remove(DOCUMENT, "s").ok().unwrap());
    assert!(!file(&store).exists() && read(&store).ok().unwrap().is_none());
    assert!(!store.remove(DOCUMENT, "s").ok().unwrap());
}

/// What is stored can go, with a registered interface or by itself.
#[test]
fn without_the_keys_a_record_can_be_removed() {
    let by_itself = |store: &Store| assert!(store.remove(DOCUMENT, "s").ok().unwrap());
    let with_its_interface = |store: &Store| {
        let sources = std::collections::BTreeSet::from(["s".to_owned()]);
        let left = store.leave(&key().document, &sources, || Ok(()));
        let (count, left) = left.unwrap_or_else(|error| panic!("{}", error.message));
        let why = left.err().map(|error| error.message);
        assert_eq!(
            (count, why),
            (1, None),
            "records removed, and why one is left"
        );
        // The note stays here, since no interface is registered by that name.
        let next = fs::read_dir(store.dir.join("next")).unwrap();
        let notes: Vec<_> = (next.map(|it| fs::read(it.unwrap().path()).unwrap()))
            .filter(|bytes| !bytes.is_empty())
            .collect();
        assert_eq!(notes.len(), 1);
        assert!(notes[0].starts_with(b"{") && !notes[0].windows(5).any(|it| it == b"first"));
    };
    for removes in [&by_itself as &dyn Fn(&Store), &with_its_interface] {
        let root = tempfile::tempdir().unwrap();
        let store = Store {
            dir: root.path().join("contexts"),
            profile: None,
            forced_files: false,
        };
        begun(&store);
        sealed::as_on_windows(|| {
            set(&store, "first").ok().unwrap();
            sealed::without_keys(|| removes(&store));
        });
        assert!(!file(&store).exists());
    }
}

/// A plain file in the normal folder is read, and its next write encrypts it, also
/// where nothing else changes. Under OB_CONFIG_DIR it stays plain.
#[test]
fn a_plain_record_is_encrypted_by_its_next_write() {
    let choice = context(r#"{"server":"chosen"}"#);
    let writes: [&dyn Fn(&Store); 3] = [
        &|store| set(store, "first").ok().unwrap(),
        &|store| set(store, "first and more").ok().unwrap(),
        &|store| drop(store.set_choice(&key(), "o", &choice, false).ok().unwrap()),
    ];
    for write in writes {
        let root = tempfile::tempdir().unwrap();
        let plain = Store {
            forced_files: true,
            ..store(root.path())
        };
        let normal = Store {
            dir: plain.dir.clone(),
            profile: None,
            forced_files: false,
        };
        set(&plain, "first").ok().unwrap();
        let is_plain = || fs::read(file(&plain)).unwrap().starts_with(b"{");
        sealed::as_on_windows(|| {
            assert!(held(&normal).contains("first") && is_plain());
            write(&plain);
            assert!(is_plain());
            let goes = normal.destination(&key()).ok().unwrap();
            assert!(goes.ends_with(" (encrypted by Windows)"), "{goes}");
            assert!(is_plain());
            write(&normal);
            assert!(fs::read(file(&normal)).unwrap().starts_with(sealed::MARK));
            assert!(held(&normal).contains("first"));
        });
    }
}

/// It cannot be told apart from one of another account or computer. It is used
/// for nothing, nothing takes its place unasked, and it can be removed.
#[test]
fn an_encrypted_record_that_was_changed_is_not_used() {
    let changes: [fn(&mut Vec<u8>); 6] = [
        // Which key it needs, as in a file of another account: a version, the
        // provider and another version stand before that in what Windows writes.
        |bytes| bytes[sealed::MARK.len() + 24] ^= 1,
        |bytes| *bytes.last_mut().unwrap() ^= 1,
        |bytes| {
            let middle = bytes.len() / 2;
            bytes[middle] ^= 1;
        },
        |bytes| bytes.truncate(bytes.len() - 7),
        |bytes| bytes.truncate(sealed::MARK.len()),
        |bytes| bytes.splice(sealed::MARK.len().., *b"{}").for_each(drop),
    ];
    for change in changes {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        begun(&store);
        set(&store, "first").ok().unwrap();
        let mut bytes = fs::read(file(&store)).unwrap();
        change(&mut bytes);
        fs::write(file(&store), &bytes).unwrap();
        for error in [
            read(&store).err().unwrap(),
            set(&store, "second").err().unwrap(),
        ] {
            assert!(
                error.message.contains("Windows does not decrypt"),
                "{}",
                error.message
            );
            assert!(error.hints[0].contains("reset your password, it may stay unreadable: del "));
        }
        assert!(fs::read(file(&store)).unwrap() == bytes);
        assert_eq!(listed(&store), (0, 1));
        assert!(store.remove(DOCUMENT, "s").ok().unwrap());
        assert!(!file(&store).exists());
    }
}

/// As in a session through SSH with a key alone.
#[test]
fn without_the_keys_nothing_is_read_or_stored() {
    let root = tempfile::tempdir().unwrap();
    let store = store(root.path());
    begun(&store);
    set(&store, "first").ok().unwrap();
    let before = fs::read(file(&store)).unwrap();
    sealed::without_keys(|| {
        for error in [
            read(&store).err().unwrap(),
            set(&store, "second").err().unwrap(),
            store.set(&key(), &token("second"), true).err().unwrap(),
        ] {
            assert!(
                error.message.contains("Windows does not decrypt"),
                "{}",
                error.message
            );
            assert!(error.message.contains("0x8009000b"), "{}", error.message);
            assert!(error.hints[0].contains("sign in to Windows with your password"));
        }
        // A new record: no question offers to store it, and no file is left.
        let new = store.dir.join("new");
        let mut write = RecordWrite::nothing(&key());
        write.backend = Backend::Sealed;
        let store = Store {
            dir: new.clone(),
            ..super::sealed_records::store(root.path())
        };
        let _lock = store.lock(true).ok().unwrap();
        for error in [write.check(None), write.save(&store)] {
            let error = error.err().unwrap();
            assert!(
                error.message.contains("Windows did not encrypt it"),
                "{}",
                error.message
            );
        }
        let names = |it: fs::DirEntry| it.file_name().into_string().unwrap();
        let left: Vec<_> = fs::read_dir(&new)
            .unwrap()
            .map(|it| names(it.unwrap()))
            .collect();
        assert_eq!(left, [".lock"]);
    });
    assert!(fs::read(file(&store)).unwrap() == before);
    assert!(held(&store).contains("first"));
}

#[test]
fn writers_at_once_lose_nothing_of_an_encrypted_record() {
    let root = tempfile::tempdir().unwrap();
    begun(&store(root.path()));
    set(&store(root.path()), "kept").ok().unwrap();
    std::thread::scope(|scope| {
        for writer in 0..8 {
            let root = root.path();
            scope.spawn(move || {
                let choice = context(&format!(r#"{{"server":"{writer}"}}"#));
                let operation = format!("o{writer}");
                (store(root).set_choice(&key(), &operation, &choice, false))
                    .ok()
                    .unwrap();
            });
        }
    });
    let store = store(root.path());
    assert_eq!(read(&store).ok().unwrap().unwrap().choices.len(), 8);
    assert!(held(&store).contains("kept"));
    assert!(fs::read(file(&store)).unwrap().starts_with(sealed::MARK));
}

#[cfg(unix)]
#[test]
fn an_encrypted_record_that_others_can_read_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let store = store(root.path());
    begun(&store);
    fs::set_permissions(file(&store), fs::Permissions::from_mode(0o644)).unwrap();
    let error = read(&store).err().unwrap();
    assert!(
        error.message.contains("is open to other users"),
        "{}",
        error.message
    );
}

/// What Windows does in the session that runs this. CI runs it signed in, in sessions
/// without a password, and signed in again (tests/support/session.ps1). Whatever
/// Windows does, ob stores a record that it can read again, or says why not, and then
/// it leaves nothing and changes nothing.
#[cfg(windows)]
#[test]
#[ignore = "leaves a made-up record beside the test program for the next session"]
fn a_session_can_use_encrypted_records_or_says_why_not() {
    let beside = std::env::current_exe()
        .unwrap()
        .with_file_name("ob-session");
    let earlier = store(&beside);
    let before = fs::read(file(&earlier)).ok();
    if before.is_some() {
        match read(&earlier) {
            Ok(found) => {
                assert!(found.is_some());
                println!("SESSION: opens the record of the session before");
            }
            Err(error) => {
                assert!(error.message.contains("Windows does not decrypt"));
                println!("SESSION: {}", error.message);
            }
        }
    }
    let root = tempfile::tempdir().unwrap();
    let new = store(root.path());
    let stored = set(&new, "made-up");
    // Another value than the one there, or nothing would be written.
    let again = set(&earlier, &format!("made-up {}", std::process::id()));
    match stored {
        Ok(()) => {
            assert!(held(&new).contains("made-up"));
            println!("SESSION: stores a record and reads it");
        }
        Err(error) => {
            assert!(error.message.contains("Windows did not encrypt it"));
            assert!(error.hints[0].contains("sign in to Windows with your password"));
            assert!(!file(&new).exists() && again.is_err());
            println!("SESSION: {}", error.message);
        }
    }
    if again.is_err() {
        assert!(fs::read(file(&earlier)).ok() == before);
    }
}

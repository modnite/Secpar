//! Secrets live in the Windows Credential Manager, or on Linux in a file only the user can read;
//! never in the UI settings or logs. A Mac keeps them all in one Keychain entry. Linux doesn't use KWallet or GNOME Keyring: a locked wallet
//! prompts, and a waiting prompt holds up every other program that uses it, browsers included.
#[cfg(not(target_os = "linux"))]
const SERVICE: &str = "com.secpar.desktop";

/// What this run saved or read: None for an item the store doesn't have. Each item is read from the
/// store once per run. Background loops look items up every second, and on Linux every read opens
/// a new secret service session and asks KWallet or GNOME Keyring to unlock a locked item, which can
/// leave a prompt waiting that holds up every other program using the store (Chromium's cookies).
/// When the store refuses a save, the app keeps using what it already holds.
#[derive(Default)]
struct Held {
    items: std::collections::HashMap<String, Option<String>>,
    /// The last read that failed: the store isn't asked again for a while.
    failed: Option<std::time::Instant>,
}
const RETRY: std::time::Duration = std::time::Duration::from_secs(60);

fn session() -> std::sync::MutexGuard<'static, Held> {
    static HELD: std::sync::OnceLock<std::sync::Mutex<Held>> = std::sync::OnceLock::new();
    HELD.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner())
}
pub fn load(name: &str) -> Result<Option<String>, String> {
    {
        let held = session();
        if let Some(item) = held.items.get(name) {
            return Ok(item.clone());
        }
        if held.failed.is_some_and(|at| at.elapsed() < RETRY) {
            return Err(unavailable());
        }
    }
    // Read without holding the lock: an unlock prompt can take as long as the user does.
    let result = read(name);
    let mut held = session();
    match result {
        Ok(item) => {
            held.failed = None;
            Ok(held.items.entry(name.into()).or_insert(item).clone())
        }
        Err(note) => {
            held.failed = Some(std::time::Instant::now());
            Err(note)
        }
    }
}
#[cfg(target_os = "linux")]
use file::{delete, read, write};
#[cfg(target_os = "macos")]
use together::{delete, read, write};
#[cfg(windows)]
use each::{delete, read, write};

/// One entry of the system's store for each secret.
#[cfg(not(target_os = "linux"))]
mod each {
use super::{unavailable, SERVICE};
pub(super) fn read(name: &str) -> Result<Option<String>, String> {
    let entry = keyring::Entry::new(SERVICE, name).map_err(|_| unavailable())?;
    match entry.get_password() {
        Ok(value) => Ok(Some(value)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(_) => Err(unavailable()),
    }
}
pub(super) fn write(name: &str, value: &str) -> Result<(), String> {
    keyring::Entry::new(SERVICE, name)
        .and_then(|entry| entry.set_password(value))
        .map_err(|_| unavailable())
}
pub(super) fn delete(name: &str) -> Result<(), String> {
    match keyring::Entry::new(SERVICE, name).and_then(|entry| entry.delete_credential()) {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(_) => Err(unavailable()),
    }
}
}

/// All of a Mac's secrets in one Keychain entry. macOS may ask for the password once for each entry
/// after an update, and there was one for the sign-in, for alerts and for every saved computer.
#[cfg(any(target_os = "macos", test))]
mod together {
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    /// The entry with everything, as a JSON object.
    const ALL: &str = "everything";
    pub(super) trait Store {
        fn read(&self, name: &str) -> Result<Option<String>, String>;
        fn write(&self, name: &str, value: &str) -> Result<(), String>;
        fn delete(&self, name: &str) -> Result<(), String>;
    }
    /// None: not read yet, or the person refused.
    #[derive(Default)]
    pub(super) struct Together(Option<BTreeMap<String, String>>);
    impl Together {
        fn all(&mut self, store: &impl Store) -> Result<&mut BTreeMap<String, String>, String> {
            if self.0.is_none() {
                // One that can't be read as JSON is replaced: nothing in it is of use any more.
                self.0 = Some(store.read(ALL)?.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default());
            }
            Ok(self.0.as_mut().unwrap())
        }
        pub(super) fn read(&mut self, store: &impl Store, name: &str) -> Result<Option<String>, String> {
            if let Some(value) = self.all(store)?.get(name) { return Ok(Some(value.clone())); }
            // From a version with an entry for each: moved over the first time it is looked for.
            let Some(value) = store.read(name)? else { return Ok(None) };
            if self.write(store, name, &value).is_ok() { let _ = store.delete(name); }
            Ok(Some(value))
        }
        // Changes start from what is stored now: a second display's window is a program of its own.
        pub(super) fn write(&mut self, store: &impl Store, name: &str, value: &str) -> Result<(), String> {
            let mut next = Self::default().all(store)?.clone();
            if next.insert(name.into(), value.into()).as_deref() == Some(value) { return Ok(()); }
            self.keep(store, next)
        }
        pub(super) fn delete(&mut self, store: &impl Store, name: &str) -> Result<(), String> {
            let mut next = Self::default().all(store)?.clone();
            if next.remove(name).is_some() { self.keep(store, next)?; }
            store.delete(name)
        }
        fn keep(&mut self, store: &impl Store, next: BTreeMap<String, String>) -> Result<(), String> {
            store.write(ALL, &serde_json::to_string(&next).map_err(|e| e.to_string())?)?;
            self.0 = Some(next);
            Ok(())
        }
    }

    #[cfg(target_os = "macos")]
    struct Keychain;
    #[cfg(target_os = "macos")]
    impl Store for Keychain {
        fn read(&self, name: &str) -> Result<Option<String>, String> { super::each::read(name) }
        fn write(&self, name: &str, value: &str) -> Result<(), String> { super::each::write(name, value) }
        fn delete(&self, name: &str) -> Result<(), String> { super::each::delete(name) }
    }
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    static HELD: Mutex<Together> = Mutex::new(Together(None));
    #[cfg(target_os = "macos")]
    fn held() -> std::sync::MutexGuard<'static, Together> { HELD.lock().unwrap_or_else(|e| e.into_inner()) }
    #[cfg(target_os = "macos")]
    pub(super) fn read(name: &str) -> Result<Option<String>, String> { held().read(&Keychain, name) }
    #[cfg(target_os = "macos")]
    pub(super) fn write(name: &str, value: &str) -> Result<(), String> { held().write(&Keychain, name, value) }
    #[cfg(target_os = "macos")]
    pub(super) fn delete(name: &str) -> Result<(), String> { held().delete(&Keychain, name) }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::cell::{Cell, RefCell};
        #[derive(Default)]
        struct Pretend { items: RefCell<BTreeMap<String, String>>, refuses: Cell<bool>, writes: Cell<u32> }
        impl Store for Pretend {
            fn read(&self, name: &str) -> Result<Option<String>, String> {
                if self.refuses.get() { return Err("no".into()); }
                Ok(self.items.borrow().get(name).cloned())
            }
            fn write(&self, name: &str, value: &str) -> Result<(), String> {
                if self.refuses.get() { return Err("no".into()); }
                self.writes.set(self.writes.get() + 1);
                self.items.borrow_mut().insert(name.into(), value.into());
                Ok(())
            }
            fn delete(&self, name: &str) -> Result<(), String> { self.items.borrow_mut().remove(name); Ok(()) }
        }
        #[test]
        fn old_entries_move_into_the_one() {
            let store = Pretend::default();
            store.write("account-session", "a").unwrap();
            store.write("computer-1", "b").unwrap();
            let mut held = Together::default();
            assert_eq!(held.read(&store, "account-session").unwrap().as_deref(), Some("a"));
            assert_eq!(held.read(&store, "computer-1").unwrap().as_deref(), Some("b"));
            assert_eq!(held.read(&store, "computer-2").unwrap(), None);
            assert_eq!(store.items.borrow().keys().collect::<Vec<_>>(), [ALL]);
            // The next run finds both there.
            let mut held = Together::default();
            assert_eq!(held.read(&store, "computer-1").unwrap().as_deref(), Some("b"));
            held.delete(&store, "computer-1").unwrap();
            assert_eq!(Together::default().read(&store, "computer-1").unwrap(), None);
            assert_eq!(Together::default().read(&store, "account-session").unwrap().as_deref(), Some("a"));
        }
        #[test]
        fn a_refusal_loses_nothing() {
            let store = Pretend::default();
            store.write("account-session", "a").unwrap();
            store.refuses.set(true);
            let mut held = Together::default();
            assert!(held.read(&store, "account-session").is_err());
            assert!(held.write(&store, "x", "y").is_err());
            store.refuses.set(false);
            assert_eq!(held.read(&store, "account-session").unwrap().as_deref(), Some("a"));
        }
        #[test]
        fn two_windows_keep_each_others_changes() {
            let store = Pretend::default();
            let (mut one, mut two) = (Together::default(), Together::default());
            one.write(&store, "a", "1").unwrap();
            assert_eq!(two.read(&store, "a").unwrap().as_deref(), Some("1"));
            one.write(&store, "b", "2").unwrap();
            two.write(&store, "c", "3").unwrap();
            assert_eq!(Together::default().all(&store).unwrap().len(), 3);
        }
        #[test]
        fn saving_the_same_again_writes_nothing() {
            let store = Pretend::default();
            let mut held = Together::default();
            for _ in 0..3 { held.write(&store, "x", "y").unwrap(); }
            assert_eq!(store.writes.get(), 1);
        }
    }
}
pub fn save(name: &str, value: &str) -> Result<(), String> {
    session().items.insert(name.into(), Some(value.into()));
    write(name, value)
}
pub fn forget(name: &str) -> Result<(), String> {
    session().items.insert(name.into(), None);
    delete(name)
}
#[cfg(not(target_os = "linux"))]
fn unavailable() -> String {
    "Secure storage is unavailable. Unlock your system keychain to remember this device.".into()
}
#[cfg(target_os = "linux")]
fn unavailable() -> String {
    "Secpar could not read or save its key file (~/.local/share/secpar/secrets.json).".into()
}

/// `$XDG_DATA_HOME/secpar/secrets.json` (normally `~/.local/share`): one JSON object of names and
/// values, the folder 0700 and the file 0600. Saves go to a new file that replaces the old one.
#[cfg(target_os = "linux")]
mod file {
    use super::unavailable;
    use std::collections::BTreeMap;
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    use std::path::{Path, PathBuf};

    /// One change at a time from this process.
    static WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn path() -> Result<PathBuf, String> {
        let base = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
            .ok_or_else(unavailable)?;
        Ok(base.join("secpar/secrets.json"))
    }

    pub(super) fn all(path: &Path) -> Result<BTreeMap<String, String>, String> {
        match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| unavailable()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(_) => Err(unavailable()),
        }
    }

    pub(super) fn store(path: &Path, items: &BTreeMap<String, String>) -> Result<(), String> {
        let dir = path.parent().ok_or_else(unavailable)?;
        std::fs::create_dir_all(dir).map_err(|_| unavailable())?;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        let fresh = path.with_extension("json.new");
        let bytes = serde_json::to_vec(items).map_err(|_| unavailable())?;
        let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&fresh).map_err(|_| unavailable())?;
        // The mode only applies to a new file; a leftover from an interrupted save is fixed here.
        file.set_permissions(std::fs::Permissions::from_mode(0o600)).map_err(|_| unavailable())?;
        file.write_all(&bytes).and_then(|()| file.sync_all()).map_err(|_| unavailable())?;
        std::fs::rename(&fresh, path).map_err(|_| unavailable())
    }

    pub(super) fn change(path: &Path, name: &str, value: Option<&str>) -> Result<(), String> {
        let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
        let mut items = all(path)?;
        let changed = match value {
            Some(v) => items.insert(name.into(), v.into()).as_deref() != Some(v),
            None => items.remove(name).is_some(),
        };
        if changed { store(path, &items) } else { Ok(()) }
    }

    pub fn read(name: &str) -> Result<Option<String>, String> {
        Ok(all(&path()?)?.remove(name))
    }
    pub fn write(name: &str, value: &str) -> Result<(), String> {
        change(&path()?, name, Some(value))
    }
    pub fn delete(name: &str) -> Result<(), String> {
        change(&path()?, name, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "linux")]
    #[test]
    fn the_key_file_keeps_values_and_only_the_user_reads_it() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("secpar-vault-{}", std::process::id()));
        let path = dir.join("secpar/secrets.json");
        file::change(&path, "a", Some("one")).unwrap();
        file::change(&path, "b", Some("two")).unwrap();
        file::change(&path, "a", None).unwrap();
        let items = file::all(&path).unwrap();
        assert_eq!((items.get("a"), items.get("b").map(String::as_str)), (None, Some("two")));
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(path.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    #[ignore = "Requires an unlocked OS credential store"]
    fn real_system_credential_roundtrip() {
        let name = format!(
            "validation-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        save(&name, "Secpar disposable storage check").unwrap();
        let loaded = load(&name);
        let removed = forget(&name);
        assert_eq!(
            loaded.unwrap().as_deref(),
            Some("Secpar disposable storage check")
        );
        removed.unwrap();
        assert!(load(&name).unwrap().is_none());
    }
}

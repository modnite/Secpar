//! Where the computers this device has met are kept (secpar_client::met): an encrypted file beside
//! the settings, its key with the other secrets. The system's store takes only short ones.
use base64::Engine;
use secpar_client::met::{self, Keep};
use std::path::PathBuf;

const KEY: &str = "met-key";

fn path() -> Option<PathBuf> {
    crate::client_settings::path().map(|p| p.with_file_name("met.bin"))
}
fn key() -> Option<[u8; 32]> {
    let text = crate::vault::load(KEY).ok()??;
    base64::engine::general_purpose::STANDARD.decode(text).ok()?.try_into().ok()
}
fn make_key() -> Option<[u8; 32]> {
    use ring::rand::{SecureRandom, SystemRandom};
    // Only when the store says there is none: a store that is locked now has the old one.
    if crate::vault::load(KEY).ok()?.is_some() {
        return key();
    }
    let mut new = [0u8; 32];
    SystemRandom::new().fill(&mut new).ok()?;
    crate::vault::save(KEY, &base64::engine::general_purpose::STANDARD.encode(new)).ok()?;
    Some(new)
}

/// `writes`: false for a second window's process, which only reads what the app keeps.
pub fn start(writes: bool) {
    let load = || met::unlock(&key()?, &std::fs::read(path()?).ok()?);
    let save = move |text: &str| {
        let (true, Some(path)) = (writes, path()) else { return };
        let text = text.to_string();
        // Off the connection's thread: the store can take its time.
        static LAST: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
        let first = LAST.lock().unwrap().replace(text).is_none();
        if first {
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(300));
                let Some(text) = LAST.lock().unwrap().take() else { return };
                let Some(locked) = make_key().and_then(|k| met::lock_up(&k, &text)) else { return };
                let temp = path.with_extension("tmp");
                if let Some(dir) = path.parent() { let _ = std::fs::create_dir_all(dir); }
                if std::fs::write(&temp, locked).is_ok() { let _ = std::fs::rename(&temp, &path); }
            });
        }
    };
    met::keep_in(Keep { load: Box::new(load), save: Box::new(save) });
}

//! The hosting log. Every line still goes to the terminal or the journal, and to a file as well: an app
//! that restarted itself has neither.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::OnceLock;

/// The file starts over at this size, and the one before is kept.
const LIMIT: u64 = 512 * 1024;

static FILE: OnceLock<SyncSender<String>> = OnceLock::new();

/// Where this crate's `eprintln!` ends up.
pub(crate) fn line(text: std::fmt::Arguments) {
    let text = text.to_string();
    if let Some(file) = FILE.get() {
        // A stream never waits for the disk: with this many lines waiting, one is left out.
        let _ = file.try_send(format!("{} {text}\n", crate::now_us() / 1_000_000));
    }
    // Unlike eprintln, no panic when nobody reads it any more.
    let _ = writeln!(std::io::stderr(), "{text}");
}

fn old(path: &Path) -> PathBuf {
    path.with_extension("old.log")
}

/// Writes the lines to `dir/host.log` from now on.
pub fn keep(dir: &Path) {
    let path = dir.join("host.log");
    let (tx, rx) = sync_channel::<String>(1024);
    if FILE.set(tx).is_err() {
        return;
    }
    std::thread::spawn(move || {
        while let Ok(mut text) = rx.recv() {
            text.extend(rx.try_iter());
            append(&path, &text, LIMIT);
        }
    });
}

fn append(path: &Path, text: &str, limit: u64) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if std::fs::metadata(path).is_ok_and(|m| m.len() + text.len() as u64 > limit) {
        let _ = std::fs::rename(path, old(path));
    }
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = file.write_all(text.as_bytes());
    }
}

/// What the file holds, the older part first.
pub fn read(dir: &Path) -> String {
    let path = dir.join("host.log");
    let part = |p: &Path| std::fs::read(p).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    part(&old(&path)) + &part(&path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_starts_over_and_keeps_the_part_before() {
        let dir = std::env::temp_dir().join(format!("secpar-hostlog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("host.log");
        for n in 0..5 {
            append(&path, &format!("line {n}\n"), 16);
        }
        assert_eq!(read(&dir), "line 2\nline 3\nline 4\n");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

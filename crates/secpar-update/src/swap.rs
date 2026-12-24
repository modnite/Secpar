//! Putting a portable copy's new files in place, with a way back.
//!
//! The new files are unpacked into `.secpar-update/new` inside the copy's folder first, so a full
//! disk or a damaged archive changes nothing. Then each one trades places with the file it
//! replaces, by renaming (Windows and Linux both allow that for a program that is running), and the
//! old one waits in `.secpar-update/old`. If anything fails, or the new version doesn't start, the
//! old files go back. Only files on Secpar's own list ([LIST]) are ever moved.
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, io, path::{Component, Path, PathBuf}};

const WORK: &str = ".secpar-update";
/// In the portable archive: the path of each file in it, one a line.
pub const LIST: &str = "secpar-files.txt";

#[derive(Serialize, Deserialize, Default)]
struct Journal {
    /// Every file to move, in order.
    files: Vec<String>,
    /// Those of them that weren't there before.
    added: Vec<String>,
    /// All moved: what is left in the work folder is only the old version.
    done: bool,
}

fn work(root: &Path) -> PathBuf { root.join(WORK) }
fn journal_path(root: &Path) -> PathBuf { work(root).join("journal.json") }

fn write_journal(root: &Path, journal: &Journal) -> io::Result<()> {
    let next = work(root).join("journal.next");
    let mut file = std::fs::File::create(&next)?;
    serde_json::to_writer(&mut file, journal)?;
    file.sync_all()?;
    std::fs::rename(next, journal_path(root))
}

fn safe(path: &str) -> bool {
    !path.is_empty() && !path.contains([':', '\\']) && Path::new(path).components().all(|c| matches!(c, Component::Normal(_)))
        && !path.starts_with(WORK)
}

fn there(path: &Path) -> bool { std::fs::symlink_metadata(path).is_ok() }

/// An empty folder to unpack the new version into.
pub fn staging(root: &Path) -> Result<PathBuf, String> {
    let work = work(root);
    if there(&work) {
        std::fs::remove_dir_all(&work).map_err(|_| "Could not write to Secpar's folder")?;
    }
    let new = work.join("new");
    std::fs::create_dir_all(&new).map_err(|e| place_error(&e))?;
    Ok(new)
}

/// What to say when writing beside the running copy failed.
pub fn place_error(error: &io::Error) -> String {
    if error.kind() == io::ErrorKind::StorageFull { "Not enough space".into() } else { "Could not write to Secpar's folder".into() }
}

fn walk(dir: &Path, prefix: &str, out: &mut BTreeSet<String>) -> io::Result<()> {
    for item in std::fs::read_dir(dir)? {
        let item = item?;
        let name = item.file_name().into_string().map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
        let path = format!("{prefix}{name}");
        if item.file_type()?.is_dir() { walk(&item.path(), &format!("{path}/"), out)?; } else { out.insert(path); }
    }
    Ok(())
}

/// Moves the staged version into place. On any error everything is as it was.
pub fn swap(root: &Path) -> Result<(), String> {
    swap_with(root, &mut |from, to| std::fs::rename(from, to))
}

type Rename<'a> = &'a mut dyn FnMut(&Path, &Path) -> io::Result<()>;

fn swap_with(root: &Path, rename: Rename) -> Result<(), String> {
    let result = place(root, rename);
    if result.is_err() {
        // The way back must not depend on what just failed.
        undo(root)?;
    }
    result.map_err(|e| place_error(&e))
}

fn place(root: &Path, rename: Rename) -> io::Result<()> {
    let (new, old) = (work(root).join("new"), work(root).join("old"));
    let mut files = BTreeSet::new();
    walk(&new, "", &mut files)?;
    if files.is_empty() || !files.iter().all(|f| safe(f)) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    // A file the new version no longer has goes too, but only if the old version brought it.
    let listed = std::fs::read_to_string(root.join(LIST)).unwrap_or_default();
    let dropped: Vec<String> = listed.lines().map(str::trim).filter(|f| safe(f) && !files.contains(*f) && root.join(f).is_file()).map(String::from).collect();
    // The program last: if the power goes halfway, the old one still starts and puts the rest back.
    let (programs, rest): (Vec<_>, Vec<_>) = files.iter().cloned().partition(|f| f.rsplit('/').next().is_some_and(|n| n.starts_with("secpar-desktop")));
    let mut journal = Journal { files: dropped.into_iter().chain(rest).chain(programs).collect(), ..Default::default() };
    for f in &journal.files {
        if root.join(f).is_dir() {
            return Err(io::ErrorKind::IsADirectory.into());
        }
    }
    journal.added = files.iter().filter(|f| !there(&root.join(f))).cloned().collect();
    write_journal(root, &journal)?;
    for f in &journal.files {
        let target = root.join(f);
        for folder in [target.parent(), old.join(f).parent()].into_iter().flatten() {
            std::fs::create_dir_all(folder)?;
        }
        if there(&target) {
            rename(&target, &old.join(f))?;
        }
        if files.contains(f) {
            rename(&new.join(f), &target)?;
        }
    }
    journal.done = true;
    write_journal(root, &journal)
}

/// Puts the old version back, whether the swap ended halfway or finished.
pub fn undo(root: &Path) -> Result<(), String> {
    let Some(journal) = std::fs::read(journal_path(root)).ok().and_then(|j| serde_json::from_slice::<Journal>(&j).ok()) else {
        let _ = std::fs::remove_dir_all(work(root));
        return Ok(());
    };
    let (new, old) = (work(root).join("new"), work(root).join("old"));
    let mut stuck = None;
    for f in journal.files.iter().rev().filter(|f| safe(f)) {
        let (target, before, after) = (root.join(f), old.join(f), new.join(f));
        let moved_in = there(&target) && !there(&after) && (there(&before) || journal.added.contains(f));
        let back = (|| {
            if moved_in {
                std::fs::create_dir_all(after.parent().unwrap_or(&new))?;
                std::fs::rename(&target, &after)?;
            }
            if there(&before) { std::fs::rename(&before, &target)?; }
            io::Result::Ok(())
        })();
        if back.is_err() { stuck = Some(f.clone()); }
    }
    match stuck {
        // The work folder stays, so the next start tries again.
        Some(f) => {
            let _ = write_journal(root, &Journal { done: false, ..journal });
            Err(format!("Could not put back {f}"))
        }
        None => { let _ = std::fs::remove_dir_all(work(root)); Ok(()) }
    }
}

/// At the start of a portable copy: throws away the old version after an update that worked, and
/// puts it back after one that was cut off. True when it was put back.
pub fn settle(root: &Path) -> bool {
    if !there(&work(root)) {
        return false;
    }
    let journal = std::fs::read(journal_path(root)).ok().and_then(|j| serde_json::from_slice::<Journal>(&j).ok());
    if journal.is_some_and(|j| !j.done) {
        return undo(root).is_ok();
    }
    // The version this one replaced may still be closing; what can't go now goes next time.
    for folder in ["new", "old"] {
        let _ = std::fs::remove_dir_all(work(root).join(folder));
    }
    if !there(&work(root).join("old")) {
        let _ = std::fs::remove_dir_all(work(root));
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn write(root: &Path, files: &[(&str, &str)]) {
        for (path, text) in files {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
    }
    fn read(root: &Path) -> BTreeMap<String, String> {
        let mut files = BTreeSet::new();
        walk(root, "", &mut files).unwrap();
        files.into_iter().map(|f| (f.clone(), std::fs::read_to_string(root.join(&f)).unwrap())).collect()
    }
    /// A copy with the owner's own notes in it, and a new version that changes, adds and drops files.
    fn copy() -> (PathBuf, BTreeMap<String, String>) {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!("secpar-swap-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        write(&root, &[("secpar-desktop.exe", "old"), ("lib/a.dll", "old a"), ("lib/gone.dll", "gone"), ("notes.txt", "mine"), ("lib/mine.txt", "mine"),
            (LIST, "secpar-desktop.exe\nlib/a.dll\nlib/gone.dll\nsecpar-files.txt\n../outside\nlib\n")]);
        let before = read(&root);
        write(&staging(&root).unwrap(), &[("secpar-desktop.exe", "new"), ("lib/a.dll", "new a"), ("more/b.dll", "b"), (LIST, "secpar-desktop.exe\nlib/a.dll\nmore/b.dll\nsecpar-files.txt\n")]);
        (root, before)
    }

    #[test]
    fn replaces_adds_and_drops_only_its_own_files() {
        let (root, before) = copy();
        swap(&root).unwrap();
        assert!(!settle(&root));
        let after = read(&root);
        assert_eq!(after["secpar-desktop.exe"], "new");
        assert_eq!(after["lib/a.dll"], "new a");
        assert_eq!(after["more/b.dll"], "b");
        assert_eq!((&after["notes.txt"], &after["lib/mine.txt"]), (&before["notes.txt"], &before["lib/mine.txt"]));
        assert!(!after.contains_key("lib/gone.dll"));
        assert!(!there(&work(&root)));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_failure_at_any_step_leaves_the_old_version() {
        for fail_at in 0.. {
            let (root, before) = copy();
            let mut step = 0;
            let result = swap_with(&root, &mut |from, to| {
                step += 1;
                if step == fail_at + 1 { return Err(io::ErrorKind::PermissionDenied.into()); }
                std::fs::rename(from, to)
            });
            if result.is_ok() {
                assert_eq!(fail_at, 8, "every rename was made to fail once");
                std::fs::remove_dir_all(root).unwrap();
                break;
            }
            assert_eq!(read(&root), before, "failed at {fail_at}");
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn a_swap_cut_off_at_any_step_is_undone_at_the_next_start() {
        for stop_at in 0..8 {
            let (root, before) = copy();
            let mut step = 0;
            // Power off: nothing after this step happens, the undo included.
            let _ = place(&root, &mut |from, to| {
                step += 1;
                if step > stop_at { return Err(io::ErrorKind::Interrupted.into()); }
                std::fs::rename(from, to)
            });
            assert!(settle(&root));
            assert_eq!(read(&root), before, "stopped at {stop_at}");
            assert!(!there(&work(&root)));
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn a_new_version_that_does_not_start_goes_back() {
        let (root, before) = copy();
        swap(&root).unwrap();
        undo(&root).unwrap();
        assert_eq!(read(&root), before);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_unfinished_unpack_changes_nothing() {
        let (root, before) = copy();
        assert!(!settle(&root), "nothing was swapped yet, so nothing is put back");
        assert_eq!(read(&root), before);
        std::fs::remove_dir_all(root).unwrap();
    }
}

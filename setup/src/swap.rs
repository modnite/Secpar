//! Puts new files in place in two steps, so that a failed update can be undone.
//!
//! The files are first written to a staging folder inside the install folder, while the old
//! version keeps running. Only then are they swapped in by renaming, which is quick, with each old
//! file set aside. [Staged::undo] renames everything back; [Staged::finish] deletes the old files.
use std::io::{Error, ErrorKind, Result, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

const NEW: &str = ".update-new";
const OLD: &str = ".update-old";

pub struct Staged {
    root: PathBuf,
    /// Files that differ from the installed ones, relative to the root.
    changed: Vec<PathBuf>,
    /// What has been swapped so far: the file, and whether an old one was set aside.
    swapped: Vec<(PathBuf, bool)>,
}

impl Staged {
    /// Starts with an empty staging folder in `root`, after clearing up what an update that was
    /// cut off (a power cut) left behind.
    pub fn begin(root: &Path) -> Result<Self> {
        std::fs::create_dir_all(root)?;
        let old = root.join(OLD);
        if old.exists() {
            recover(&old, root)?;
            std::fs::remove_dir_all(&old)?;
        }
        let new = root.join(NEW);
        if new.exists() {
            std::fs::remove_dir_all(&new)?;
        }
        std::fs::create_dir_all(&new)?;
        Ok(Self { root: root.to_path_buf(), changed: Vec::new(), swapped: Vec::new() })
    }

    /// Stages one file, unless the installed one is the same already.
    pub fn add(&mut self, relative: &Path, bytes: &[u8]) -> Result<()> {
        if same(&self.root.join(relative), bytes) {
            return Ok(());
        }
        let target = self.root.join(NEW).join(relative);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut file = std::fs::File::create(&target)?;
        file.write_all(bytes)?;
        // On the disk before anything is renamed: a power cut must not leave an empty program.
        file.sync_all()?;
        self.changed.push(relative.to_path_buf());
        Ok(())
    }

    pub fn changed(&self) -> &[PathBuf] {
        &self.changed
    }

    /// Where a changed file waits until the swap.
    pub fn staged(&self, relative: &Path) -> PathBuf {
        self.root.join(NEW).join(relative)
    }

    /// Puts every staged file in place. On an error the old files are back before it returns.
    pub fn swap(&mut self) -> Result<()> {
        for relative in self.changed.clone() {
            if let Err(err) = self.swap_one(&relative) {
                let message = format!("Setup couldn't replace {}: {err}", self.root.join(&relative).display());
                return Err(Error::new(err.kind(), match self.undo() {
                    Ok(()) => message,
                    Err(undo) => format!("{message}. {undo}"),
                }));
            }
        }
        Ok(())
    }

    fn swap_one(&mut self, relative: &Path) -> Result<()> {
        let (target, aside) = (self.root.join(relative), self.root.join(OLD).join(relative));
        for path in [&target, &aside] {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let had = target.exists();
        if had {
            rename(&target, &aside)?;
        }
        // Noted before the second rename, so that undo puts the old file back if it fails.
        self.swapped.push((relative.to_path_buf(), had));
        rename(&self.staged(relative), &target)
    }

    /// Puts the old files back and removes the ones that weren't there before. Goes on past a
    /// file that can't be moved, and reports the first such error at the end.
    pub fn undo(&mut self) -> Result<()> {
        let mut first = None;
        while let Some((relative, had)) = self.swapped.pop() {
            let target = self.root.join(&relative);
            let staged = self.staged(&relative);
            // Out of the way first: a program that still runs can be renamed, not replaced.
            let moved = if target.exists() { rename(&target, &staged) } else { Ok(()) };
            let result = moved.and_then(|()| if had { rename(&self.root.join(OLD).join(&relative), &target) } else { Ok(()) });
            if let Err(err) = result {
                first.get_or_insert(Error::new(err.kind(), format!("Setup couldn't put {} back: {err}", target.display())));
            }
        }
        first.map_or(Ok(()), Err)
    }

    /// Deletes the staging folder and the old files. Returns what is still in use, for Windows to
    /// delete at the next restart (files first, then their folders).
    pub fn finish(self) -> Vec<PathBuf> {
        let mut left = Vec::new();
        // An undo that failed leaves old files here that are the only copy.
        let keep_old = !self.swapped.is_empty() && self.swapped.iter().any(|(relative, _)| !self.root.join(relative).exists());
        for name in if keep_old { &[NEW][..] } else { &[NEW, OLD][..] } {
            clear(&self.root.join(name), &mut left);
        }
        left
    }
}

/// Moves back any old file whose place is empty: the swap stopped between its two renames.
fn recover(old: &Path, root: &Path) -> Result<()> {
    std::fs::create_dir_all(root)?;
    for item in std::fs::read_dir(old)? {
        let item = item?;
        let target = root.join(item.file_name());
        if item.file_type()?.is_dir() {
            recover(&item.path(), &target)?;
        } else if !target.exists() {
            rename(&item.path(), &target)?;
        }
    }
    Ok(())
}

fn clear(path: &Path, left: &mut Vec<PathBuf>) {
    if !path.exists() {
        return;
    }
    if path.is_dir() {
        for item in std::fs::read_dir(path).into_iter().flatten().flatten() {
            clear(&item.path(), left);
        }
        if std::fs::remove_dir(path).is_err() {
            left.push(path.to_path_buf());
        }
    } else if std::fs::remove_file(path).is_err() {
        left.push(path.to_path_buf());
    }
}

fn same(path: &Path, bytes: &[u8]) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == bytes.len() as u64) && std::fs::read(path).is_ok_and(|old| old == bytes)
}

/// Renames, waiting up to five seconds for a program or a virus scan that holds the file.
fn rename(from: &Path, to: &Path) -> Result<()> {
    let mut last = Error::from(ErrorKind::Other);
    for attempt in 0..20 {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            // Waiting won't make it appear.
            Err(err) if err.kind() == ErrorKind::NotFound => return Err(err),
            Err(err) => last = err,
        }
        if attempt < 19 {
            std::thread::sleep(Duration::from_millis(if cfg!(test) { 1 } else { 250 }));
        }
    }
    Err(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);
    impl Folder {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("secpar-swap-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(path.join("vdd")).unwrap();
            for (file, text) in [("app.exe", "app 1"), ("host.exe", "host 1"), ("vdd/driver.dll", "driver 1"), ("mine.txt", "not Secpar's")] {
                std::fs::write(path.join(file), text).unwrap();
            }
            Self(path)
        }
        fn read(&self, file: &str) -> String {
            std::fs::read_to_string(self.0.join(file)).unwrap_or_else(|_| "missing".into())
        }
        fn files(&self) -> Vec<String> {
            let mut names: Vec<_> = std::fs::read_dir(&self.0).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
            names.sort();
            names
        }
        fn stage(&self) -> Staged {
            let mut staged = Staged::begin(&self.0).unwrap();
            for (file, text) in [("app.exe", "app 2"), ("host.exe", "host 2"), ("vdd/driver.dll", "driver 1"), ("new/extra.dll", "extra 2")] {
                staged.add(Path::new(file), text.as_bytes()).unwrap();
            }
            staged
        }
        fn is_old(&self) {
            assert_eq!([self.read("app.exe"), self.read("host.exe"), self.read("vdd/driver.dll"), self.read("new/extra.dll")], ["app 1", "host 1", "driver 1", "missing"]);
        }
        fn is_new(&self) {
            assert_eq!([self.read("app.exe"), self.read("host.exe"), self.read("vdd/driver.dll"), self.read("new/extra.dll")], ["app 2", "host 2", "driver 1", "extra 2"]);
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn only_changed_files_are_swapped_and_nothing_is_left_over() {
        let folder = Folder::new("good");
        let mut staged = folder.stage();
        assert_eq!(staged.changed(), [Path::new("app.exe"), Path::new("host.exe"), Path::new("new/extra.dll")]);
        folder.is_old();
        staged.swap().unwrap();
        folder.is_new();
        assert!(staged.finish().is_empty());
        folder.is_new();
        assert_eq!(folder.files(), ["app.exe", "host.exe", "mine.txt", "new", "vdd"]);
        assert_eq!(folder.read("mine.txt"), "not Secpar's");
    }

    #[test]
    fn a_version_that_does_not_start_is_undone() {
        let folder = Folder::new("undo");
        let mut staged = folder.stage();
        staged.swap().unwrap();
        staged.undo().unwrap();
        folder.is_old();
        assert!(staged.finish().is_empty());
        folder.is_old();
    }

    #[test]
    fn a_failure_at_any_file_puts_the_old_ones_back() {
        for broken in ["app.exe", "host.exe", "new/extra.dll"] {
            let folder = Folder::new(&format!("fail-{}", broken.replace(['/', '.'], "-")));
            let mut staged = folder.stage();
            // Gone from the staging folder, as when an antivirus takes it away.
            std::fs::remove_file(staged.staged(Path::new(broken))).unwrap();
            assert!(staged.swap().is_err(), "{broken}");
            folder.is_old();
            assert!(staged.finish().is_empty());
            folder.is_old();
        }
    }

    #[test]
    fn a_power_cut_in_the_middle_is_repaired_by_the_next_run() {
        let folder = Folder::new("power");
        let mut staged = folder.stage();
        staged.swap_one(Path::new("app.exe")).unwrap();
        std::fs::rename(folder.0.join("host.exe"), folder.0.join(OLD).join("host.exe")).unwrap();
        drop(staged);
        assert_eq!(folder.read("host.exe"), "missing");
        let staged = Staged::begin(&folder.0).unwrap();
        assert_eq!([folder.read("app.exe"), folder.read("host.exe")], ["app 2", "host 1"]);
        assert!(!folder.0.join(OLD).exists());
        staged.finish();
    }

    #[test]
    fn a_first_install_starts_from_no_folder() {
        let folder = Folder::new("fresh");
        let root = folder.0.join("Secpar");
        let mut staged = Staged::begin(&root).unwrap();
        staged.add(Path::new("app.exe"), b"app 2").unwrap();
        staged.swap().unwrap();
        staged.finish();
        assert_eq!(std::fs::read(root.join("app.exe")).unwrap(), b"app 2");
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
    }
}

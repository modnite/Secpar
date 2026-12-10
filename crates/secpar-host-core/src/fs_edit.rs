//! Changing files on the host from a connected device: new folder, rename, move, delete, and where
//! an upload may land. Shared by every desktop host. Each host passes the folders an edit must
//! never reach (its system folders) and decides who may edit at all; friends never may.
use std::path::{Component, Path, PathBuf};

/// Why an edit was refused, as the `code` of an `error` reply. The client words it.
#[derive(Debug, PartialEq)]
pub enum Refusal {
    /// A system folder, a drive or home root, or a path that is not absolute.
    Protected,
    /// The new name is empty, a path, or not allowed on Windows.
    BadName,
    /// Something by that name is already there.
    Exists,
    /// Gone, or not a folder where one is needed.
    Missing,
    /// A folder moved into itself.
    IntoItself,
    /// The system refused (permissions, in use).
    Failed(String),
}
impl Refusal {
    pub fn code(&self) -> &'static str {
        match self {
            Refusal::Protected => "protected",
            Refusal::BadName => "bad_name",
            Refusal::Exists => "exists",
            Refusal::Missing => "missing",
            Refusal::IntoItself => "into_itself",
            Refusal::Failed(_) => "denied",
        }
    }
    pub fn message(&self) -> String {
        match self {
            Refusal::Failed(why) => why.clone(),
            other => other.code().replace('_', " "),
        }
    }
}
impl From<std::io::Error> for Refusal {
    fn from(e: std::io::Error) -> Self {
        match e.kind() {
            std::io::ErrorKind::NotFound => Refusal::Missing,
            std::io::ErrorKind::AlreadyExists => Refusal::Exists,
            _ => Refusal::Failed(e.to_string()),
        }
    }
}

/// A name a file or folder may take on every system: not empty, not `.` or `..`, no separators,
/// no characters or device names Windows forbids, no trailing dot or space, at most 200 chars.
pub fn name_ok(name: &str) -> bool {
    let reserved = {
        let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
        matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.as_bytes()[3].is_ascii_digit())
    };
    !name.is_empty()
        && name.chars().count() <= 200
        && name != "."
        && name != ".."
        && !name.ends_with(['.', ' '])
        && !name.starts_with(' ')
        && !name.chars().any(|c| c < ' ' || "<>:\"/\\|?*".contains(c))
        && !reserved
}

/// An absolute path with no `..`, not a root itself, and outside every `protected` folder.
/// Returns it as a path. Case is ignored in the comparison, as on Windows.
pub fn editable(path: &str, protected: &[PathBuf]) -> Result<PathBuf, Refusal> {
    let p = PathBuf::from(path);
    if !p.is_absolute() || p.components().any(|c| matches!(c, Component::ParentDir | Component::CurDir)) {
        return Err(Refusal::Protected);
    }
    // A drive or the filesystem root has no parent to put it back in.
    if p.parent().is_none() || p.file_name().is_none() {
        return Err(Refusal::Protected);
    }
    let lower = |q: &Path| q.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_lowercase();
    let mine = lower(&p);
    for root in protected {
        let r = lower(root);
        if !r.is_empty() && (mine == r || mine.starts_with(&format!("{r}/"))) {
            return Err(Refusal::Protected);
        }
    }
    // Windows keeps its own state in these at every drive root.
    if p.components().any(|c| matches!(c, Component::Normal(n) if { let n = n.to_string_lossy().to_lowercase(); n == "$recycle.bin" || n == "system volume information" })) {
        return Err(Refusal::Protected);
    }
    Ok(p)
}

/// A folder an upload or a new folder may go into: editable and an existing folder. Unlike
/// `editable`, a drive root is fine here, because nothing at the root itself changes.
pub fn target_dir(path: &str, protected: &[PathBuf]) -> Result<PathBuf, Refusal> {
    let p = PathBuf::from(path);
    let root = p.is_absolute() && p.parent().is_none();
    let p = if root { p } else { editable(path, protected)? };
    if !p.is_dir() {
        return Err(Refusal::Missing);
    }
    Ok(p)
}

/// Makes `name` inside `parent`. Returns the folder to list again.
pub fn make_dir(parent: &str, name: &str, protected: &[PathBuf]) -> Result<String, Refusal> {
    let dir = target_dir(parent, protected)?;
    if !name_ok(name) {
        return Err(Refusal::BadName);
    }
    std::fs::create_dir(dir.join(name))?;
    Ok(parent.to_string())
}

/// Gives `path` a new name in the same folder. Returns the folder to list again.
pub fn rename(path: &str, name: &str, protected: &[PathBuf]) -> Result<String, Refusal> {
    let from = editable(path, protected)?;
    if !name_ok(name) {
        return Err(Refusal::BadName);
    }
    std::fs::symlink_metadata(&from)?;
    let parent = from.parent().ok_or(Refusal::Protected)?.to_path_buf();
    let to = parent.join(name);
    // A change of case only is a rename on Windows and macOS, where the "other" name exists.
    let same = to.to_string_lossy().to_lowercase() == from.to_string_lossy().to_lowercase();
    if to.exists() && !same {
        return Err(Refusal::Exists);
    }
    std::fs::rename(&from, &to)?;
    Ok(parent.to_string_lossy().into_owned())
}

/// Moves every path into `to`, keeping their names. Stops at the first refusal; the ones before it
/// stay moved. Across drives, copies and then removes. Returns the folder to list again.
pub fn move_into(paths: &[String], to: &str, protected: &[PathBuf]) -> Result<String, Refusal> {
    let dir = target_dir(to, protected)?;
    let mut from_dir = None;
    for path in paths {
        let from = editable(path, protected)?;
        std::fs::symlink_metadata(&from)?;
        if dir.starts_with(&from) {
            return Err(Refusal::IntoItself);
        }
        let name = from.file_name().ok_or(Refusal::Protected)?;
        let dest = dir.join(name);
        if dest == from {
            continue;
        }
        if dest.exists() {
            return Err(Refusal::Exists);
        }
        if std::fs::rename(&from, &dest).is_err() {
            copy_tree(&from, &dest)?;
            remove(&from)?;
        }
        from_dir = from.parent().map(|p| p.to_string_lossy().into_owned());
    }
    Ok(from_dir.unwrap_or_else(|| to.to_string()))
}

/// Deletes every path, folders with what is in them. For good: the client asks first. Stops at the
/// first refusal. Returns the folder to list again.
pub fn delete(paths: &[String], protected: &[PathBuf]) -> Result<String, Refusal> {
    let mut parent = String::new();
    for path in paths {
        let p = editable(path, protected)?;
        remove(&p)?;
        parent = p.parent().map(|q| q.to_string_lossy().into_owned()).unwrap_or_default();
    }
    Ok(parent)
}

fn remove(p: &Path) -> std::io::Result<()> {
    let m = std::fs::symlink_metadata(p)?;
    if m.is_dir() { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) }
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    let m = std::fs::symlink_metadata(from)?;
    if m.is_dir() {
        std::fs::create_dir(to)?;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            copy_tree(&e.path(), &to.join(e.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(from, to).map(|_| ())
    }
}

/// Whether a message is one of the edits, which hosts gate together.
/// Folders the OS needs. A host runs as SYSTEM or root, so no client may change these.
pub fn system_folders() -> Vec<PathBuf> {
    if cfg!(windows) {
        ["SystemRoot", "WINDIR", "ProgramFiles", "ProgramFiles(x86)", "ProgramW6432", "ProgramData"]
            .iter()
            .filter_map(|k| std::env::var_os(k))
            .map(PathBuf::from)
            .collect()
    } else {
        ["/bin", "/boot", "/dev", "/etc", "/lib", "/lib32", "/lib64", "/libx32", "/opt", "/proc", "/run", "/sbin", "/snap", "/sys", "/usr", "/var", "/System", "/Library", "/Applications", "/private"]
            .iter()
            .map(PathBuf::from)
            .collect()
    }
}

pub fn is_edit(m: &crate::proto::ClientMsg) -> bool {
    use crate::proto::ClientMsg::*;
    matches!(m, FsMkdir { .. } | FsRename { .. } | FsMove { .. } | FsDelete { .. })
}

/// Does one edit and words the answer: `fs.done` with the folder to list again, or an `error`.
/// Blocking: hosts run it off their message loop, since a delete or a move across drives can take time.
pub fn run(m: crate::proto::ClientMsg, protected: &[PathBuf]) -> crate::proto::ServerMsg {
    use crate::proto::{ClientMsg::*, ServerMsg};
    let of = m.t();
    let done = match m {
        FsMkdir { path, name } => make_dir(&path, &name, protected),
        FsRename { path, name } => rename(&path, &name, protected),
        FsMove { paths, to } => move_into(&paths, &to, protected),
        FsDelete { paths } => delete(&paths, protected),
        _ => return ServerMsg::error("bad_request", "not a file edit", Some(of)),
    };
    match done {
        Ok(path) => ServerMsg::FsDone { of: of.into(), path },
        Err(r) => ServerMsg::error(r.code(), &r.message(), Some(of)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("secpar-fs-edit-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    fn s(p: &Path) -> String { p.to_string_lossy().into_owned() }

    #[test]
    fn names_that_break_on_some_system_are_refused() {
        for bad in ["", ".", "..", "a/b", "a\\b", "con", "LPT1.txt", "x.", "x ", " x", "a:b", "a*b", "a\u{1}b"] {
            assert!(!name_ok(bad), "{bad:?}");
        }
        for good in ["Photos 2026", "a.b.c", ".config", "Ünïcode"] {
            assert!(name_ok(good), "{good:?}");
        }
    }

    #[test]
    fn roots_relative_paths_and_protected_folders_are_off_limits() {
        // Absolute means a drive letter on Windows.
        let r = if cfg!(windows) { "C:" } else { "" };
        let p = |x: &str| format!("{r}{x}");
        let protected = vec![PathBuf::from(p("/usr")), PathBuf::from("C:\\Windows")];
        assert_eq!(editable("relative/x", &protected), Err(Refusal::Protected));
        assert_eq!(editable(&p("/home/a/../../usr/bin"), &protected), Err(Refusal::Protected));
        assert_eq!(editable(&p("/"), &protected), Err(Refusal::Protected));
        assert_eq!(editable(&p("/usr"), &protected), Err(Refusal::Protected));
        assert_eq!(editable(&p("/usr/bin/ls"), &protected), Err(Refusal::Protected));
        assert!(editable(&p("/usrlocal/x"), &protected).is_ok());
        assert_eq!(editable(&p("/mnt/d/$Recycle.Bin/x"), &protected), Err(Refusal::Protected));
        assert!(editable(&p("/home/a/notes.txt"), &protected).is_ok());
        if cfg!(windows) {
            assert_eq!(editable("c:\\windows\\system32", &protected), Err(Refusal::Protected), "case is ignored");
        }
    }

    #[test]
    fn make_rename_move_and_delete_change_the_folder() {
        let d = tmp("ops");
        std::fs::write(d.join("a.txt"), b"a").unwrap();
        assert_eq!(make_dir(&s(&d), "Box", &[]), Ok(s(&d)));
        assert_eq!(make_dir(&s(&d), "Box", &[]), Err(Refusal::Exists));
        assert_eq!(make_dir(&s(&d), "../out", &[]), Err(Refusal::BadName));
        assert_eq!(rename(&s(&d.join("a.txt")), "b.txt", &[]), Ok(s(&d)));
        assert!(d.join("b.txt").is_file());
        std::fs::write(d.join("c.txt"), b"c").unwrap();
        assert_eq!(rename(&s(&d.join("c.txt")), "b.txt", &[]), Err(Refusal::Exists));
        assert_eq!(move_into(&[s(&d.join("b.txt")), s(&d.join("c.txt"))], &s(&d.join("Box")), &[]), Ok(s(&d)));
        assert!(d.join("Box/b.txt").is_file() && d.join("Box/c.txt").is_file());
        assert_eq!(move_into(&[s(&d.join("Box"))], &s(&d.join("Box")), &[]), Err(Refusal::IntoItself));
        assert_eq!(delete(&[s(&d.join("Box"))], &[]), Ok(s(&d)));
        assert!(!d.join("Box").exists());
        assert_eq!(delete(&[s(&d.join("Box"))], &[]), Err(Refusal::Missing));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn protected_folders_refuse_every_edit() {
        let d = tmp("protected");
        std::fs::write(d.join("keep.txt"), b"k").unwrap();
        let protected = vec![d.clone()];
        assert_eq!(delete(&[s(&d.join("keep.txt"))], &protected), Err(Refusal::Protected));
        assert_eq!(make_dir(&s(&d), "x", &protected), Err(Refusal::Protected));
        assert!(d.join("keep.txt").is_file());
        let _ = std::fs::remove_dir_all(&d);
    }
}

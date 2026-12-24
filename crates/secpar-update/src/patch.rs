//! Update patches: the new download rebuilt from the files already installed.
//!
//! ```text
//! MAGIC | header length (u32 LE) | header (JSON) | xz of: control length, diff length (u64 LE),
//! control, diff, extra
//! ```
//!
//! The header names every installed file the patch was made from, with its size and SHA-256, and the
//! size and SHA-256 of the result. The files, one after another, are the old side of a bsdiff. The
//! result is one ordinary update file (Setup, an archive or a package), so whatever installs a full
//! download installs this one too. A patch is made and tried by the `secpar-patch` tool.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{io::Read, path::{Path, PathBuf}};

pub const MAGIC: &[u8; 8] = b"SECPATC1";
/// Nothing Secpar ships comes near these; a header that asks for more is damaged.
const MAX_BASE: u64 = 400_000_000;
const MAX_RESULT: u64 = 400_000_000;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Base {
    /// Relative path with `/` separators; the updater decides which folder it is under.
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Header {
    pub base: Vec<Base>,
    pub size: u64,
    pub sha256: String,
}

pub fn sha256(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

fn header(patch: &[u8]) -> Option<(Header, &[u8])> {
    let rest = patch.strip_prefix(MAGIC)?;
    let length = u32::from_le_bytes(rest.get(..4)?.try_into().ok()?) as usize;
    let header: Header = serde_json::from_slice(rest.get(4..4usize.checked_add(length)?)?).ok()?;
    let base = header.base.iter().try_fold(0u64, |sum, b| sum.checked_add(b.size))?;
    (base <= MAX_BASE && header.size <= MAX_RESULT).then_some((header, &rest[4 + length..]))
}

/// Rebuilds the new file. `locate` says where each installed file is. Any file that is missing or
/// has changed, or a result that is not the published one, is an error: the caller then downloads
/// the whole update instead.
pub fn apply(patch: &[u8], locate: impl Fn(&str) -> Option<PathBuf>) -> Result<Vec<u8>, String> {
    let (header, body) = header(patch).ok_or("The patch is damaged")?;
    let mut old = Vec::with_capacity(header.base.iter().map(|b| b.size as usize).sum());
    for base in &header.base {
        let path = locate(&base.path).ok_or_else(|| format!("{} is not part of this copy", base.path))?;
        let data = read_exact_size(&path, base.size).ok_or_else(|| format!("{} is missing or changed", base.path))?;
        if sha256(&data) != base.sha256 {
            return Err(format!("{} has changed", base.path));
        }
        old.extend_from_slice(&data);
    }
    let mut parts = Vec::new();
    // Control, diff and extra together: a little more than the result at the very most.
    lzma_rust2::XzReader::new(body, false)
        .take(header.size.saturating_mul(2) + 64_000_000)
        .read_to_end(&mut parts)
        .map_err(|_| "The patch is damaged")?;
    let new = rebuild(&old, &parts, header.size as usize).ok_or("The patch is damaged")?;
    if sha256(&new) != header.sha256 {
        return Err("The patched update failed its check".into());
    }
    Ok(new)
}

fn read_exact_size(path: &Path, size: u64) -> Option<Vec<u8>> {
    if std::fs::metadata(path).ok()?.len() != size {
        return None;
    }
    std::fs::read(path).ok().filter(|d| d.len() as u64 == size)
}

fn rebuild(old: &[u8], parts: &[u8], size: usize) -> Option<Vec<u8>> {
    let number = |at: usize| -> Option<u64> { Some(u64::from_le_bytes(parts.get(at..at + 8)?.try_into().ok()?)) };
    let (control_len, diff_len) = (usize::try_from(number(0)?).ok()?, usize::try_from(number(8)?).ok()?);
    let rest = &parts[16..];
    let control = rest.get(..control_len)?;
    let mut diff = rest.get(control_len..control_len.checked_add(diff_len)?)?;
    let mut extra = &rest[control_len + diff_len..];
    let mut new = Vec::with_capacity(size);
    let mut at = 0i64;
    for step in control.chunks(24) {
        let field = |i: usize| Some(i64::from_le_bytes(step.get(i * 8..i * 8 + 8)?.try_into().ok()?));
        let (add, copy, seek) = (usize::try_from(field(0)?).ok()?, usize::try_from(field(1)?).ok()?, field(2)?);
        if add > size - new.len() || copy > size - new.len() - add {
            return None;
        }
        let from = usize::try_from(at).ok()?;
        let source = old.get(from..from.checked_add(add)?)?;
        new.extend(diff.get(..add)?.iter().zip(source).map(|(d, o)| d.wrapping_add(*o)));
        diff = &diff[add..];
        new.extend_from_slice(extra.get(..copy)?);
        extra = &extra[copy..];
        at = at.checked_add(add as i64)?.checked_add(seek)?;
    }
    (new.len() == size).then_some(new)
}

/// Makes the patch that turns `base` (path and contents, in this order) into `new`.
#[cfg(any(test, feature = "tool"))]
pub fn make(base: &[(String, Vec<u8>)], new: &[u8]) -> std::io::Result<Vec<u8>> {
    use std::io::Write;
    let old: Vec<u8> = base.iter().flat_map(|(_, data)| data.iter().copied()).collect();
    let mut mixed = Vec::new();
    bsdiff::diff(&old, new, &mut mixed)?;
    // bsdiff writes each step's three numbers, its diff bytes and its new bytes in turn. Sorted by
    // kind they pack better. A negative seek is sign and magnitude there.
    let (mut control, mut diff, mut extra) = (Vec::new(), Vec::new(), Vec::new());
    let mut rest = &mixed[..];
    while !rest.is_empty() {
        let field = |i: usize| -> i64 {
            let raw = u64::from_le_bytes(rest[i * 8..i * 8 + 8].try_into().unwrap());
            let magnitude = (raw & !(1 << 63)) as i64;
            if raw >> 63 == 1 { -magnitude } else { magnitude }
        };
        let (add, copy, seek) = (field(0), field(1), field(2));
        for n in [add, copy, seek] {
            control.extend(n.to_le_bytes());
        }
        let (add, copy) = (add as usize, copy as usize);
        diff.extend_from_slice(&rest[24..24 + add]);
        extra.extend_from_slice(&rest[24 + add..24 + add + copy]);
        rest = &rest[24 + add + copy..];
    }
    let header = serde_json::to_vec(&Header {
        base: base.iter().map(|(path, data)| Base { path: path.clone(), size: data.len() as u64, sha256: sha256(data) }).collect(),
        size: new.len() as u64,
        sha256: sha256(new),
    })?;
    let mut out = MAGIC.to_vec();
    out.extend((header.len() as u32).to_le_bytes());
    out.extend(header);
    let mut xz = lzma_rust2::XzWriter::new(&mut out, lzma_rust2::XzOptions::with_preset(6))?;
    xz.write_all(&(control.len() as u64).to_le_bytes())?;
    xz.write_all(&(diff.len() as u64).to_le_bytes())?;
    for part in [&control, &diff, &extra] {
        xz.write_all(part)?;
    }
    xz.finish()?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> (std::path::PathBuf, Vec<(String, Vec<u8>)>, Vec<u8>) {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!("secpar-patch-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        let bytes = |seed: u32, n: u32| -> Vec<u8> { (0..n).map(|i| (i.wrapping_mul(seed) >> 7) as u8).collect() };
        let base = vec![("app.exe".to_string(), bytes(2_654_435_761, 60_000)), ("sub/lib.so".to_string(), bytes(40_503, 9_000)), ("empty".into(), vec![])];
        for (name, data) in &base {
            let path = dir.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, data).unwrap();
        }
        // The files trade places, one byte changes, and something new is added.
        let mut new = base[1].1.clone();
        new.extend(b"something new");
        new.extend(&base[0].1);
        new[20_000] ^= 0x55;
        (dir, base, new)
    }

    #[test]
    fn rebuilds_the_new_file_from_the_installed_ones() {
        let (dir, base, new) = sample();
        let patch = make(&base, &new).unwrap();
        assert!(patch.len() < new.len() / 10, "{} bytes", patch.len());
        assert_eq!(apply(&patch, |p| Some(dir.join(p))).unwrap(), new);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn refuses_changed_or_missing_files_and_damaged_patches() {
        let (dir, base, new) = sample();
        let patch = make(&base, &new).unwrap();
        let at = |p: &str| Some(dir.join(p));
        for i in (0..patch.len()).step_by(7) {
            let mut bad = patch.clone();
            bad[i] ^= 0x10;
            // Whatever is damaged, the result is the published file or nothing.
            if let Ok(made) = apply(&bad, at) { assert_eq!(made, new); }
        }
        for cut in [0, 5, 11, 40, patch.len() / 2, patch.len() - 1] {
            assert!(apply(&patch[..cut], at).is_err());
        }
        assert!(apply(&patch, |_| None).is_err());
        let mut touched = base[0].1.clone();
        touched[5] ^= 1;
        std::fs::write(dir.join("app.exe"), touched).unwrap();
        assert!(apply(&patch, at).unwrap_err().contains("app.exe"));
        std::fs::remove_file(dir.join("app.exe")).unwrap();
        assert!(apply(&patch, at).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}

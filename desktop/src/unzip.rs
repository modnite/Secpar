//! Reads the portable Windows zip, so a portable copy can update itself without starting
//! PowerShell's Expand-Archive (hidden script hosts read as malware to antivirus heuristics).
//! Only what Secpar's own archive uses: stored or deflated entries, read through the central
//! directory, so sizes in data descriptors never matter.
use std::path::{Component, Path, PathBuf};

pub struct Entry {
    /// The entry's path with `/` separators, as written in the archive (`\` turned into `/`).
    pub name: String,
    pub data: Vec<u8>,
}

fn u16_at(b: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?) as usize)
}
fn u32_at(b: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?) as usize)
}

/// Every file in `zip` (folders left out). None when the archive is damaged or uses something
/// this reader does not (zip64, encryption, other compression).
pub fn files(zip: &[u8]) -> Option<Vec<Entry>> {
    // The end-of-central-directory record: within the last 64 KiB + 22 bytes.
    let floor = zip.len().saturating_sub(0xFFFF + 22);
    let end = (floor..=zip.len().checked_sub(22)?).rev().find(|&i| zip[i..].starts_with(b"PK\x05\x06"))?;
    let count = u16_at(zip, end + 10)?;
    let mut at = u32_at(zip, end + 16)?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        if !zip.get(at..)?.starts_with(b"PK\x01\x02") {
            return None;
        }
        let flags = u16_at(zip, at + 8)?;
        let method = u16_at(zip, at + 10)?;
        let packed = u32_at(zip, at + 20)?;
        let size = u32_at(zip, at + 24)?;
        let (name_len, extra_len, comment_len) = (u16_at(zip, at + 28)?, u16_at(zip, at + 30)?, u16_at(zip, at + 32)?);
        let local = u32_at(zip, at + 42)?;
        let name = String::from_utf8_lossy(zip.get(at + 46..at + 46 + name_len)?).replace('\\', "/");
        at += 46 + name_len + extra_len + comment_len;
        if flags & 1 != 0 || packed == u32::MAX as usize || size == u32::MAX as usize {
            return None;
        }
        if name.ends_with('/') {
            continue;
        }
        if !zip.get(local..)?.starts_with(b"PK\x03\x04") {
            return None;
        }
        let start = local + 30 + u16_at(zip, local + 26)? + u16_at(zip, local + 28)?;
        let raw = zip.get(start..start.checked_add(packed)?)?;
        let data = match method {
            0 => raw.to_vec(),
            8 => miniz_oxide::inflate::decompress_to_vec_with_limit(raw, size).ok()?,
            _ => return None,
        };
        if data.len() != size {
            return None;
        }
        out.push(Entry { name, data });
    }
    Some(out)
}

/// Where `name` goes inside `root`, with the archive's top folder (`Secpar/`) dropped. None for a
/// path that would leave `root` or is the top folder itself.
pub fn target(root: &Path, name: &str) -> Option<PathBuf> {
    let (_, inner) = name.split_once('/')?;
    let relative = Path::new(inner);
    if inner.is_empty() || inner.contains(':') || !relative.components().all(|c| matches!(c, Component::Normal(_))) {
        return None;
    }
    Some(root.join(relative))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stored entry and a deflated one, the way Compress-Archive and .NET write them.
    fn sample() -> Vec<u8> {
        let mut zip = Vec::new();
        let mut central = Vec::new();
        let entries: [(&str, u16, Vec<u8>, &[u8]); 3] = [
            ("Secpar\\", 0, vec![], b""),
            ("Secpar\\a.txt", 0, b"hello".to_vec(), b"hello"),
            ("Secpar/sub/b.bin", 8, miniz_oxide::deflate::compress_to_vec(&[7u8; 5000], 6), &[7u8; 5000]),
        ];
        for (name, method, packed, plain) in &entries {
            let local = zip.len() as u32;
            let mut head = Vec::new();
            head.extend(method.to_le_bytes());
            head.extend([0u8; 8]); // time, date, crc (unchecked)
            head.extend((packed.len() as u32).to_le_bytes());
            head.extend((plain.len() as u32).to_le_bytes());
            head.extend((name.len() as u16).to_le_bytes());
            head.extend(0u16.to_le_bytes());
            zip.extend(b"PK\x03\x04\x14\x00\x00\x00");
            zip.extend(&head);
            zip.extend(name.as_bytes());
            zip.extend(packed);
            central.extend(b"PK\x01\x02\x14\x00\x14\x00\x00\x00");
            central.extend(&head);
            central.extend([0u8; 10]); // comment length, disk, internal and external attributes
            central.extend(local.to_le_bytes());
            central.extend(name.as_bytes());
        }
        let offset = zip.len() as u32;
        zip.extend(&central);
        zip.extend(b"PK\x05\x06\x00\x00\x00\x00\x03\x00\x03\x00");
        zip.extend((central.len() as u32).to_le_bytes());
        zip.extend(offset.to_le_bytes());
        zip.extend(0u16.to_le_bytes());
        zip
    }

    #[test]
    fn reads_stored_and_deflated_files_and_skips_folders() {
        let files = files(&sample()).expect("archive reads");
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].name, "Secpar/a.txt");
        assert_eq!(files[0].data, b"hello");
        assert_eq!(files[1].name, "Secpar/sub/b.bin");
        assert_eq!(files[1].data, vec![7u8; 5000]);
    }

    #[test]
    fn damaged_archives_are_refused() {
        let zip = sample();
        assert!(files(&zip[..zip.len() - 30]).is_none());
        assert!(files(b"not a zip").is_none());
    }

    #[test]
    fn targets_stay_inside_the_folder() {
        let root = Path::new("/portable");
        assert_eq!(target(root, "Secpar/sub/b.bin"), Some(root.join("sub/b.bin")));
        assert_eq!(target(root, "Secpar/../evil.exe"), None);
        assert_eq!(target(root, "Secpar/"), None);
        assert_eq!(target(root, "loose.txt"), None);
    }
}

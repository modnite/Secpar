//! The app's files ride at the end of secpar-setup.exe, after the program itself (Windows never
//! loads past the program, so this is plain data):
//!
//! ```text
//! [ program ][ list: "path\tbytes\n" per file ][ xz: the files, one after another ][ trailer ]
//! trailer = list length (u64 LE), xz length (u64 LE), MAGIC
//! ```
//!
//! The uninstaller is the same program with only the list (xz length 0), so it knows exactly
//! which files to remove.
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

pub const MAGIC: &[u8; 8] = b"SECPAR\x01\x00";
const TRAILER: u64 = 24;

pub struct Entry {
    /// Relative path inside the install folder, with `\` or `/` separators.
    pub path: String,
    pub size: u64,
}

pub struct Payload {
    /// Where the program ends and the list starts.
    pub program_len: u64,
    pub entries: Vec<Entry>,
    /// Start and length of the xz data in the file; length 0 in the uninstaller.
    pub data: (u64, u64),
}

impl Payload {
    pub fn total(&self) -> u64 { self.entries.iter().map(|e| e.size).sum() }
    pub fn has_files(&self) -> bool { self.data.1 > 0 }
}

/// Reads the list from the end of `exe`; None for a bare program with nothing appended.
pub fn read(exe: &Path) -> std::io::Result<Option<Payload>> {
    let mut file = std::fs::File::open(exe)?;
    let len = file.seek(SeekFrom::End(0))?;
    if len < TRAILER {
        return Ok(None);
    }
    file.seek(SeekFrom::End(-(TRAILER as i64)))?;
    let mut trailer = [0u8; TRAILER as usize];
    file.read_exact(&mut trailer)?;
    if &trailer[16..] != MAGIC {
        return Ok(None);
    }
    let list_len = u64::from_le_bytes(trailer[..8].try_into().unwrap());
    let data_len = u64::from_le_bytes(trailer[8..16].try_into().unwrap());
    let program_len = len
        .checked_sub(TRAILER + list_len + data_len)
        .ok_or_else(|| invalid("The installer's file list is damaged."))?;
    file.seek(SeekFrom::Start(program_len))?;
    let mut list = vec![0u8; list_len as usize];
    file.read_exact(&mut list)?;
    let list = String::from_utf8(list).map_err(|_| invalid("The installer's file list is damaged."))?;
    let mut entries = Vec::new();
    for line in list.lines().filter(|l| !l.is_empty()) {
        let (path, size) = line.split_once('\t').ok_or_else(|| invalid("The installer's file list is damaged."))?;
        let size = size.parse().map_err(|_| invalid("The installer's file list is damaged."))?;
        safe_relative(path)?;
        entries.push(Entry { path: path.to_string(), size });
    }
    Ok(Some(Payload { program_len, entries, data: (program_len + list_len, data_len) }))
}

/// Rejects absolute paths and `..`, so a damaged list can't write outside the install folder.
pub fn safe_relative(path: &str) -> std::io::Result<PathBuf> {
    let relative = PathBuf::from(path.replace('/', "\\"));
    let normal = Path::new(&path.replace('\\', "/")).components().all(|c| matches!(c, Component::Normal(_)));
    if path.is_empty() || !normal || path.contains(':') {
        return Err(invalid("The installer's file list is damaged."));
    }
    Ok(relative)
}

fn invalid(message: &str) -> std::io::Error { std::io::Error::new(std::io::ErrorKind::InvalidData, message) }

fn list_bytes(entries: &[Entry]) -> Vec<u8> {
    entries.iter().map(|e| format!("{}\t{}\n", e.path, e.size)).collect::<String>().into_bytes()
}

fn trailer(list: u64, data: u64) -> Vec<u8> {
    let mut out = list.to_le_bytes().to_vec();
    out.extend(data.to_le_bytes());
    out.extend(MAGIC);
    out
}

/// Writes `program` (no payload) followed by the list alone: the uninstaller.
pub fn write_list_only(out: &mut impl Write, program: &[u8], entries: &[Entry]) -> std::io::Result<()> {
    let list = list_bytes(entries);
    out.write_all(program)?;
    out.write_all(&list)?;
    out.write_all(&trailer(list.len() as u64, 0))
}

/// Writes `program`, the list and the compressed files in `files` (read in order).
#[allow(dead_code)]
pub fn write_full(out: &mut (impl Write + Seek), program: &[u8], entries: &[Entry], files: &[PathBuf]) -> std::io::Result<()> {
    use lzma_rust2::{FilterType, XzOptions, XzWriter};
    let list = list_bytes(entries);
    out.write_all(program)?;
    out.write_all(&list)?;
    let start = out.stream_position()?;
    let mut options = XzOptions::with_preset(9);
    // Machine code compresses better once its jump and call targets are made relative.
    options.prepend_pre_filter(FilterType::BcjX86, 0);
    let mut xz = XzWriter::new(&mut *out, options)?;
    for path in files {
        let mut file = std::fs::File::open(path)?;
        std::io::copy(&mut file, &mut xz)?;
    }
    xz.finish()?;
    let end = out.stream_position()?;
    out.write_all(&trailer(list.len() as u64, end - start))
}

/// Streams the files out of `exe` into `folder`, calling `progress` with bytes written so far.
/// `place` writes one file (it may replace a running program its own way).
pub fn extract(
    exe: &Path,
    payload: &Payload,
    folder: &Path,
    mut place: impl FnMut(&Path, &[u8]) -> std::io::Result<()>,
    mut progress: impl FnMut(u64),
) -> std::io::Result<()> {
    let mut file = std::fs::File::open(exe)?;
    file.seek(SeekFrom::Start(payload.data.0))?;
    let data = std::io::BufReader::with_capacity(1 << 20, file.take(payload.data.1));
    let mut xz = lzma_rust2::XzReader::new(data, false);
    let mut done = 0;
    for entry in &payload.entries {
        let mut bytes = vec![0u8; entry.size as usize];
        xz.read_exact(&mut bytes).map_err(|_| invalid("The installer is damaged. Download it again."))?;
        let target = folder.join(safe_relative(&entry.path)?);
        place(&target, &bytes)?;
        done += entry.size;
        progress(done);
    }
    // Reading past the last file checks the xz end marker and its CRC64.
    let mut rest = Vec::new();
    xz.read_to_end(&mut rest).map_err(|_| invalid("The installer is damaged. Download it again."))?;
    if !rest.is_empty() {
        return Err(invalid("The installer is damaged. Download it again."));
    }
    Ok(())
}

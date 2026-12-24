//! Release tool: `secpar-patch <folder with the new release's files> <vX.Y.Z> [older tags…]`.
//!
//! For each Secpar file in the folder it makes a patch from the same file of the last three
//! releases, tries it the way the updater will, and writes it beside the new file. Upload the
//! patches with the release. A patch that saves little is left out: the updater then downloads the
//! whole file. `secpar-patch <old file> <new file> <patch>` makes one patch from local files, to
//! try an update before a release. Run it once every platform's file is in the folder.
#[path = "../../../setup/src/payload.rs"]
#[allow(dead_code)]
mod payload;

use secpar_update::{fetch, patch, release};
use std::{collections::BTreeMap, io::Read, path::{Path, PathBuf}};

type Files = Vec<(String, Vec<u8>)>;
type Outcome<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// The first version whose updater understands patches.
const FIRST: [u32; 4] = [4, 4, 1, 0];
const NAMES: [&str; 7] = ["Secpar-Windows-x64-setup.exe", "Secpar-Windows-x64-portable.zip", "Secpar-Linux-x64.AppImage", "Secpar-Linux-x64.pkg.tar.zst",
    "Secpar-Linux-x64-portable.tar.gz", "Secpar-macOS-Intel.tar.gz", "Secpar-macOS-AppleSilicon.tar.gz"];

/// The files an installed copy of this release has (what the patch is made from), and the update
/// file the patch rebuilds: the published one with its compression taken off, so that unchanged
/// parts look unchanged.
fn sides(path: &Path) -> Outcome<(Files, Vec<u8>)> {
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    let bytes = std::fs::read(path)?;
    Ok(if name.ends_with("setup.exe") {
        setup(path, &bytes)?
    } else if name.ends_with(".zip") {
        zip(&bytes)?
    } else if name.ends_with(".AppImage") {
        // Installed as the one file it is.
        (vec![(name, bytes.clone())], bytes)
    } else if name.ends_with(".zst") {
        let tar = zstd::stream::decode_all(&bytes[..])?;
        // pacman keeps its own notes (.PKGINFO, .MTREE) elsewhere.
        (untar(&tar)?.into_iter().filter(|(p, _)| !p.starts_with('.')).collect(), tar)
    } else {
        let mut tar = Vec::new();
        flate2::read::GzDecoder::new(&bytes[..]).read_to_end(&mut tar)?;
        // The archive's own top folder is not part of the copy.
        (untar(&tar)?.into_iter().filter_map(|(p, d)| Some((p.split_once('/')?.1.to_string(), d)))
            // On a Mac only the app itself is installed, not the archive's README.
            .filter(|(p, _)| !name.contains("macOS") || p.starts_with("Secpar.app/")).collect(), tar)
    })
}

fn untar(bytes: &[u8]) -> Outcome<Files> {
    let mut files = Vec::new();
    for entry in tar::Archive::new(bytes).entries()? {
        let mut entry = entry?;
        if entry.header().entry_type().is_file() {
            let path = entry.path()?.to_string_lossy().trim_start_matches("./").to_string();
            let mut data = Vec::new();
            entry.read_to_end(&mut data)?;
            files.push((path, data));
        }
    }
    Ok(files)
}

fn setup(path: &Path, bytes: &[u8]) -> Outcome<(Files, Vec<u8>)> {
    let packed = payload::read(path)?.ok_or("the installer has no files in it")?;
    let mut all = Vec::new();
    payload::extract(path, &packed, Path::new(""), |_, data| { all.push(data.to_vec()); Ok(()) }, |_| {})?;
    let (program, list) = (&bytes[..packed.program_len as usize], &bytes[packed.program_len as usize..packed.data.0 as usize]);
    // The same installer, its files stored instead of compressed. Setup reads both alike.
    let stored = stored_xz(&all.concat());
    let mut whole = [program, list, &stored].concat();
    whole.extend((list.len() as u64).to_le_bytes());
    whole.extend((stored.len() as u64).to_le_bytes());
    whole.extend(payload::MAGIC);
    let mut uninstaller = Vec::new();
    payload::write_list_only(&mut uninstaller, program, &packed.entries)?;
    let mut files: Files = packed.entries.iter().map(|e| e.path.replace('\\', "/")).zip(all).collect();
    files.push(("uninstall.exe".into(), uninstaller));
    Ok((files, whole))
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(data);
    crc.sum()
}

/// `data` as an .xz stream that isn't compressed (LZMA2's own stored chunks, CRC32 check).
fn stored_xz(data: &[u8]) -> Vec<u8> {
    let number = |mut n: u64, out: &mut Vec<u8>| { while n >= 0x80 { out.push(n as u8 | 0x80); n >>= 7; } out.push(n as u8); };
    let flags = [0u8, 1];
    let mut out = b"\xfd7zXZ\0".to_vec();
    out.extend(flags);
    out.extend(crc32(&flags).to_le_bytes());
    // Block header: 12 bytes, one filter (LZMA2, 64 KiB dictionary).
    let head = [2u8, 0, 0x21, 1, 8, 0, 0, 0];
    let block = out.len();
    out.extend(head);
    out.extend(crc32(&head).to_le_bytes());
    for (i, chunk) in data.chunks(65_536).enumerate() {
        out.push(if i == 0 { 1 } else { 2 });
        out.extend(((chunk.len() - 1) as u16).to_be_bytes());
        out.extend(chunk);
    }
    out.push(0);
    let unpadded = (out.len() - block + 4) as u64;
    while (out.len() - block) % 4 != 0 { out.push(0); }
    out.extend(crc32(data).to_le_bytes());
    let mut index = vec![0u8, 1];
    number(unpadded, &mut index);
    number(data.len() as u64, &mut index);
    while index.len() % 4 != 0 { index.push(0); }
    let sum = crc32(&index);
    index.extend(sum.to_le_bytes());
    let mut foot = ((index.len() / 4 - 1) as u32).to_le_bytes().to_vec();
    foot.extend(flags);
    out.extend(index);
    out.extend(crc32(&foot).to_le_bytes());
    out.extend(foot);
    out.extend(b"YZ");
    out
}

/// Files of the portable zip, and the same zip with nothing compressed.
fn zip(bytes: &[u8]) -> Outcome<(Files, Vec<u8>)> {
    let two = |at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]) as usize;
    let four = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
    let end = (0..bytes.len() - 21).rev().find(|&i| bytes[i..].starts_with(b"PK\x05\x06")).ok_or("not a zip")?;
    let (count, mut at) = (two(end + 10), four(end + 16));
    let (mut files, mut out, mut directory, mut written) = (Files::new(), Vec::new(), Vec::new(), 0u16);
    for _ in 0..count {
        let (method, packed, size, name_len, local) = (two(at + 10), four(at + 20), four(at + 24), two(at + 28), four(at + 42));
        let name = String::from_utf8(bytes[at + 46..at + 46 + name_len].to_vec())?;
        at += 46 + name_len + two(at + 30) + two(at + 32);
        if name.ends_with('/') { continue; }
        let start = local + 30 + two(local + 26) + two(local + 28);
        let raw = &bytes[start..start + packed];
        let mut data = Vec::new();
        match method { 0 => data = raw.to_vec(), 8 => { flate2::read::DeflateDecoder::new(raw).read_to_end(&mut data)?; } _ => return Err("unknown zip method".into()) }
        if data.len() != size { return Err("damaged zip".into()); }
        // The fields both headers share: version, flags, method, time, CRC, sizes, name length.
        let mut common = vec![20u8, 0, 0, 8, 0, 0, 0, 0, 0x21, 0];
        common.extend(crc32(&data).to_le_bytes());
        for _ in 0..2 { common.extend((size as u32).to_le_bytes()); }
        common.extend((name_len as u16).to_le_bytes());
        directory.extend(b"PK\x01\x02\x14\0");
        directory.extend(&common);
        directory.extend([0u8; 12]);
        directory.extend((out.len() as u32).to_le_bytes());
        directory.extend(name.as_bytes());
        out.extend(b"PK\x03\x04");
        out.extend(&common);
        out.extend([0u8; 2]);
        out.extend(name.as_bytes());
        out.extend(&data);
        written += 1;
        files.push((name.split_once('/').ok_or("no top folder in the zip")?.1.to_string(), data));
    }
    let start = out.len() as u32;
    out.extend(&directory);
    out.extend(b"PK\x05\x06\0\0\0\0");
    for _ in 0..2 { out.extend(written.to_le_bytes()); }
    out.extend((directory.len() as u32).to_le_bytes());
    out.extend(start.to_le_bytes());
    out.extend([0u8; 2]);
    Ok((files, out))
}

fn version(tag: &str) -> Option<[u32; 4]> {
    let (base, revision) = tag.strip_prefix('v')?.split_once("-r").unwrap_or((tag.strip_prefix('v')?, "0"));
    let mut parts = base.split('.').map(|p| p.parse().ok());
    let version = [parts.next()??, parts.next()??, parts.next()??, revision.parse().ok()?];
    parts.next().is_none().then_some(version)
}

/// Makes the patch, then puts it through what the updater does, on real files.
fn make(old: &Path, new: &Path, out: &Path) -> Outcome<(u64, u64)> {
    let (base, _) = sides(old)?;
    let (files, whole) = sides(new)?;
    let made = patch::make(&base, &whole)?;
    let trial = out.with_extension("trial");
    let _ = std::fs::remove_dir_all(&trial);
    for (name, data) in &base {
        let path = trial.join(name);
        std::fs::create_dir_all(path.parent().unwrap())?;
        std::fs::write(path, data)?;
    }
    let result = patch::apply(&made, |p| Some(trial.join(p)))?;
    if result != whole { return Err("the patch gives a different file".into()); }
    // The rebuilt update has to hold the same files as the published one.
    let rebuilt = trial.join(new.file_name().unwrap());
    let name = new.file_name().unwrap().to_string_lossy().into_owned();
    if name.ends_with(".exe") || name.ends_with(".zip") {
        std::fs::write(&rebuilt, &result)?;
        if sides(&rebuilt)?.0 != files { return Err("the rebuilt update holds different files".into()); }
    }
    std::fs::remove_dir_all(&trial)?;
    let sizes = (made.len() as u64, std::fs::metadata(new)?.len());
    // Less than a third saved isn't worth a second download path.
    if sizes.0 * 3 < sizes.1 * 2 { std::fs::write(out, made)?; } else { let _ = std::fs::remove_file(out); }
    Ok(sizes)
}

fn main() -> Outcome<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [old, new, out] = args.as_slice() {
        if Path::new(old).is_file() {
            println!("{:?} bytes: patch, whole file", make(Path::new(old), Path::new(new), Path::new(out))?);
            return Ok(());
        }
    }
    let [folder, tag, older @ ..] = args.as_slice() else {
        eprintln!("usage: secpar-patch <folder with the new release's files> <vX.Y.Z> [older tags…]");
        std::process::exit(2);
    };
    let new_version = version(tag).ok_or("the tag is not vX.Y.Z or vX.Y.Z-rN")?;
    let _ = rustls::crypto::CryptoProvider::install_default(rustls::crypto::ring::default_provider());
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let feed = runtime.block_on(fetch::json(release::FEED, 4_000_000, 4))?;
    let mut releases: BTreeMap<[u32; 4], &serde_json::Value> = BTreeMap::new();
    for r in feed.as_array().ok_or("no release list")? {
        let name = r["tag_name"].as_str().unwrap_or_default();
        let Some(v) = version(name) else { continue };
        let wanted = if older.is_empty() { v >= FIRST && v < new_version } else { older.iter().any(|o| o == name) };
        if wanted && r["draft"] != true && r["prerelease"] != true { releases.insert(v, r); }
    }
    if releases.is_empty() { println!("No earlier release can use patches yet."); }
    let folder = PathBuf::from(folder);
    let cache = std::env::temp_dir().join("secpar-patch-cache");
    let mut jobs = Vec::new();
    for release in releases.values().rev().take(if older.is_empty() { 3 } else { usize::MAX }) {
        let old_tag = release["tag_name"].as_str().unwrap();
        for name in NAMES {
            let new = folder.join(name);
            let (true, Some(asset)) = (new.is_file(), release::asset(release, name, 400_000_000)) else { continue };
            let old = cache.join(old_tag).join(name);
            std::fs::create_dir_all(old.parent().unwrap())?;
            runtime.block_on(fetch::download(&asset, &old, |_| {}))?;
            jobs.push((old, new, folder.join(release::patch_name(name, old_tag))));
        }
    }
    let mut failed = false;
    // A few at a time: each holds both versions and a suffix array, about 500 MB at most.
    for group in jobs.chunks(4) {
        let results: Vec<_> = std::thread::scope(|s| {
            let running: Vec<_> = group.iter().map(|(old, new, out)| s.spawn(move || make(old, new, out))).collect();
            running.into_iter().map(|r| r.join().unwrap_or_else(|_| Err("crashed".into()))).collect()
        });
        for ((_, _, out), result) in group.iter().zip(results) {
            let name = out.file_name().unwrap().to_string_lossy();
            match result {
                Ok((patch, whole)) => println!("{name}: {:.2} of {:.2} MB{}", patch as f64 / 1e6, whole as f64 / 1e6, if out.is_file() { "" } else { ", left out" }),
                Err(e) => { failed = true; let _ = std::fs::remove_file(out); println!("{name}: FAILED, {e}"); }
            }
        }
    }
    if failed { return Err("some patches failed; don't upload any from this run".into()); }
    Ok(())
}

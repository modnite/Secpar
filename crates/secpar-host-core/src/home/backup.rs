use super::keys::Saved;
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

/// More than any home server has, and little enough to hold.
const MOST: u64 = 512 << 20;

#[derive(Serialize, Deserialize)]
struct Packed {
    secpar: String,
    server: Saved,
    files: BTreeMap<String, String>,
}
const KIND: &str = "account server 1";

pub fn pack(dir: &Path, saved: &Saved) -> Result<Vec<u8>, String> {
    let no = || "Could not read the accounts.".to_string();
    let data = dir.join("data");
    let mut files = BTreeMap::new();
    let mut folders = vec![data.clone()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).map_err(|_| no())?.flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else {
                let name = path.strip_prefix(&data).map_err(|_| no())?.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/");
                files.insert(name, B64.encode(std::fs::read(&path).map_err(|_| no())?));
            }
        }
    }
    let packed = serde_json::to_vec(&Packed { secpar: KIND.into(), server: saved.clone(), files }).map_err(|_| no())?;
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&packed).and_then(|_| gz.finish()).map_err(|_| no())
}

pub fn unpack(bytes: &[u8]) -> Result<(Saved, Vec<(PathBuf, Vec<u8>)>), String> {
    let no = || "That isn't a backup of an account server.".to_string();
    let mut plain = Vec::new();
    flate2::read::GzDecoder::new(bytes).take(MOST).read_to_end(&mut plain).map_err(|_| no())?;
    let packed: Packed = serde_json::from_slice(&plain).map_err(|_| no())?;
    if packed.secpar != KIND || !packed.server.whole() || packed.files.is_empty() {
        return Err(no());
    }
    let mut files = Vec::new();
    for (name, body) in packed.files {
        let path = PathBuf::from(&name);
        // Nothing outside the data folder.
        if name.contains(['\\', ':']) || !path.components().all(|c| matches!(c, Component::Normal(_))) {
            return Err(no());
        }
        files.push((path, B64.decode(body).map_err(|_| no())?));
    }
    Ok((packed.server, files))
}

/// The new data is complete before it takes the place of the old, which stays as `data.before`.
pub fn put(dir: &Path, saved: &Saved, files: Vec<(PathBuf, Vec<u8>)>) -> Result<(), String> {
    let (data, new, before) = (dir.join("data"), dir.join("data.new"), dir.join("data.before"));
    let write = || -> std::io::Result<()> {
        let _ = std::fs::remove_dir_all(&new);
        std::fs::create_dir_all(&new)?;
        for (name, body) in &files {
            let path = new.join(name);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(path, body)?;
        }
        if data.exists() {
            let _ = std::fs::remove_dir_all(&before);
            std::fs::rename(&data, &before)?;
        }
        if let Err(e) = std::fs::rename(&new, &data) {
            let _ = std::fs::rename(&before, &data);
            return Err(e);
        }
        Ok(())
    };
    write().map_err(|_| "Could not put the backup in place.".to_string())?;
    if !saved.store(dir) {
        return Err("Could not save it on this computer.".into());
    }
    Ok(())
}

//! Downloads that survive a bad connection. The file grows as `<name>.part` beside its final name,
//! a new try asks the server for the rest, and only a file with the right SHA-256 gets the name.
use crate::release::Asset;
use reqwest::{header, StatusCode};
use sha2::{Digest, Sha256};
use std::{io::Write, path::{Path, PathBuf}, time::Duration};

/// How long nothing may arrive before a try is given up. There is no limit on the whole download.
const QUIET: Duration = Duration::from_secs(30);
/// Tries in a row that brought nothing new.
const TRIES: u32 = 4;

#[derive(Clone, Copy)]
struct Pace { quiet: Duration, pause: Duration }
const PACE: Pace = Pace { quiet: QUIET, pause: Duration::from_secs(2) };

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .connect_timeout(QUIET)
        .user_agent("Secpar-updater")
        .build()
        .map_err(|_| "Could not start updater".into())
}

fn worth_retrying(status: StatusCode) -> bool {
    status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS
}

/// A small answer, whole. GitHub answers a share of anonymous requests with 429 or 5xx in bad
/// spells; `tries` with a growing pause ride those out.
pub async fn json(url: &str, largest: usize, tries: u32) -> Result<serde_json::Value, String> {
    json_at(url, largest, tries, PACE).await
}

async fn json_at(url: &str, largest: usize, tries: u32, pace: Pace) -> Result<serde_json::Value, String> {
    let client = client()?;
    let mut attempt = 1;
    loop {
        let answer = async {
            let mut response = client.get(url).timeout(Duration::from_secs(20)).header(header::ACCEPT, "application/vnd.github+json, application/json").send().await.map_err(|_| (true, "no answer".to_string()))?;
            let status = response.status();
            if !status.is_success() {
                return Err((worth_retrying(status), status.as_u16().to_string()));
            }
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| (true, "cut off".to_string()))? {
                if bytes.len() + chunk.len() > largest {
                    return Err((false, "too large".into()));
                }
                bytes.extend_from_slice(&chunk);
            }
            serde_json::from_slice(&bytes).map_err(|_| (false, "not readable".into()))
        }.await;
        match answer {
            Ok(value) => return Ok(value),
            Err((true, _)) if attempt < tries => tokio::time::sleep(pace.pause * attempt).await,
            Err((_, why)) => return Err(why),
        }
        attempt += 1;
    }
}

/// Where a download grows until it is complete and checked.
pub fn part(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".part");
    name.into()
}

/// Downloads `asset` to `path`, going on from what an earlier try left. `progress` gets the bytes
/// there are so far. A file already complete at `path` is used as it is.
pub async fn download(asset: &Asset, path: &Path, progress: impl FnMut(u64)) -> Result<(), String> {
    download_at(asset, path, progress, PACE).await
}

async fn download_at(asset: &Asset, path: &Path, mut progress: impl FnMut(u64), pace: Pace) -> Result<(), String> {
    if matches(path, asset) {
        progress(asset.size);
        return Ok(());
    }
    let part = part(path);
    let client = client()?;
    let mut idle = 0;
    let mut damaged = false;
    loop {
        let before = std::fs::metadata(&part).map_or(0, |m| m.len());
        if before > asset.size {
            let _ = std::fs::remove_file(&part);
            continue;
        }
        progress(before);
        let outcome = if before == asset.size { Ok(()) } else { continue_from(&client, asset, &part, before, &mut progress, pace).await };
        if outcome.is_ok() {
            if matches(&part, asset) {
                return std::fs::rename(&part, path).map_err(|e| save_error(&e));
            }
            // A damaged start would stay damaged however often the rest is asked for.
            let _ = std::fs::remove_file(&part);
            if std::mem::replace(&mut damaged, true) {
                return Err("Download failed its check".into());
            }
            continue;
        }
        let failure = outcome.unwrap_err();
        let grew = std::fs::metadata(&part).map_or(0, |m| m.len()) > before;
        idle = if grew { 1 } else { idle + 1 };
        match failure {
            Failure::Final(message) => return Err(message),
            Failure::Network if idle >= TRIES => return Err("Download interrupted".into()),
            Failure::Network => tokio::time::sleep(pace.pause * idle).await,
        }
    }
}

enum Failure { Network, Final(String) }

async fn continue_from(client: &reqwest::Client, asset: &Asset, part: &Path, from: u64, progress: &mut impl FnMut(u64), pace: Pace) -> Result<(), Failure> {
    let mut request = client.get(&asset.url);
    if from > 0 {
        request = request.header(header::RANGE, format!("bytes={from}-"));
    }
    let mut response = tokio::time::timeout(pace.quiet, request.send()).await.map_err(|_| Failure::Network)?.map_err(|_| Failure::Network)?;
    let status = response.status();
    if worth_retrying(status) {
        return Err(Failure::Network);
    }
    if !status.is_success() {
        return Err(Failure::Final("Download failed".into()));
    }
    // Only a 206 that starts where the file ends may be added to it. Anything else is the whole file.
    let continues = status == StatusCode::PARTIAL_CONTENT
        && response.headers().get(header::CONTENT_RANGE).and_then(|v| v.to_str().ok()).is_some_and(|v| v.starts_with(&format!("bytes {from}-")));
    if status == StatusCode::PARTIAL_CONTENT && !continues {
        return Err(Failure::Final("Download failed".into()));
    }
    let mut file = std::fs::OpenOptions::new().create(true).write(true).append(continues).truncate(!continues).open(part).map_err(|e| Failure::Final(save_error(&e)))?;
    let mut have = if continues { from } else { 0 };
    loop {
        let chunk = tokio::time::timeout(pace.quiet, response.chunk()).await.map_err(|_| Failure::Network)?.map_err(|_| Failure::Network)?;
        let Some(chunk) = chunk else { break };
        have += chunk.len() as u64;
        if have > asset.size {
            drop(file);
            let _ = std::fs::remove_file(part);
            return Err(Failure::Final("Unexpected download size".into()));
        }
        file.write_all(&chunk).map_err(|e| Failure::Final(save_error(&e)))?;
        progress(have);
    }
    file.sync_all().map_err(|e| Failure::Final(save_error(&e)))?;
    if have == asset.size { Ok(()) } else { Err(Failure::Network) }
}

pub(crate) fn save_error(error: &std::io::Error) -> String {
    if error.kind() == std::io::ErrorKind::StorageFull { "Not enough space".into() } else { "Could not save update".into() }
}

/// Whether `path` is exactly this file.
pub fn matches(path: &Path, asset: &Asset) -> bool {
    if std::fs::metadata(path).map_or(true, |m| m.len() != asset.size) {
        return false;
    }
    let Ok(mut file) = std::fs::File::open(path) else { return false };
    let mut hash = Sha256::new();
    std::io::copy(&mut file, &mut hash).is_ok() && hash.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>() == asset.sha256
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const FAST: Pace = Pace { quiet: Duration::from_millis(300), pause: Duration::ZERO };

    /// Serves `data` by script: each connection gets the next behaviour, then they repeat the last.
    #[derive(Clone, Copy)]
    enum Serve { Whole, /// Cut the connection after this many bytes of the answer.
        Cut(usize), /// Send this many bytes, then nothing.
        Stall(usize), /// Ignore the range and send the whole file.
        NoRange, Status(u16), Wrong }

    async fn serve(data: Vec<u8>, script: Vec<Serve>) -> (String, Arc<Mutex<Vec<Option<usize>>>>) {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/file", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        tokio::spawn(async move {
            let mut turn = 0;
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut request = vec![0u8; 4096];
                let n = socket.read(&mut request).await.unwrap_or(0);
                let text = String::from_utf8_lossy(&request[..n]).to_lowercase();
                let from = text.lines().find_map(|l| l.strip_prefix("range: bytes=")?.trim_end_matches('-').parse::<usize>().ok());
                log.lock().unwrap().push(from);
                let how = script[turn.min(script.len() - 1)];
                turn += 1;
                if let Serve::Status(code) = how {
                    let _ = socket.write_all(format!("HTTP/1.1 {code} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()).await;
                    continue;
                }
                let start = if matches!(how, Serve::NoRange) { 0 } else { from.unwrap_or(0) };
                let mut body = data[start..].to_vec();
                if matches!(how, Serve::Wrong) { body.iter_mut().for_each(|b| *b ^= 1); }
                let head = if start > 0 { format!("206 Partial Content\r\nContent-Range: bytes {start}-{}/{}", data.len() - 1, data.len()) } else { "200 OK".into() };
                let _ = socket.write_all(format!("HTTP/1.1 {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes()).await;
                match how {
                    Serve::Cut(n) => { let _ = socket.write_all(&body[..n.min(body.len())]).await; }
                    Serve::Stall(n) => {
                        let _ = socket.write_all(&body[..n.min(body.len())]).await;
                        tokio::spawn(async move { tokio::time::sleep(Duration::from_secs(5)).await; drop(socket); });
                    }
                    _ => { let _ = socket.write_all(&body).await; }
                }
            }
        });
        (url, asked)
    }

    fn data() -> Vec<u8> { (0..200_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 11) as u8).collect() }

    async fn run(script: Vec<Serve>, left: Option<Vec<u8>>) -> (Result<Vec<u8>, String>, Vec<Option<usize>>, Option<u64>, Vec<u64>) {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!("secpar-fetch-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("file");
        if let Some(left) = left { std::fs::write(part(&path), left).unwrap(); }
        let data = data();
        let (url, asked) = serve(data.clone(), script).await;
        let asset = Asset { url, sha256: crate::patch::sha256(&data), size: data.len() as u64 };
        let mut seen = Vec::new();
        let result = download_at(&asset, &path, |n| seen.push(n), FAST).await;
        let kept = std::fs::metadata(part(&path)).ok().map(|m| m.len());
        let result = result.map(|()| std::fs::read(&path).unwrap());
        std::fs::remove_dir_all(dir).unwrap();
        let asked = asked.lock().unwrap().clone();
        (result, asked, kept, seen)
    }

    #[tokio::test]
    async fn a_cut_or_stalled_download_goes_on_where_it_stopped() {
        for how in [Serve::Cut(50_000), Serve::Stall(50_000)] {
            let (result, asked, kept, seen) = run(vec![how, how, Serve::Whole], None).await;
            assert_eq!(result.unwrap(), data());
            assert_eq!(asked, [None, Some(50_000), Some(100_000)]);
            assert_eq!(kept, None);
            assert_eq!(seen.last(), Some(&200_000));
            assert!(seen.windows(2).all(|w| w[0] <= w[1]), "never backwards");
        }
    }

    #[tokio::test]
    async fn gives_up_after_four_empty_tries_and_keeps_what_it_has() {
        let (result, asked, kept, _) = run(vec![Serve::Cut(10_000), Serve::Status(503)], None).await;
        assert_eq!(result.unwrap_err(), "Download interrupted");
        assert_eq!(asked.len(), 4);
        assert_eq!(kept, Some(10_000), "the next press goes on from here");
        let (result, asked, ..) = run(vec![Serve::Whole], Some(data()[..10_000].to_vec())).await;
        assert_eq!(result.unwrap(), data());
        assert_eq!(asked, [Some(10_000)]);
    }

    #[tokio::test]
    async fn a_damaged_part_starts_over_once() {
        let (result, asked, ..) = run(vec![Serve::Whole], Some(vec![0; 9_000])).await;
        assert_eq!(result.unwrap(), data());
        assert_eq!(asked, [Some(9_000), None]);
        let (result, asked, kept, _) = run(vec![Serve::Wrong], None).await;
        assert_eq!(result.unwrap_err(), "Download failed its check");
        assert_eq!((asked.len(), kept), (2, None));
    }

    #[tokio::test]
    async fn a_server_that_ignores_the_range_sends_the_whole_file() {
        let (result, ..) = run(vec![Serve::NoRange], Some(data()[..10_000].to_vec())).await;
        assert_eq!(result.unwrap(), data());
    }

    #[tokio::test]
    async fn a_missing_file_fails_at_once_and_a_finished_part_needs_no_server() {
        let (result, asked, ..) = run(vec![Serve::Status(404)], None).await;
        assert_eq!((result.unwrap_err().as_str(), asked.len()), ("Download failed", 1));
        let (result, asked, ..) = run(vec![Serve::Status(404)], Some(data())).await;
        assert_eq!(result.unwrap(), data());
        assert!(asked.is_empty());
        let (result, ..) = run(vec![Serve::Whole], Some(vec![0; 300_000])).await;
        assert_eq!(result.unwrap(), data(), "a part that is too long is thrown away");
    }

    #[tokio::test]
    async fn small_answers_ride_out_server_errors_then_give_up() {
        for (script, ok, asks) in [(vec![Serve::Status(503), Serve::Status(429), Serve::Whole], true, 3), (vec![Serve::Status(503)], false, 4), (vec![Serve::Status(403)], false, 1)] {
            let (url, asked) = serve(b"{\"a\":1}".to_vec(), script).await;
            assert_eq!(json_at(&url, 100, 4, FAST).await.is_ok(), ok);
            assert_eq!(asked.lock().unwrap().len(), asks);
        }
        let (url, _) = serve(b"{\"a\":1}".to_vec(), vec![Serve::Whole]).await;
        assert!(json_at(&url, 3, 4, FAST).await.is_err());
    }
}

//! What this computer's encoders did in earlier streams: how long each format took per picture, and
//! which ones failed. Kept with the graphics driver's version and for a week, so a new driver or a
//! bad day doesn't decide for good.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

const KEPT: u64 = 7 * 24 * 3600;
/// A format that failed once gets another chance after a restart. One that fails again doesn't.
const FAILS: u32 = 2;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct File {
    /// The graphics chip and its driver.
    gpu: String,
    /// The quickest busy stretch per format, in µs a picture. The quickest, because a game running
    /// beside the stream slows encoding too.
    took: BTreeMap<String, Took>,
    failed: BTreeMap<String, Failed>,
}
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(default)]
struct Took {
    us: u32,
    at: u64,
}
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(default)]
struct Failed {
    times: u32,
    at: u64,
}

#[derive(Default)]
struct Known {
    path: Option<PathBuf>,
    file: File,
}
static KNOWN: Mutex<Option<Known>> = Mutex::new(None);

fn seconds() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}
fn fresh(at: u64, now: u64) -> bool {
    now.saturating_sub(at) < KEPT
}
fn with<T>(f: impl FnOnce(&mut Known) -> T) -> T {
    f(KNOWN.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Known::default))
}

impl Known {
    fn on(&mut self, gpu: &str) {
        if self.file.gpu != gpu {
            self.file = File { gpu: gpu.into(), ..File::default() };
        }
    }
    /// True when it is worth writing down.
    fn took(&mut self, format: &str, us: u32, now: u64) -> bool {
        let old = self.file.took.get(format).copied().filter(|t| fresh(t.at, now));
        if us == 0 || old.is_some_and(|t| us as u64 * 20 >= t.us as u64 * 19) {
            return false;
        }
        self.file.took.insert(format.into(), Took { us, at: now });
        true
    }
    fn time(&self, format: &str, now: u64) -> Duration {
        self.file.took.get(format).filter(|t| fresh(t.at, now)).map_or(Duration::ZERO, |t| Duration::from_micros(t.us as u64))
    }
    fn failed(&mut self, codec: &str, now: u64) {
        let f = self.file.failed.entry(codec.to_ascii_lowercase()).or_default();
        *f = Failed { times: if fresh(f.at, now) { f.times + 1 } else { 1 }, at: now };
    }
    fn broken(&self, codec: &str, now: u64) -> bool {
        self.file.failed.get(&codec.to_ascii_lowercase()).is_some_and(|f| f.times >= FAILS && fresh(f.at, now))
    }
    fn save(&self) {
        let Some(path) = &self.path else { return };
        let Ok(text) = serde_json::to_vec_pretty(&self.file) else { return };
        let temporary = path.with_extension("tmp");
        if std::fs::write(&temporary, text).is_ok() {
            let _ = std::fs::rename(&temporary, path);
        }
    }
}

/// Where it is kept, as the host starts.
pub fn load(path: PathBuf) {
    let file = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    with(|k| *k = Known { path: Some(path), file });
}

/// The chip (with its driver's version) that encodes from now on. What another one did is forgotten.
pub fn on(gpu: &str) {
    with(|k| k.on(gpu));
}

/// One format's name here: everything that changes how long a picture takes.
pub fn format(codec: &str, (w, h): (u32, u32), full_colour: bool, preset: &str) -> String {
    format!("{codec} {w}x{h}{} {preset}", if full_colour { " 444" } else { "" })
}

/// A busy stretch took `each` per picture, with one encoder running.
pub fn took(format: &str, each: Duration) {
    with(|k| {
        if k.took(format, each.as_micros().min(u32::MAX as u128) as u32, seconds()) {
            k.save();
        }
    });
}

/// The least a picture took in that format; zero when it isn't known.
pub fn time(format: &str) -> Duration {
    with(|k| k.time(format, seconds()))
}

/// Full colour is known to use more of the frame time than the hosts let it.
pub fn too_slow_for_colour(format: &str, fps: u32) -> bool {
    time(format) * 100 > Duration::from_secs(1) / fps.max(1) * 60
}

pub(crate) fn failed(codec: &str) {
    with(|k| {
        k.failed(codec, seconds());
        k.save();
    });
}

pub(crate) fn broken(codec: &str) -> bool {
    with(|k| k.broken(codec, seconds()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_quickest_stretch_counts_for_a_week() {
        let mut k = Known::default();
        k.on("chip 1.0");
        assert!(k.took("hevc", 30_000, 1000));
        assert!(!k.took("hevc", 45_000, 2000), "a game was running");
        assert!(!k.took("hevc", 29_500, 2000), "not worth a write");
        assert!(k.took("hevc", 20_000, 3000));
        assert_eq!(k.time("hevc", 4000), Duration::from_millis(20));
        assert_eq!(k.time("h264", 4000), Duration::ZERO);
        assert_eq!(k.time("hevc", 3000 + KEPT), Duration::ZERO);
        assert!(k.took("hevc", 45_000, 3000 + KEPT));
    }

    #[test]
    fn a_format_is_skipped_after_failing_twice() {
        let mut k = Known::default();
        k.failed("HEVC", 1000);
        assert!(!k.broken("hevc", 1000));
        k.failed("hevc", 2000);
        assert!(k.broken("hevc", 3000));
        assert!(!k.broken("hevc", 2000 + KEPT));
        k.failed("hevc", 2000 + KEPT);
        assert!(!k.broken("hevc", 2001 + KEPT), "counted from the start again");
    }

    #[test]
    fn a_new_driver_starts_from_nothing() {
        let mut k = Known::default();
        k.on("chip 1.0");
        k.took("hevc", 30_000, 1000);
        k.failed("hevc", 1000);
        k.failed("hevc", 1001);
        k.on("chip 1.0");
        assert!(k.broken("hevc", 1002));
        k.on("chip 1.1");
        assert!(!k.broken("hevc", 1002));
        assert_eq!(k.time("hevc", 1002), Duration::ZERO);
    }

    #[test]
    fn it_survives_a_restart_and_a_damaged_file() {
        let dir = std::env::temp_dir().join(format!("secpar-known-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("encoders.json");
        let mut k = Known { path: Some(path.clone()), ..Known::default() };
        k.on("chip");
        k.took("hevc", 9000, 10);
        k.save();
        let back: File = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!((back.gpu.as_str(), back.took["hevc"].us), ("chip", 9000));
        std::fs::write(&path, b"{\"gpu\":").unwrap();
        load(path);
        assert_eq!(time("hevc"), Duration::ZERO);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

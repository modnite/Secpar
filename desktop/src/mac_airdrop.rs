//! Keeps AirDrop's radio (awdl0) off while a stream runs over Wi-Fi. A Mac leaves its Wi-Fi channel
//! about once a second to look for AirDrop and AirPlay devices, which stops the stream for 50 to 100 ms.
//!
//! Only an administrator may switch it off, so macOS asks for the password the first time each time
//! Secpar runs. A small script then does that one job. It turns the radio back on when the stream ends,
//! when Secpar ends or crashes, and when the script itself is stopped.
use std::path::{Path, PathBuf};

/// $1: Secpar's process. $2: the radio stays off while this file exists.
const SCRIPT: &str = r#"off=0
back() { [ $off = 1 ] && /sbin/ifconfig awdl0 up; off=0; }
trap 'back; exit 0' TERM INT HUP
while kill -0 "$1" 2>/dev/null; do
  if [ -e "$2" ]; then
    case "$(/sbin/ifconfig awdl0 2>/dev/null)" in *"<UP"*) /sbin/ifconfig awdl0 down; off=1 ;; esac
  else back; fi
  sleep 1
done
back"#;

fn quoted(text: &str) -> String { format!("'{}'", text.replace('\'', r"'\''")) }
/// The shell command that leaves the script running behind.
fn command(process: u32, wish: &Path) -> String {
    format!("/bin/sh -c {} secpar-airdrop {process} {} >/dev/null 2>&1 </dev/null &", quoted(SCRIPT), quoted(&wish.to_string_lossy()))
}
/// The same as AppleScript, which asks for the password.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn asking(command: &str) -> String {
    format!("do shell script \"{}\" with prompt \"Secpar pauses AirDrop while you stream.\" with administrator privileges",
        command.replace('\\', r"\\").replace('"', "\\\""))
}

#[derive(Default)]
pub struct AirDrop {
    wish: Option<PathBuf>,
    asked: bool,
}
impl AirDrop {
    /// `wanted`: a stream runs over Wi-Fi with the setting on. Asks once each time Secpar runs.
    pub fn update(&mut self, wanted: bool, folder: impl FnOnce() -> Option<PathBuf>, start: impl FnOnce(String)) {
        if wanted == self.wish.is_some() { return; }
        if !wanted {
            if let Some(wish) = self.wish.take() { let _ = std::fs::remove_file(wish); }
            return;
        }
        let Some(folder) = folder() else { return };
        let wish = folder.join("airdrop-paused");
        if std::fs::write(&wish, "").is_err() { return; }
        if !std::mem::replace(&mut self.asked, true) { start(command(std::process::id(), &wish)); }
        self.wish = Some(wish);
    }
}
impl Drop for AirDrop {
    fn drop(&mut self) { if let Some(wish) = &self.wish { let _ = std::fs::remove_file(wish); } }
}
/// Shows macOS's password window from a thread of its own.
#[cfg(target_os = "macos")]
pub fn ask(command: String) {
    std::thread::spawn(move || {
        let ok = std::process::Command::new("/usr/bin/osascript").arg("-e").arg(asking(&command)).output().is_ok_and(|o| o.status.success());
        secpar_client::connlog::note("app", "airdrop", if ok { "paused while streaming" } else { "not allowed to pause it" }, 0);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_command_survives_applescript() {
        let said = asking(&command(7, Path::new("/Users/o'neil/a b")));
        let (inside, _) = said.strip_prefix("do shell script \"").unwrap().split_once("\" with prompt").unwrap();
        assert_eq!(inside.replace("\\\"", "\"").replace(r"\\", "\\"), command(7, Path::new("/Users/o'neil/a b")));
    }
    /// The real script against a pretend radio.
    #[test]
    #[cfg(unix)]
    fn the_radio_comes_back_when_the_stream_ends_and_when_secpar_does() {
        use std::process::Command;
        let folder = std::env::temp_dir().join(format!("secpar airdrop {}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let (radio, wish) = (folder.join("radio"), folder.join("wish"));
        std::fs::write(&radio, "UP").unwrap();
        // ifconfig awdl0 [up|down], as a shell function.
        let fake = format!("ifconfig() {{ case \"$2\" in up) echo UP > {0};; down) echo DOWN > {0};; *) echo \"flags=<$(cat {0})>\";; esac; }}\n", quoted(&radio.to_string_lossy()));
        let script = fake + &SCRIPT.replace("/sbin/ifconfig", "ifconfig").replace("sleep 1", "sleep 0.05");
        let mut secpar = Command::new("sleep").arg("60").spawn().unwrap();
        let mut run = Command::new("/bin/sh").args(["-c", &script, "secpar-airdrop", &secpar.id().to_string()]).arg(&wish).spawn().unwrap();
        let becomes = |state: &str| (0..200).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(20));
            std::fs::read_to_string(&radio).is_ok_and(|s| s.trim() == state)
        });
        std::fs::write(&wish, "").unwrap();
        assert!(becomes("DOWN"));
        // macOS turns it on again by itself.
        std::fs::write(&radio, "UP").unwrap();
        assert!(becomes("DOWN"));
        std::fs::remove_file(&wish).unwrap();
        assert!(becomes("UP"));
        std::fs::write(&wish, "").unwrap();
        assert!(becomes("DOWN"));
        secpar.kill().unwrap();
        secpar.wait().unwrap();
        assert!(becomes("UP"));
        assert!(run.wait().unwrap().success());
        let _ = std::fs::remove_dir_all(&folder);
    }
    #[test]
    fn it_asks_once_and_takes_its_wish_back() {
        let folder = std::env::temp_dir().join(format!("secpar airdrop wish {}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let mut airdrop = AirDrop::default();
        let mut asked = 0;
        for wanted in [true, true, false, true] { airdrop.update(wanted, || Some(folder.clone()), |_| asked += 1); }
        assert_eq!(asked, 1);
        assert!(folder.join("airdrop-paused").exists());
        drop(airdrop);
        assert!(!folder.join("airdrop-paused").exists());
        let _ = std::fs::remove_dir_all(&folder);
    }
}

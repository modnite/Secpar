//! How Secpar.app is replaced on a Mac. The decisions and the script also build for tests elsewhere.
use std::path::{Path, PathBuf};

/// Tenths of a second the new app gets for its trial start.
#[cfg(target_os = "macos")]
const START_LIMIT: u32 = 900;
/// Replaces the app and opens it again. Arguments: Secpar's pid, the archive, the app, the new
/// version's tag, the limit for the trial start in tenths of a second. The macOS 10.15 shell has no
/// `timeout`, so that is counted here. The old app is renamed inside its own folder, because macOS
/// refuses to move another account's app elsewhere. `open -n`: a display window that is still open
/// is a Secpar too, and a plain `open` would only bring that one to the front.
#[cfg(unix)]
const SCRIPT: &str = r#"n=0; while kill -0 "$1" 2>/dev/null; do n=$((n+1)); [ "$n" -lt 200 ] || exit 1; sleep 0.1; done
app="$3"; limit="$5"; dir=$(dirname "$app"); ok=; needs=
starts() {
  "$1" --warmup & pid=$!; n=0
  while kill -0 "$pid" 2>/dev/null; do
    n=$((n+1)); if [ "$n" -gt "$limit" ]; then kill -9 "$pid"; return 1; fi
    sleep 0.1
  done
  wait "$pid"
}
rm -rf "$app.old" "$dir"/.secpar-update.*
if tmp=$(mktemp -d "$dir/.secpar-update.XXXXXX"); then
  new="$tmp/Secpar/Secpar.app"; old="$tmp.old"
  if tar -xf "$2" -C "$tmp"; then
    min=$(/usr/bin/defaults read "$new/Contents/Info" LSMinimumSystemVersion 2>/dev/null)
    if ! awk -v a="$(/usr/bin/sw_vers -productVersion)" -v b="${min:-0}" 'BEGIN{split(a,x,".");split(b,y,".");for(i=1;i<4;i++){if(x[i]+0>y[i]+0)exit 0;if(x[i]+0<y[i]+0)exit 1}exit 0}'; then
      needs="$min"
    elif starts "$new/Contents/MacOS/SecparDesktop" && mv "$app" "$old"; then
      if mv "$new" "$app"; then ok=1; else mv "$old" "$app"; fi
    fi
  fi
  rm -rf "$tmp"
fi
if [ -n "$ok" ]; then rm -rf "$old" "$2"; exec /usr/bin/open -n "$app" --args --restarted; fi
exec /usr/bin/open -n "$app" --args --restarted --update-failed "$4" $needs"#;

/// The Secpar.app this program is in (…/Secpar.app/Contents/MacOS/SecparDesktop).
pub fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let bundle = exe.parent()?.parent()?.parent()?;
    (bundle.extension().is_some_and(|e| e == "app") && exe.parent()?.ends_with("Contents/MacOS")).then(|| bundle.to_path_buf())
}
/// Why the app can't update where it is. macOS runs an app that was never moved from where it was
/// unpacked as a read-only copy under AppTranslocation.
pub fn blocked(exe: &Path) -> Option<&'static str> {
    if exe.components().any(|c| c.as_os_str() == "AppTranslocation") {
        return Some("Move the Secpar app to Applications and open it there to update");
    }
    bundle_of(exe).is_none().then_some("Not running from Secpar.app. Get the update from secpar.win")
}
/// The release file for this Mac. The Intel app under Rosetta moves to the Apple Silicon one:
/// macOS 27 is the last that runs Intel apps.
pub fn asset(arch: &str, rosetta: bool) -> Option<&'static str> {
    match arch {
        "x86_64" if !rosetta => Some("Secpar-macOS-Intel.tar.gz"),
        "x86_64" | "aarch64" => Some("Secpar-macOS-AppleSilicon.tar.gz"),
        _ => None,
    }
}
/// Whether macOS `have` ("10.15.7") is older than `need` ("11.0").
pub fn too_old(have: &str, need: &str) -> bool {
    let parts = |v: &str| -> [u32; 3] {
        let mut numbers = v.trim().split('.').map(|p| p.parse().unwrap_or(0));
        std::array::from_fn(|_| numbers.next().unwrap_or(0))
    };
    parts(have) < parts(need)
}
#[cfg(target_os = "macos")]
pub fn rosetta() -> bool {
    let (mut on, mut size) = (0i32, size_of::<i32>());
    // SAFETY: the value and its size belong together. An Intel Mac doesn't know the name and fails.
    let read = unsafe { libc::sysctlbyname(c"sysctl.proc_translated".as_ptr(), (&raw mut on).cast(), &mut size, std::ptr::null_mut(), 0) };
    read == 0 && on == 1
}
/// This Mac's macOS version, or None if it can't be read.
#[cfg(target_os = "macos")]
pub fn system() -> Option<String> {
    let out = std::process::Command::new("/usr/bin/sw_vers").arg("-productVersion").output().ok()?;
    String::from_utf8(out.stdout).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}
/// Starts the script. It waits for this process to end.
#[cfg(target_os = "macos")]
pub fn launch(archive: &Path, tag: &str) -> Result<(), String> {
    use std::{os::unix::process::CommandExt, process::{Command, Stdio}};
    let exe = std::env::current_exe().map_err(|_| "Could not find Secpar's app")?;
    if let Some(why) = blocked(&exe) { return Err(why.into()); }
    let bundle = bundle_of(&exe).ok_or("Could not find Secpar's app")?;
    let probe = bundle.with_file_name(format!(".secpar-update-check-{}", std::process::id()));
    if std::fs::create_dir(&probe).is_err() {
        // Shown where it is: a copy in Downloads would make macOS ask for access to that folder.
        let _ = Command::new("/usr/bin/open").arg("-R").arg(archive).spawn();
        return Err("No permission to replace Secpar. Unpack the file shown in Finder and move the new Secpar over this one".into());
    }
    let _ = std::fs::remove_dir(&probe);
    Command::new("/bin/sh")
        .args(["-c", SCRIPT, "secpar-update", &std::process::id().to_string()])
        .arg(archive).arg(&bundle).arg(tag).arg(START_LIMIT.to_string())
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        // Its own group, so nothing that ends with Secpar takes the script along.
        .process_group(0)
        .spawn()
        .map_err(|_| "Could not start the update")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_that_was_never_moved_says_to_move_it() {
        let copy = "/private/var/folders/ab/c/T/AppTranslocation/1B-2C/d/Secpar.app/Contents/MacOS/SecparDesktop";
        assert!(blocked(Path::new(copy)).unwrap().contains("Applications"));
        assert_eq!(blocked(Path::new("/Applications/Secpar.app/Contents/MacOS/SecparDesktop")), None);
        assert!(blocked(Path::new("/tmp/target/release/secpar-desktop")).unwrap().contains("secpar.win"));
    }
    #[test]
    fn the_app_is_found_under_any_name() {
        assert_eq!(bundle_of(Path::new("/Applications/Secpar 2.app/Contents/MacOS/SecparDesktop")), Some("/Applications/Secpar 2.app".into()));
        assert_eq!(bundle_of(Path::new("/tmp/target/release/secpar-desktop")), None);
    }
    #[test]
    fn the_intel_app_under_rosetta_moves_to_apple_silicon() {
        assert_eq!(asset("x86_64", false), Some("Secpar-macOS-Intel.tar.gz"));
        assert_eq!(asset("x86_64", true), Some("Secpar-macOS-AppleSilicon.tar.gz"));
        assert_eq!(asset("aarch64", false), Some("Secpar-macOS-AppleSilicon.tar.gz"));
    }
    #[test]
    fn macos_versions_compare_by_number() {
        assert!(too_old("10.15.7", "11.0"));
        assert!(too_old("10.9", "10.15"));
        assert!(!too_old("10.15.7\n", "10.15"));
        assert!(!too_old("11", "11.0"));
        assert!(!too_old("26.1", "11.0"));
    }

    /// Runs the real script on a pretend app, with macOS's own commands replaced by small ones.
    #[cfg(unix)]
    mod script {
        use super::super::*;
        use std::{fs, process::Command};

        struct Run { root: PathBuf, opened: String, took: std::time::Duration }
        impl Run {
            fn version(&self) -> String { fs::read_to_string(self.root.join("Apps/Secpar.app/Contents/version")).unwrap() }
            fn left(&self) -> Vec<String> {
                let mut names: Vec<_> = fs::read_dir(self.root.join("Apps")).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
                names.sort();
                names
            }
        }
        impl Drop for Run { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.root); } }

        /// Written by a program of its own: a child that another test starts meanwhile would hold a file
        /// this process has open for writing, and then it can't be run ("Text file busy").
        fn program(path: &Path, text: &str) {
            let write = r#"printf '#!/bin/sh\n%s\n' "$2" > "$1" && chmod 755 "$1""#;
            assert!(Command::new("/bin/sh").args(["-c", write, "write"]).arg(path).arg(text).status().unwrap().success());
        }
        fn app(at: &Path, version: &str, start: &str) {
            fs::create_dir_all(at.join("Contents/MacOS")).unwrap();
            fs::write(at.join("Contents/version"), version).unwrap();
            program(&at.join("Contents/MacOS/SecparDesktop"), start);
        }
        /// `start`: what the new app does when it is tried. `prepare` gets the folder the app is in.
        fn update(name: &str, start: &str, minimum: &str, limit: u32, prepare: impl FnOnce(&Path)) -> Run {
            let root = std::env::temp_dir().join(format!("secpar mac update {name} {}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            let (apps, tools, new) = (root.join("Apps"), root.join("bin"), root.join("new"));
            for dir in [&apps, &tools, &new] { fs::create_dir_all(dir).unwrap(); }
            app(&apps.join("Secpar.app"), "old", "exit 0");
            prepare(&apps);
            app(&new.join("Secpar/Secpar.app"), "new", start);
            let archive = root.join("Secpar-v9.0.0.tar.gz");
            assert!(Command::new("tar").arg("-czf").arg(&archive).arg("-C").arg(&new).arg("Secpar").status().unwrap().success());
            let log = root.join("opened");
            program(&tools.join("open"), &format!("echo \"$*\" | sed 's|{}|APP|' >> '{}'", apps.join("Secpar.app").display(), log.display()));
            program(&tools.join("defaults"), &format!("echo {minimum}"));
            program(&tools.join("sw_vers"), "echo 10.15.7");
            let script = SCRIPT.replace("/usr/bin/", &format!("{}/", tools.display()).replace(' ', "\\ "));
            // An ended process stands in for the Secpar that closed.
            let mut ended = Command::new("true").spawn().unwrap();
            ended.wait().unwrap();
            let from = std::time::Instant::now();
            let status = Command::new("/bin/sh").args(["-c", &script, "secpar-update", &ended.id().to_string()])
                .arg(&archive).arg(apps.join("Secpar.app")).arg("v9.0.0").arg(limit.to_string()).status().unwrap();
            assert!(status.success());
            Run { opened: fs::read_to_string(&log).unwrap(), root, took: from.elapsed() }
        }
        const UPDATED: &str = "-n APP --args --restarted\n";
        const FAILED: &str = "-n APP --args --restarted --update-failed v9.0.0\n";

        #[test]
        fn a_good_update_takes_the_old_ones_place() {
            let run = update("good", "exit 0", "10.15", 50, |_| {});
            assert_eq!((run.version().as_str(), run.opened.as_str()), ("new", UPDATED));
            assert_eq!(run.left(), ["Secpar.app"]);
            assert!(!run.root.join("Secpar-v9.0.0.tar.gz").exists());
        }
        #[test]
        fn an_app_that_does_not_start_is_not_used() {
            let run = update("broken", "exit 1", "10.15", 50, |_| {});
            assert_eq!((run.version().as_str(), run.opened.as_str()), ("old", FAILED));
            assert_eq!(run.left(), ["Secpar.app"]);
        }
        #[test]
        fn an_app_that_hangs_is_given_up() {
            let run = update("hangs", "exec sleep 60", "10.15", 5, |_| {});
            assert_eq!((run.version().as_str(), run.opened.as_str()), ("old", FAILED));
            assert_eq!(run.left(), ["Secpar.app"]);
            assert!(run.took.as_secs() < 30, "{:?}", run.took);
        }
        #[test]
        fn an_app_for_a_newer_macos_is_not_used() {
            let run = update("newer", "exit 0", "11.0", 50, |_| {});
            assert_eq!((run.version().as_str(), run.opened.as_str()), ("old", "-n APP --args --restarted --update-failed v9.0.0 11.0\n"));
            assert_eq!(run.left(), ["Secpar.app"]);
        }
        #[test]
        fn leftovers_of_an_earlier_update_do_not_get_in_the_way() {
            let run = update("leftover", "exit 0", "10.15", 50, |apps| {
                app(&apps.join("Secpar.app.old"), "older", "exit 0");
                app(&apps.join(".secpar-update.abc123/Secpar/Secpar.app"), "older", "exit 0");
            });
            assert_eq!((run.version().as_str(), run.opened.as_str()), ("new", UPDATED));
            assert_eq!(run.left(), ["Secpar.app"]);
        }
        /// A display window (--view) runs from the same app and stays open when the main window ends.
        #[test]
        #[cfg(target_os = "linux")]
        fn a_display_window_still_open_does_not_stop_the_update() {
            let mut window = None;
            let run = update("window", "exit 0", "10.15", 50, |apps| {
                let exe = apps.join("Secpar.app/Contents/MacOS/SecparDesktop");
                assert!(Command::new("cp").arg("/bin/sleep").arg(&exe).status().unwrap().success());
                window = Some(Command::new(&exe).arg("60").spawn().unwrap());
            });
            let mut window = window.unwrap();
            let running = window.try_wait().unwrap().is_none();
            let _ = window.kill();
            let _ = window.wait();
            assert!(running);
            assert_eq!((run.version().as_str(), run.opened.as_str()), ("new", UPDATED));
            assert_eq!(run.left(), ["Secpar.app"]);
        }
    }
}

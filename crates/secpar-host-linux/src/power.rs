//! Full speed while somebody watches: a hold on the desktop's performance profile, given back when the
//! stream ends. Not on battery, and not again once the owner picked another profile meanwhile.

use std::path::Path;
use std::time::Duration;

/// Where the profiles are, by the service's newer and older name.
const SERVICES: [(&str, &str); 2] = [
    ("org.freedesktop.UPower.PowerProfiles", "/org/freedesktop/UPower/PowerProfiles"),
    ("net.hadess.PowerProfiles", "/net/hadess/PowerProfiles"),
];

/// Holds the profile until it is dropped.
pub(crate) struct Hold {
    _until: tokio::sync::oneshot::Sender<()>,
}

pub(crate) fn hold(runtime: &tokio::runtime::Handle) -> Hold {
    let (until, end) = tokio::sync::oneshot::channel();
    runtime.spawn(async {
        // A test's synthetic stream has no system bus, and most desktops have no battery.
        match zbus::Connection::system().await {
            Ok(bus) => keep(&bus, Path::new("/sys/class/power_supply"), Duration::from_secs(15), end).await,
            Err(error) => eprintln!("secpar: power profile left as it is: {error}"),
        }
    });
    Hold { _until: until }
}

/// Holds it on mains power until `end`. The service also lets go when the connection closes.
async fn keep(bus: &zbus::Connection, supplies: &Path, every: Duration, mut end: tokio::sync::oneshot::Receiver<()>) {
    let mut held = None;
    let mut plugged = false;
    loop {
        let now = mains(supplies);
        if now != plugged {
            plugged = now;
            if plugged {
                held = take(bus).await;
            } else if let Some(h) = held.take() {
                give_back(bus, h).await;
            }
        }
        tokio::select! {
            _ = &mut end => break,
            _ = tokio::time::sleep(every) => {}
        }
    }
    if let Some(h) = held {
        give_back(bus, h).await;
    }
}

type Held = (&'static (&'static str, &'static str), u32);

async fn take(bus: &zbus::Connection) -> Option<Held> {
    let mut why = String::new();
    for service in &SERVICES {
        let asked = bus.call_method(Some(service.0), service.1, Some(service.0), "HoldProfile", &("performance", "Streaming", "com.secpar.desktop"));
        match asked.await.and_then(|reply| reply.body().deserialize::<u32>()) {
            Ok(cookie) => {
                eprintln!("secpar: performance profile while streaming");
                return Some((service, cookie));
            }
            Err(error) => why = error.to_string(),
        }
    }
    eprintln!("secpar: power profile left as it is: {why}");
    None
}

async fn give_back(bus: &zbus::Connection, (service, cookie): Held) {
    // An error means the owner's own choice already ended it.
    let _ = bus.call_method(Some(service.0), service.1, Some(service.0), "ReleaseProfile", &(cookie,)).await;
}

/// Whether the computer runs on mains power: a charger that is plugged in, or no battery at all.
fn mains(supplies: &Path) -> bool {
    let read = |p: &Path, name: &str| std::fs::read_to_string(p.join(name)).unwrap_or_default().trim().to_string();
    let mut battery = false;
    for supply in std::fs::read_dir(supplies).into_iter().flatten().flatten() {
        let p = supply.path();
        // A mouse or a controller has a battery of its own.
        if read(&p, "scope") == "Device" {
            continue;
        }
        if read(&p, "type") == "Battery" {
            battery = true;
        } else if read(&p, "online") == "1" {
            return true;
        }
    }
    !battery
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn supply(dir: &Path, name: &str, files: &[(&str, &str)]) {
        std::fs::create_dir_all(dir.join(name)).unwrap();
        for (file, text) in files {
            std::fs::write(dir.join(name).join(file), format!("{text}\n")).unwrap();
        }
    }

    fn folder(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("secpar-power-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_laptop_on_battery_is_not_on_mains() {
        let dir = folder("mains");
        assert!(mains(&dir.join("nothing")));
        supply(&dir, "mouse", &[("type", "Battery"), ("scope", "Device")]);
        assert!(mains(&dir), "a desktop with a cordless mouse");
        supply(&dir, "BAT0", &[("type", "Battery")]);
        supply(&dir, "AC", &[("type", "Mains"), ("online", "0")]);
        assert!(!mains(&dir));
        supply(&dir, "AC", &[("online", "1")]);
        assert!(mains(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[derive(Clone, Default)]
    struct Profiles(Arc<Mutex<Vec<String>>>);
    #[zbus::interface(name = "net.hadess.PowerProfiles")]
    impl Profiles {
        fn hold_profile(&self, profile: String, _reason: String, _app: String) -> u32 {
            self.0.lock().unwrap().push(format!("hold {profile}"));
            7
        }
        fn release_profile(&self, cookie: u32) {
            self.0.lock().unwrap().push(format!("release {cookie}"));
        }
    }

    /// On a bus of its own, where the service has only the older name.
    #[tokio::test]
    async fn the_profile_is_held_on_mains_and_given_back() {
        let dir = folder("held");
        supply(&dir, "BAT0", &[("type", "Battery")]);
        supply(&dir, "AC", &[("type", "Mains"), ("online", "1")]);
        use std::io::BufRead;
        let Ok(mut daemon) = std::process::Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
        else {
            eprintln!("dbus-daemon is not installed: skipped");
            return;
        };
        let mut address = String::new();
        std::io::BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut address).unwrap();
        let on_bus = || zbus::connection::Builder::address(address.trim()).unwrap();
        let said = Profiles::default();
        let _service = on_bus().name(SERVICES[1].0).unwrap().serve_at(SERVICES[1].1, said.clone()).unwrap().build().await.unwrap();
        let bus = on_bus().build().await.unwrap();
        let (until, end) = tokio::sync::oneshot::channel();
        let ms = Duration::from_millis;
        let folder = dir.clone();
        let held = tokio::spawn(async move { keep(&bus, &folder, ms(20), end).await });
        let wait = |n: usize| {
            let said = said.clone();
            async move {
                for _ in 0..200 {
                    if said.0.lock().unwrap().len() >= n {
                        break;
                    }
                    tokio::time::sleep(ms(10)).await;
                }
            }
        };
        wait(1).await;
        supply(&dir, "AC", &[("online", "0")]);
        wait(2).await;
        supply(&dir, "AC", &[("online", "1")]);
        wait(3).await;
        drop(until);
        held.await.unwrap();
        assert_eq!(*said.0.lock().unwrap(), ["hold performance", "release 7", "hold performance", "release 7"]);
        let _ = (daemon.kill(), daemon.wait());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

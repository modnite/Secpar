//! The graphics chips GStreamer's VA encoders can use. It names the elements of the first chip plainly
//! (`vah264enc`) and puts the render node in the others' (`varenderD129h264enc`).

use gstreamer as gst;
use gstreamer::prelude::*;
use std::path::Path;
use std::sync::OnceLock;

const PLAIN: [&str; 4] = ["vah264enc", "vah264lpenc", "vah265enc", "vah265lpenc"];

pub struct Gpu {
    /// The host setting that picks it: "vaapi" for the first, with its place on the PCI bus for the
    /// others. Render nodes can change their numbers over a restart.
    pub id: String,
    pub name: &'static str,
    /// Each encoder's plain name and the one to ask GStreamer for.
    encoders: Vec<(&'static str, &'static str)>,
}

/// The chips with a VA encoder, the first being the one used without a choice. Looked up once.
pub fn list() -> &'static [Gpu] {
    static LIST: OnceLock<Vec<Gpu>> = OnceLock::new();
    LIST.get_or_init(|| {
        if gst::init().is_err() {
            return Vec::new();
        }
        let names: Vec<String> = gst::Registry::get().features(gst::ElementFactory::static_type()).iter().map(|f| f.name().to_string()).collect();
        let first = PLAIN.iter().find_map(|f| {
            let element = gst::ElementFactory::make(f).build().ok()?;
            element.find_property("device-path")?;
            element.property::<Option<String>>("device-path")
        });
        let first = first.as_deref().and_then(|p| p.rsplit('/').next()).unwrap_or("renderD128").to_string();
        find(&names, &first, Path::new("/sys/class/drm"))
    })
}

fn find(names: &[String], first: &str, drm: &Path) -> Vec<Gpu> {
    let mut nodes: Vec<&str> = names.iter().filter_map(|n| split(n)).map(|(node, _)| node).collect();
    nodes.sort_unstable();
    nodes.dedup();
    let has = |f: &str| names.iter().any(|n| n == f);
    let mut gpus = Vec::new();
    if PLAIN.iter().any(|f| has(f)) {
        let encoders = PLAIN.iter().filter(|f| has(f)).map(|&f| (f, f)).collect();
        gpus.push(Gpu { id: "vaapi".into(), name: vendor(&drm.join(first)), encoders });
    }
    for node in nodes {
        let Some(place) = std::fs::canonicalize(drm.join(node).join("device")).ok().and_then(|p| Some(p.file_name()?.to_str()?.to_string())) else { continue };
        let encoders = names.iter().filter_map(|n| {
            let (_, plain) = split(n).filter(|(of, _)| *of == node)?;
            // Looked up once and used for as long as the host runs, like the names written out here.
            Some((plain, &*Box::leak(n.clone().into_boxed_str())))
        });
        gpus.push(Gpu { id: format!("vaapi:{place}"), name: vendor(&drm.join(node)), encoders: encoders.collect() });
    }
    gpus
}

fn vendor(node: &Path) -> &'static str {
    match std::fs::read_to_string(node.join("device/vendor")).as_deref().map(str::trim) {
        Ok("0x8086") => "Intel",
        Ok("0x1002") => "AMD",
        _ => "Graphics chip",
    }
}

/// `varenderD129h264enc` as its render node and the plain name.
fn split(factory: &str) -> Option<(&str, &'static str)> {
    PLAIN.iter().find_map(|&plain| {
        let node = factory.strip_prefix("va")?.strip_suffix(&plain[2..])?;
        (node.len() > 7 && node.starts_with("renderD") && node[7..].bytes().all(|b| b.is_ascii_digit())).then_some((node, plain))
    })
}

/// `factory` is one of GStreamer's VA encoders, on whichever chip (not the older `vaapi` ones).
pub fn is_va(factory: &str) -> bool {
    PLAIN.contains(&factory) || split(factory).is_some()
}

/// It runs on an Intel chip. AMD's driver reads some of the same settings differently.
pub fn intel(factory: &str) -> bool {
    list().iter().any(|g| g.name == "Intel" && g.encoders.iter().any(|(_, f)| *f == factory))
}

/// The low power encoder beside `factory` on the same chip. Intel chips from Skylake to Tiger Lake have both;
/// it runs on a fixed part of the chip, apart from what games use.
pub fn low_power(factory: &str) -> Option<&'static str> {
    let beside = |encoders: &[(&'static str, &'static str)]| {
        let plain = encoders.iter().find(|(_, f)| *f == factory)?.0;
        let low = format!("{}lpenc", plain.strip_suffix("enc").filter(|p| !p.ends_with("lp"))?);
        encoders.iter().find(|(p, _)| *p == low).map(|(_, f)| *f)
    };
    list().iter().find_map(|g| beside(&g.encoders))
}

/// The chip picked in the settings calls this encoder by another name.
pub fn on(choice: &str, plain: &str) -> Option<&'static str> {
    if !choice.starts_with("vaapi:") {
        return None;
    }
    list().iter().find(|g| g.id == choice)?.encoders.iter().find(|(p, _)| *p == plain).map(|(_, f)| *f)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_chips_are_told_apart_by_their_place_and_one_is_as_before() {
        let dir = std::env::temp_dir().join(format!("secpar-gpus-{}", std::process::id()));
        for (node, place, id) in [("renderD128", "0000:00:02.0", "0x8086\n"), ("renderD129", "0000:03:00.0", "0x1002\n")] {
            std::fs::create_dir_all(dir.join(place)).unwrap();
            std::fs::create_dir_all(dir.join(node)).unwrap();
            std::fs::write(dir.join(place).join("vendor"), id).unwrap();
            std::os::unix::fs::symlink(dir.join(place), dir.join(node).join("device")).unwrap();
        }
        let names = ["vah264enc", "vah264dec", "vah265enc", "varenderD129h264enc", "varenderD129h265lpenc", "varenderD129postproc", "x264enc"].map(String::from);
        let gpus = find(&names, "renderD128", &dir);
        let one = find(&names[..3], "renderD128", &dir);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(gpus.iter().map(|g| (g.id.as_str(), g.name)).collect::<Vec<_>>(), [("vaapi", "Intel"), ("vaapi:0000:03:00.0", "AMD")]);
        assert_eq!(gpus[1].encoders, [("vah264enc", "varenderD129h264enc"), ("vah265lpenc", "varenderD129h265lpenc")]);
        assert_eq!(one.len(), 1);
        assert!(is_va("vah264enc") && is_va("varenderD129h264enc") && !is_va("vaapih264enc") && !is_va("varenderD129postproc"));
        assert_eq!(on("vaapi", "vah264enc"), None);
    }
}

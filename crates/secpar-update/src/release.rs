//! Which release is newest. The website's small file only says that a version exists. The files and
//! their checksums always come from that release on GitHub.
use serde_json::Value;

/// About 2 KB: the newest version for each system, written on every release (cloud/site).
pub const SITE: &str = "https://secpar.win/releases.json";
/// The last 100 releases, close to 1 MB: asked only when the website doesn't answer.
pub const FEED: &str = "https://api.github.com/repos/modnite/Secpar/releases?per_page=100";

/// One release file, with the size and SHA-256 GitHub gives for it.
#[derive(Clone, Debug, PartialEq)]
pub struct Asset {
    pub url: String,
    pub sha256: String,
    pub size: u64,
}

/// The address of one release's own entry. None for anything that isn't a plain version tag.
pub fn tag_url(tag: &str) -> Option<String> {
    let plain = tag.strip_prefix('v').is_some_and(|v| v.starts_with(|c: char| c.is_ascii_digit()) && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-'));
    (plain && tag.len() < 64).then(|| format!("https://api.github.com/repos/modnite/Secpar/releases/tags/{tag}"))
}

/// The tag of the newest release for `platform` (a key of the website's file, such as `windows`).
pub fn site_tag(file: &Value, platform: &str) -> Option<String> {
    let tag = format!("v{}", file[platform]["version"].as_str()?);
    tag_url(&tag).map(|_| tag)
}

/// The oldest system the newest release for `platform` runs on, if the website's file says.
pub fn site_minimum<'a>(file: &'a Value, platform: &str) -> Option<&'a str> {
    file[platform]["minimum"].as_str()
}

/// The file `name` of a release, if it is at its one expected address with a checksum and a
/// believable size.
pub fn asset(release: &Value, name: &str, largest: u64) -> Option<Asset> {
    let tag = release["tag_name"].as_str()?;
    let a = release["assets"].as_array()?.iter().find(|a| a["name"].as_str() == Some(name))?;
    let url = a["browser_download_url"].as_str()?;
    if url != format!("https://github.com/modnite/Secpar/releases/download/{tag}/{name}") {
        return None;
    }
    let sha256 = a["digest"].as_str()?.strip_prefix("sha256:").filter(|h| h.len() == 64 && h.bytes().all(|c| c.is_ascii_hexdigit()))?;
    let size = a["size"].as_u64().filter(|s| (1..=largest).contains(s))?;
    Some(Asset { url: url.into(), sha256: sha256.to_ascii_lowercase(), size })
}

/// What the patch from `version` (no leading v) to a release's `file` is called.
pub fn patch_name(file: &str, version: &str) -> String {
    // The whole name, extension included: the AppImage and the Arch package differ only there.
    format!("{file}-from-{}.patch", version.trim_start_matches('v'))
}

/// The patch for someone on `version`, when the release has one that is worth taking.
pub fn patch(release: &Value, file: &str, version: &str) -> Option<Asset> {
    let whole = asset(release, file, u64::MAX)?;
    asset(release, &patch_name(file, version), whole.size - 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_plain_tags_become_addresses() {
        assert!(tag_url("v4.4.1").unwrap().ends_with("/releases/tags/v4.4.1"));
        assert!(tag_url("v4.2.0-r69").is_some());
        for bad in ["4.4.1", "v", "v4/../../x", "v4.4.1?x", "v4 4", "vx"] {
            assert!(tag_url(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn the_website_only_names_a_version() {
        let file = json!({"windows": {"version": "4.4.1", "url": "https://evil.example/x.exe"}, "arch": {"version": "../x"}});
        assert_eq!(site_tag(&file, "windows").as_deref(), Some("v4.4.1"));
        assert_eq!(site_tag(&file, "arch"), None);
        assert_eq!(site_tag(&file, "linux"), None);
        assert_eq!(site_minimum(&file, "windows"), None);
        assert_eq!(site_minimum(&json!({"mac-x64": {"version": "4.4.3", "minimum": "10.15"}}), "mac-x64"), Some("10.15"));
    }

    #[test]
    fn a_patch_is_taken_only_for_this_version_and_when_smaller() {
        let name = "Secpar-Windows-x64-setup.exe";
        assert_eq!(patch_name(name, "v4.4.1"), "Secpar-Windows-x64-setup.exe-from-4.4.1.patch");
        assert_eq!(patch_name("Secpar-Linux-x64.pkg.tar.zst", "4.4.1"), "Secpar-Linux-x64.pkg.tar.zst-from-4.4.1.patch");
        let file = |n: &str, size: u64| json!({"name": n, "size": size, "digest": format!("sha256:{}", "ab".repeat(32)),
            "browser_download_url": format!("https://github.com/modnite/Secpar/releases/download/v4.4.2/{n}")});
        let release = |size| json!({"tag_name": "v4.4.2", "assets": [file(name, 100), file("Secpar-Windows-x64-setup.exe-from-4.4.1.patch", size)]});
        assert_eq!(patch(&release(20), name, "4.4.1").unwrap().size, 20);
        assert!(patch(&release(20), name, "4.4.0").is_none());
        assert!(patch(&release(200), name, "4.4.1").is_none());
    }
}

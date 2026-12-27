//! Show updates only when this fork has published a package for the current system.

use std::time::Duration;

use serde_json::Value;
use ureq::Agent;

const NEWEST: &str = "https://api.github.com/repos/treycsa/opendive/releases/latest";

pub const DOWNLOADS: &str = "https://github.com/treycsa/opendive/releases/latest";

/// The app has just opened: a site that does not answer is given up on soon.
const TIMEOUT: Duration = Duration::from_secs(10);

/// The name the website has for the system this was built for, or nothing when it has no
/// installer for it.
#[must_use]
pub const fn system() -> Option<&'static str> {
    if cfg!(target_os = "windows") {
        Some("windows")
    } else if cfg!(target_os = "macos") {
        Some("macos")
    } else {
        None
    }
}

/// The version for `system` in what the website answered, when it came after `current`.
/// Anything that cannot be read is no newer version.
#[must_use]
pub fn newer(answer: &str, system: &str, current: &str) -> Option<String> {
    let answer: Value = serde_json::from_str(answer).ok()?;
    let newest = answer.get(system)?.as_str()?;
    (parts(newest)? > parts(current)?).then(|| newest.to_owned())
}

/// `1.2.3` as numbers, which compare the way versions do: `0.10.0` comes after `0.9.0`.
fn parts(version: &str) -> Option<[u64; 3]> {
    let mut numbers = version.trim().split('.').map(str::parse);
    let parts = [numbers.next()?.ok()?, numbers.next()?.ok()?, numbers.next()?.ok()?];
    numbers.next().is_none().then_some(parts)
}

/// Asks the website, and answers with the version that came after `current`, if one did.
/// With no network, or no installer for this system, there is none: the app works the same.
#[must_use]
pub fn newer_than(current: &str) -> Option<String> {
    let system = system()?;
    let agent: Agent = Agent::config_builder().timeout_global(Some(TIMEOUT)).build().into();
    let release: Value = serde_json::from_str(
        &agent
            .get(NEWEST)
            .header("User-Agent", "OpenDive-desktop")
            .call()
            .ok()?
            .body_mut()
            .with_config()
            .limit(256 * 1024)
            .read_to_string()
            .ok()?,
    )
    .ok()?;
    let version = release.get("tag_name")?.as_str()?.strip_prefix('v')?;
    if parts(version)? <= parts(current)? {
        return None;
    }
    let target = match (system, std::env::consts::ARCH) {
        ("windows", "x86_64") => format!("OpenDive-{version}-windows-x64.zip"),
        ("macos", "aarch64") => format!("OpenDive-{version}-macos-arm64.zip"),
        _ => return None,
    };
    release
        .get("assets")?
        .as_array()?
        .iter()
        .any(|a| a.get("name").and_then(Value::as_str) == Some(&target) && a.get("state").and_then(Value::as_str) == Some("uploaded"))
        .then(|| version.to_owned())
}

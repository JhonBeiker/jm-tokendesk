//! Verificación ligera en segundo plano de nuevas versiones en GitHub Releases.

use eframe::egui;
use serde::Deserialize;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

const RELEASES_LATEST_URL: &str =
    "https://api.github.com/repos/JhonBeiker/jm-tokendesk/releases/latest";

#[derive(Debug, Clone)]
pub struct UpdateInfo {
    pub version: String,
    pub html_url: String,
}

#[derive(Debug, Deserialize)]
struct GithubReleaseResponse {
    tag_name: String,
    html_url: String,
}

/// Lanza una consulta única en segundo plano a GitHub Releases.
/// Si no hay internet o ocurre cualquier error, falla de forma silenciosa.
pub fn spawn_update_check(egui_ctx: egui::Context) -> Receiver<UpdateInfo> {
    let (tx, rx) = mpsc::channel();
    let current_version = env!("CARGO_PKG_VERSION").to_string();

    thread::spawn(move || {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(4))
            .timeout_read(Duration::from_secs(5))
            .build();

        let resp = agent
            .get(RELEASES_LATEST_URL)
            .set("Accept", "application/vnd.github+json")
            .set("User-Agent", &format!("jm-tokendesk/{current_version}"))
            .call();

        let Ok(ok_resp) = resp else {
            return;
        };
        let Ok(release) = ok_resp.into_json::<GithubReleaseResponse>() else {
            return;
        };

        if is_newer_version(&current_version, &release.tag_name) {
            let clean_ver = release.tag_name.trim_start_matches(['v', 'V']).to_string();
            let _ = tx.send(UpdateInfo {
                version: clean_ver,
                html_url: release.html_url,
            });
            egui_ctx.request_repaint();
        }
    });

    rx
}

/// Abre una URL en el navegador predeterminado del sistema.
pub fn open_url_in_browser(url: &str) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(url).spawn();
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

/// Compara dos versiones semánticas (`major.minor.patch`), tolerando prefijo `v`.
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    let Some(cur) = parse_semver(current) else {
        return false;
    };
    let Some(cand) = parse_semver(candidate) else {
        return false;
    };
    cand > cur
}

fn parse_semver(raw: &str) -> Option<(u32, u32, u32)> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let main_part = trimmed.split(['-', '+']).next()?;
    let mut parts = main_part.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    Some((major, minor, patch))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_semver_versions_correctly() {
        assert!(is_newer_version("0.1.0", "v0.2.0"));
        assert!(is_newer_version("0.2.0", "0.2.1"));
        assert!(is_newer_version("0.9.9", "v1.0.0"));
        assert!(!is_newer_version("0.2.0", "v0.2.0"));
        assert!(!is_newer_version("0.2.0", "v0.1.9"));
        assert!(!is_newer_version("0.2.0", "invalid"));
    }
}

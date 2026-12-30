//! Is there a newer version of the station itself. Once a day the server reads the list of Verso's releases on GitHub;
//! what it finds goes into `/status`. Nothing is installed from here: see `upgrade`. The request carries
//! nothing about this machine but the version, and `--update-check off` turns it off.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use semver::Version;
use serde::Deserialize;
use verso_api::NewVersion;

use crate::App;

pub const RELEASES: &str = "https://api.github.com/repos/GESS32/verso/releases?per_page=30";
/// The releases of the station among those of the other products.
const PREFIX: &str = "station-v";
const DAY_MS: i64 = 24 * 3600 * 1000;
/// Verso's APT repository, as its install.sh adds it.
const APT_SOURCE: &str = "/etc/apt/sources.list.d/verso.sources";
/// The list with its notes takes far less.
const MAX_ANSWER: usize = 8 << 20;

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    draft: bool,
}

/// Runs for the server's life. A build from the sources is not updated from the releases, so it does not ask.
pub async fn run(app: Arc<App>, url: String) {
    let own = match Version::parse(&crate::version()) {
        Ok(own) if option_env!("VERSO_BUILD").is_none() => own,
        _ => return,
    };
    let (mut checked, mut complained) = (None, false);
    loop {
        // By the clock on the wall: the timers stand still while the machine sleeps.
        let now = crate::db::now_ms();
        if checked.is_none_or(|at| (now - at) >= DAY_MS || now < at) {
            match look(&url, &own).await {
                Ok(found) => {
                    if let Some(new) = &found {
                        eprintln!("Verso Station {} is out: {}", new.version, new.url);
                    }
                    *app.new_version.lock().unwrap_or_else(|e| e.into_inner()) = found;
                    (checked, complained) = (Some(now), false);
                }
                Err(e) => {
                    if !std::mem::replace(&mut complained, true) {
                        eprintln!("cannot check for a new version, trying again every hour: {e:#}");
                    }
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(3600)).await;
    }
}

async fn look(url: &str, own: &Version) -> Result<Option<NewVersion>> {
    // Not the client of the tools: this one goes through the proxy of the environment and follows a moved repository.
    let client = reqwest::Client::builder()
        .user_agent(concat!("verso-station/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(30))
        .build()?;
    let mut answer = client.get(url).send().await?.error_for_status()?;
    let mut body = Vec::new();
    while let Some(chunk) = answer.chunk().await? {
        ensure!(body.len() + chunk.len() <= MAX_ANSWER, "the list of releases is too long");
        body.extend_from_slice(&chunk);
    }
    let releases: Vec<Release> = serde_json::from_slice(&body).context("not a list of releases")?;
    let program = std::env::current_exe().unwrap_or_default();
    let manager = package_manager(&program, Path::new(APT_SOURCE).exists());
    Ok(newest(&releases, own).map(|new| NewVersion { package_manager: manager, ..new }))
}

/// Who brings the next version. A package installed from a downloaded file has no repository to get it from.
fn package_manager(program: &Path, apt_source: bool) -> Option<String> {
    (apt_source && program.starts_with("/usr/bin")).then(|| "apt".to_owned())
}

/// The newest release above `own`. Prereleases are offered only to those who run one.
fn newest(releases: &[Release], own: &Version) -> Option<NewVersion> {
    releases
        .iter()
        .filter(|r| !r.draft && r.html_url.starts_with("https://"))
        .filter_map(|r| Some((Version::parse(r.tag_name.strip_prefix(PREFIX)?).ok()?, r)))
        .filter(|(version, _)| version > own && (version.pre.is_empty() || !own.pre.is_empty()))
        .max_by(|(a, _), (b, _)| a.cmp(b))
        .map(|(version, r)| NewVersion {
            version: version.to_string(),
            url: r.html_url.clone(),
            package_manager: None,
            one_step: false,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offers_the_newest_release_of_the_station() {
        let list = r#"[
            {"tag_name": "deck-v9.0.0", "html_url": "https://x/deck"},
            {"tag_name": "station-v0.3.0", "html_url": "https://x/draft", "draft": true},
            {"tag_name": "station-v0.3.0-rc.1", "html_url": "https://x/rc"},
            {"tag_name": "station-v0.2.9", "html_url": "https://x/29"},
            {"tag_name": "station-v0.2.10", "html_url": "https://x/210", "prerelease": false},
            {"tag_name": "station-vnext", "html_url": "https://x/next"}]"#;
        let list: Vec<Release> = serde_json::from_str(list).unwrap();
        let found = |own: &str| newest(&list, &Version::parse(own).unwrap()).map(|new| (new.version, new.url));
        let is = |version: &str, url: &str| Some((version.to_owned(), url.to_owned()));
        assert_eq!(found("0.1.0"), is("0.2.10", "https://x/210"));
        assert_eq!(found("0.2.10"), None, "no prerelease for who runs a release");
        assert_eq!(found("0.2.10-rc.1"), is("0.3.0-rc.1", "https://x/rc"));
        assert_eq!(found("0.3.0"), None);
    }

    #[test]
    fn apt_updates_only_what_came_from_the_repository() {
        assert_eq!(package_manager(Path::new("/usr/bin/verso-station"), true).as_deref(), Some("apt"));
        assert_eq!(package_manager(Path::new("/usr/bin/verso-station"), false), None);
        assert_eq!(package_manager(Path::new("/home/user/verso-station"), true), None);
    }
}

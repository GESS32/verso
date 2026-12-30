//! Connection profiles: a settings file on the machine where the CLI runs.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::Failure;

#[derive(Default, Serialize, Deserialize)]
pub struct Config {
    pub current: Option<String>,
    #[serde(default)]
    pub profiles: BTreeMap<String, Profile>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Profile {
    pub url: String,
    /// More addresses of the same server, such as its tailnet address besides the home one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub more_urls: Vec<String>,
    /// The server's key, checked by the user once. Without it the certificate must be issued by a public authority.
    #[serde(default)]
    pub fingerprint: Option<String>,
    /// Token file: the one of a server on this machine, or a file next to the settings created by `auth login`.
    pub token_file: Option<PathBuf>,
    /// The same for the administrator token: it is used only to manage tools.
    #[serde(default)]
    pub admin_token_file: Option<PathBuf>,
}

pub fn path() -> PathBuf {
    if let Some(file) = std::env::var_os("VERSO_CONFIG").filter(|f| !f.is_empty()) {
        return file.into();
    }
    let dir = match std::env::var_os("XDG_CONFIG_HOME").filter(|d| !d.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => std::env::home_dir().unwrap_or_default().join(".config"),
    };
    dir.join("verso/config.json")
}

impl Config {
    pub fn load() -> anyhow::Result<Self> {
        let path = path();
        match std::fs::read(&path) {
            Ok(data) => {
                serde_json::from_slice(&data).map_err(|e| anyhow::anyhow!("cannot parse {}: {e}", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(anyhow::anyhow!("cannot read {}: {e}", path.display())),
        }
    }

    pub fn save(&self) -> anyhow::Result<()> {
        let path = path();
        let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer_pretty(&mut file, self)?;
        writeln!(file)?;
        file.persist(&path)?;
        Ok(())
    }

    /// Save the token in a file only the owner can read and use it for this profile.
    pub fn save_token(&mut self, name: &str, token: &str) -> anyhow::Result<()> {
        // Profile names are free-form, so the file name is not derived from them.
        let dir = std::path::absolute(path())?.with_file_name("tokens");
        std::fs::create_dir_all(&dir)?;
        let profile = self.profiles.get_mut(name).ok_or_else(|| anyhow::anyhow!("unknown profile: {name}"))?;
        // Temporary files are created with access for the owner only.
        let mut file = tempfile::Builder::new().prefix("token-").tempfile_in(&dir)?;
        writeln!(file, "{token}")?;
        let old = profile.token_file.replace(file.path().to_owned());
        self.save()?;
        file.keep()?;
        // Token files outside this directory belong to someone else, such as the server.
        if let Some(old) = old.filter(|f| f.parent() == Some(&dir)) {
            let _ = std::fs::remove_file(old);
        }
        Ok(())
    }

    /// `--profile` and `VERSO_PROFILE` take precedence over the saved choice. With none chosen, the server installed on
    /// this machine is used if it has created its token.
    pub fn select(&self, name: Option<&str>) -> Result<Profile, Failure> {
        if name.is_none()
            && let Some(local) = self.automatic()
        {
            return Ok(local);
        }
        let name = self.name(name)?;
        self.profiles.get(name).cloned().ok_or_else(|| Failure::usage(format!("unknown profile: {name}")))
    }

    /// With no profile chosen: the server on this machine, from its data directory. A profile added beside it, such as
    /// one for an agent, does not take its place.
    pub fn automatic(&self) -> Option<Profile> {
        if self.current.is_some() { None } else { Profile::local() }
    }

    /// The server's addresses (`/me`, a pairing) that the profile does not have yet and could use. The pinned key
    /// guards every address alike. A profile without one takes no https address: that one would need a public
    /// certificate the server does not have.
    pub fn missing_addresses(&self, name: &str, addresses: &[String]) -> Vec<String> {
        let Some(profile) = self.profiles.get(name) else { return vec![] };
        let mut new: Vec<String> = vec![];
        for a in addresses {
            let known = profile.urls().any(|u| same_address(u, a));
            let usable = profile.fingerprint.is_some() || !a.starts_with("https://");
            if !known && usable && !new.contains(a) {
                new.push(a.clone());
            }
        }
        new
    }

    /// Add the missing addresses to the profile and save; returns them.
    pub fn learn_addresses(&mut self, name: &str, addresses: &[String]) -> anyhow::Result<Vec<String>> {
        let new = self.missing_addresses(name, addresses);
        if let Some(profile) = self.profiles.get_mut(name)
            && !new.is_empty()
        {
            profile.more_urls.extend(new.iter().cloned());
            self.save()?;
        }
        Ok(new)
    }

    pub fn name<'a>(&'a self, name: Option<&'a str>) -> Result<&'a str, Failure> {
        name.or(self.current.as_deref()).ok_or_else(|| {
            let start = match cfg!(target_os = "linux") {
                true => " If this is the station, start it: systemctl --user enable --now verso-station.",
                false => "",
            };
            Failure::usage(format!(
                "no profile selected, and no station found on this computer.{start} If the station is another computer, \
                 run there: verso devices pair NAME, it prints the commands to run here. Saved connections: verso profile list"
            ))
        })
    }
}

/// Two addresses of the same server: loopback hosts are one machine, whatever way it is spelled.
fn same_address(a: &str, b: &str) -> bool {
    let (Ok(from), Ok(to)) = (reqwest::Url::parse(a), reqwest::Url::parse(b)) else {
        return a.trim_end_matches('/') == b.trim_end_matches('/');
    };
    let loopback = |url: &reqwest::Url| {
        let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
        host == "localhost" || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
    };
    from.scheme() == to.scheme()
        && from.port_or_known_default() == to.port_or_known_default()
        && from.path().trim_end_matches('/') == to.path().trim_end_matches('/')
        && (from.host_str() == to.host_str() || (loopback(&from) && loopback(&to)))
}

impl Profile {
    pub fn urls(&self) -> impl Iterator<Item = &String> {
        std::iter::once(&self.url).chain(&self.more_urls)
    }

    /// The server on this machine with its data directory, as the Ubuntu package starts it.
    fn local() -> Option<Self> {
        let env = |name| std::env::var_os(name).filter(|d: &std::ffi::OsString| !d.is_empty()).map(PathBuf::from);
        let data = match (env("VERSO_DATA_DIR"), env("XDG_DATA_HOME")) {
            (Some(dir), _) => dir,
            (None, Some(dir)) => dir.join("verso"),
            (None, None) => std::env::home_dir()?.join(".local/share/verso"),
        };
        let token_file = data.join("token");
        // The server writes the address it listens on; before its first start — the default.
        let url = std::fs::read_to_string(data.join("address"))
            .ok()
            .map(|a| a.trim().to_owned())
            .filter(|a| a.starts_with("http://"))
            .unwrap_or_else(|| "http://127.0.0.1:8790".into());
        token_file.is_file().then(|| Self {
            url,
            more_urls: vec![],
            fingerprint: None,
            token_file: Some(token_file),
            admin_token_file: Some(data.join("admin-token")),
        })
    }

    pub fn token(&self, admin: bool) -> Result<String, Failure> {
        let (variable, file) = match admin {
            true => ("VERSO_ADMIN_TOKEN", &self.admin_token_file),
            false => ("VERSO_TOKEN", &self.token_file),
        };
        if let Ok(token) = std::env::var(variable)
            && !token.trim().is_empty()
        {
            return Ok(token.trim().into());
        }
        let Some(file) = file else {
            // The device's own token may have administrator rights.
            return match admin {
                true => self.token(false),
                false => {
                    let pair = "run verso devices pair NAME on the station, then the commands it prints here";
                    let hint = "run verso auth login --with-token, or add the profile with --token-file";
                    Err(Failure::auth(format!("no token: {pair}. If you have a token, set {variable}, {hint}")))
                }
            };
        };
        let token = std::fs::read_to_string(file)
            .map_err(|e| Failure::auth(format!("cannot read token file {}: {e}", file.display())))?;
        Ok(token.trim().into())
    }
}

#[cfg(test)]
mod tests {
    use super::same_address;

    #[test]
    fn loopback_hosts_are_one_address() {
        assert!(same_address("http://localhost:8794", "http://127.0.0.1:8794/"));
        assert!(same_address("http://[::1]:8794", "http://localhost:8794"));
    }

    #[test]
    fn other_addresses_differ() {
        assert!(!same_address("http://localhost:8794", "http://localhost:8795"));
        assert!(!same_address("http://192.168.1.2:8794", "http://localhost:8794"));
        assert!(!same_address("https://localhost:8794", "http://localhost:8794"));
    }
}

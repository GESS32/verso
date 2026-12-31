//! Connection profiles: a settings file on the machine where the CLI runs.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use verso_api::{Me, ReachedBy};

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
    /// The private networks the station is reached through now, from `networks` of `/me`. Read the way any other
    /// program writes this file: unknown fields are passed over, not refused.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub networks: Vec<SavedNetwork>,
}

/// A private network a device reaches the station through, an entry of `networks` of `/me` as the profile keeps it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedNetwork {
    pub network_id: String,
    pub title: String,
    /// Empty while the network is on but down for a while; the addresses learned for it before stay in the profile.
    /// Always written, also empty: Verso Deck writes it so, and the two must not rewrite each other's file.
    #[serde(default)]
    pub addresses: Vec<String>,
    /// What this device needs in the network, shown when no address of the profile answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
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

    /// The server's addresses (`/me`, a pairing) that the profile does not have yet and could use.
    pub fn missing_addresses(&self, name: &str, addresses: &[String]) -> Vec<String> {
        self.profiles.get(name).map_or_else(Vec::new, |p| missing_from(p, addresses))
    }

    /// The addresses `learn` would forget, of a private network the station no longer lists. Reads only, so that
    /// `auth status` can name them.
    pub fn obsolete_addresses(&self, name: &str, me: &Me) -> Vec<String> {
        let Some(profile) = self.profiles.get(name) else { return vec![] };
        let Some(networks) = me.networks.as_deref() else { return vec![] };
        obsolete(profile, &me.addresses, &saved_networks(profile, networks))
    }

    /// Take what the station says of the addresses (`/me`) into the profile; `learn_from` does the work and the file
    /// is written only when it changed something.
    pub fn learn(
        &mut self,
        name: &str,
        addresses: &[String],
        networks: Option<&[ReachedBy]>,
    ) -> anyhow::Result<Learned> {
        let Some(profile) = self.profiles.get_mut(name) else { return Ok(Learned::default()) };
        let before = profile.networks.clone();
        let learned = learn_from(profile, addresses, networks);
        if !learned.added.is_empty() || !learned.forgotten.is_empty() || profile.networks != before {
            self.save()?;
        }
        Ok(learned)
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

/// What `learn` changed: the addresses added to the profile and the ones it no longer needs.
#[derive(Debug, Default, PartialEq)]
pub struct Learned {
    pub added: Vec<String>,
    pub forgotten: Vec<String>,
}

/// The same without saving, so that the rules can be tested on a profile held in memory.
fn learn_from(profile: &mut Profile, addresses: &[String], networks: Option<&[ReachedBy]>) -> Learned {
    let saved = networks.map_or_else(Vec::new, |networks| saved_networks(profile, networks));
    // Only the addresses of this very answer are added: one saved for a network that is down now came from the
    // station before, and the user may have taken it out of the profile since.
    let added = missing_from(profile, addresses);
    // `None` — an older station that says nothing of networks: they are left as they are and nothing is forgotten.
    let forgotten = networks.map_or_else(Vec::new, |_| obsolete(profile, addresses, &saved));
    profile.more_urls.retain(|a| !forgotten.iter().any(|f| same_address(f, a)));
    profile.more_urls.extend(added.iter().cloned());
    if networks.is_some() {
        profile.networks = saved;
    }
    Learned { added, forgotten }
}

/// The told networks as the profile keeps them: an entry with no addresses is a network that is on but down for a
/// while, so the addresses saved for it stay until the station names another one.
fn saved_networks(profile: &Profile, networks: &[ReachedBy]) -> Vec<SavedNetwork> {
    networks
        .iter()
        .map(|told| SavedNetwork {
            network_id: told.network_id.clone(),
            title: told.title.clone(),
            addresses: match told.addresses.is_empty() {
                true => profile
                    .networks
                    .iter()
                    .find(|n| n.network_id == told.network_id)
                    .map(|n| n.addresses.clone())
                    .unwrap_or_default(),
                false => told.addresses.clone(),
            },
            hint: told.hint.clone(),
        })
        .collect()
}

/// The addresses a network of the profile claimed and the station no longer claims, which `learn_from` forgets. Only
/// those go: an address no network ever claimed, such as one typed by hand, is never touched, and the first one stays,
/// because a profile must have an address to reach the station by.
fn obsolete(profile: &Profile, addresses: &[String], kept: &[SavedNetwork]) -> Vec<String> {
    let claimed: Vec<&String> = kept.iter().flat_map(|n| n.addresses.iter()).collect();
    profile
        .networks
        .iter()
        .flat_map(|n| n.addresses.iter())
        .filter(|a| !claimed.iter().any(|c| same_address(c, a)))
        .filter(|a| !addresses.iter().any(|t| same_address(t, a)))
        .filter(|a| !same_address(a, &profile.url))
        .cloned()
        .collect()
}

/// The addresses the profile does not have yet and could use. The pinned key guards every address alike. A profile
/// without one takes no https address: that one would need a public certificate the server does not have.
fn missing_from(profile: &Profile, addresses: &[String]) -> Vec<String> {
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
            networks: vec![],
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
    use super::*;

    #[test]
    fn loopback_hosts_are_one_address() {
        assert!(same_address("http://localhost:8794", "http://127.0.0.1:8794/"));
        assert!(same_address("http://[::1]:8794", "http://localhost:8794"));
    }

    fn profile(url: &str, more: &[&str], fingerprint: Option<&str>, networks: Vec<SavedNetwork>) -> Profile {
        Profile {
            url: url.to_owned(),
            more_urls: more.iter().map(|a| (*a).to_owned()).collect(),
            fingerprint: fingerprint.map(str::to_owned),
            token_file: None,
            admin_token_file: None,
            networks,
        }
    }

    /// Addresses as `/me` gives them: `learn_from` takes owned strings.
    fn said(list: &[&str]) -> Vec<String> {
        list.iter().map(|a| (*a).to_owned()).collect()
    }

    fn saved(id: &str, addresses: &[&str]) -> SavedNetwork {
        SavedNetwork {
            network_id: id.to_owned(),
            title: "A network".to_owned(),
            addresses: said(addresses),
            hint: None,
        }
    }

    fn told(id: &str, addresses: &[&str], hint: Option<&str>) -> ReachedBy {
        ReachedBy {
            network_id: id.to_owned(),
            title: "A network".to_owned(),
            addresses: said(addresses),
            hint: hint.map(str::to_owned),
        }
    }

    #[test]
    fn no_networks_told_forgets_nothing_and_leaves_them_alone() {
        let mut p =
            profile("http://home:8443", &["https://tailnet"], Some("sha256:x"), vec![saved("n", &["https://old"])]);
        let learned = learn_from(&mut p, &said(&["http"]), None);
        assert_eq!(learned.added, said(&["http"]));
        assert!(learned.forgotten.is_empty(), "a network the station does not name is left alone");
        assert_eq!(p.networks, vec![saved("n", &["https://old"])]);
        assert_eq!(p.more_urls, ["https://tailnet", "http"].map(str::to_owned).to_vec());
    }

    #[test]
    fn a_network_on_but_down_keeps_the_addresses_saved_for_it() {
        let mut p =
            profile("http://home:8443", &["https://down"], Some("sha256:x"), vec![saved("n", &["https://down"])]);
        let learned = learn_from(
            &mut p,
            &said(&["http://home:8443", "https://down"]),
            Some(&[told("n", &[], Some("Turn it on"))]),
        );
        assert!(learned.forgotten.is_empty(), "{:?}", learned.forgotten);
        assert_eq!(
            p.networks,
            vec![SavedNetwork {
                network_id: "n".into(),
                title: "A network".into(),
                addresses: said(&["https://down"]),
                hint: Some("Turn it on".into()),
            }]
        );
    }

    #[test]
    fn only_the_addresses_of_a_gone_network_go() {
        let mut p = profile(
            "http://home:8443",
            &["https://gone", "http://typed"],
            Some("sha256:x"),
            vec![saved("n", &["https://gone"])],
        );
        let learned = learn_from(&mut p, &said(&["http://home:8443", "http://typed"]), Some(&[]));
        assert_eq!(learned.forgotten, said(&["https://gone"]), "what was typed by hand stays");
        assert_eq!(p.more_urls, said(&["http://typed"]));
        assert!(p.networks.is_empty());
    }

    /// One answer of the station both adds an address and takes another away, and both end up in the file.
    #[test]
    fn one_answer_adds_and_forgets_at_once() {
        let mut p = profile(
            "http://home:8443",
            &["https://gone", "http://typed"],
            Some("sha256:x"),
            vec![saved("n", &["https://gone"])],
        );
        let learned = learn_from(&mut p, &said(&["http://home:8443", "http://new"]), Some(&[told("m", &[], None)]));
        assert_eq!(learned.added, said(&["http://new"]));
        assert_eq!(learned.forgotten, said(&["https://gone"]));
        assert_eq!(p.more_urls, said(&["http://typed", "http://new"]));
    }

    #[test]
    fn the_first_address_is_never_removed() {
        let mut p = profile("http://gone:8443", &["http://second"], None, vec![saved("n", &["http://gone:8443"])]);
        assert!(learn_from(&mut p, &said(&["http://second"]), Some(&[])).forgotten.is_empty());
        assert_eq!(p.url, "http://gone:8443");
    }

    #[test]
    fn an_https_address_needs_a_pinned_key() {
        let mut p = profile("http://home:8443", &[], None, vec![]);
        let learned = learn_from(&mut p, &said(&["https://tailnet"]), Some(&[told("n", &["https://tailnet"], None)]));
        assert!(learned.added.is_empty(), "{:?}", learned.added);
        // The network is still saved with its address, whatever the profile may do with it.
        assert_eq!(p.networks[0].addresses, said(&["https://tailnet"]));
    }

    #[test]
    fn other_addresses_differ() {
        assert!(!same_address("http://localhost:8794", "http://localhost:8795"));
        assert!(!same_address("http://192.168.1.2:8794", "http://localhost:8794"));
        assert!(!same_address("https://localhost:8794", "http://localhost:8794"));
    }
}

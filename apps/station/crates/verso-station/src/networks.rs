//! Private networks (a VPN such as Tailscale) that the administrator turns on and off while the station runs.
//!
//! While nothing is on the driver is never asked, no address is bound and no TLS key is made. Turning one off only
//! drops what was opened — it never waits for the driver — and everything the driver prints is untrusted: every
//! address and name is checked before it is bound or shown.

use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rusqlite::Connection;
use tokio::sync::Notify;
use verso_api::{DriverNetwork, DriverNetworks, HttpsAccess, Network, NetworkList, NetworkState, ReachedBy};

use crate::App;
use crate::i18n;
use crate::station::{self, Driver, Failure};
use crate::tls;

/// How many addresses and names the driver may ask for at most.
const MAX_ADDRESSES: usize = 8;
const MAX_NAMES: usize = 4;
/// The time the driver may take to answer `networks`.
const READING: Duration = Duration::from_secs(15);
/// How long one turn may retry the addresses it cannot bind: every address of every network shares it, so that several
/// addresses held by others do not make one turn take seconds — and turning a network off waits for that turn.
const BIND_ALL: Duration = Duration::from_millis(500);
/// Shown for a network whose address the station cannot bind: another program may hold it. `{address}` goes in after
/// [`i18n::tr`], so the sentence is translated as a whole.
pub const CANNOT_LISTEN: &str = "The station cannot listen on {address}: another program may be using it.";

/// The networks the administrator has turned on.
pub fn enabled(c: &Connection) -> rusqlite::Result<BTreeSet<String>> {
    c.prepare("SELECT network_id FROM networks_on ORDER BY network_id")?.query_map([], |r| r.get(0))?.collect()
}

/// Turn one network on or off; a row means on, and no row means nothing is opened for it.
pub fn store(c: &Connection, id: &str, on: bool) -> rusqlite::Result<()> {
    if on {
        c.execute("INSERT OR IGNORE INTO networks_on (network_id) VALUES (?1)", [id])?;
    } else {
        c.execute("DELETE FROM networks_on WHERE network_id = ?1", [id])?;
    }
    Ok(())
}

/// A serving task with the address it holds. Dropped, it ends with its task and says so: that is what frees the
/// address at once, whether the network was turned off or the driver does not want it any more.
struct Opened {
    id: String,
    address: SocketAddr,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl Drop for Opened {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
        eprintln!("network {}: no longer listening on {}", self.id, self.address);
    }
}

/// What one network that is on holds now.
#[derive(Default)]
struct Live {
    open: BTreeMap<SocketAddr, Opened>,
    /// The first address that could not be opened, if any.
    refused: Option<SocketAddr>,
    /// What `refused` named the last time that was said, so that it is not said again every turn.
    said: Option<SocketAddr>,
    /// The last reading of it from the driver, if there was one; its name and hints are kept while it is down.
    seen: Option<DriverNetwork>,
    state: Option<NetworkState>,
    urls: Vec<String>,
    by_settings: Vec<String>,
}

impl Live {
    fn told(&self, id: &str) -> Told {
        let seen = self.seen.as_ref();
        Told {
            network_id: id.to_owned(),
            // Its id stands for a name until the driver has named it once.
            title: seen.map(|n| n.title.clone()).unwrap_or_else(|| id.to_owned()),
            titles: seen.map(|n| n.titles.clone()).unwrap_or_default(),
            hint: seen.and_then(|n| n.hint.clone()),
            hints: seen.map(|n| n.hints.clone()).unwrap_or_default(),
            state: self.state.unwrap_or(NetworkState::Unknown),
            urls: self.urls.clone(),
            by_settings: self.by_settings.clone(),
            listen: self.open.keys().copied().collect(),
            refused: self.refused,
        }
    }
}

/// What `/me` and the pairing codes say of the networks; kept in an ordinary lock, so that it is read without await.
#[derive(Clone)]
pub struct Told {
    pub network_id: String,
    pub title: String,
    pub titles: verso_api::Titles,
    pub hint: Option<String>,
    pub hints: verso_api::Titles,
    pub state: NetworkState,
    pub urls: Vec<String>,
    /// The addresses of `--listen-https` that take this network in whatever the switch says, kept so that the answer
    /// to turning one off still shows them.
    pub by_settings: Vec<String>,
    pub listen: Vec<SocketAddr>,
    pub refused: Option<SocketAddr>,
}

/// The private networks: what is on, the addresses they are served on, and what the last reading said.
#[derive(Default)]
pub struct Networks {
    driver: Option<Arc<dyn Driver>>,
    /// The addresses of `--listen-https`: an address one of them covers is left to the server's own listener.
    listen: Vec<SocketAddr>,
    /// Made only when something is turned on.
    identity: std::sync::OnceLock<tls::Identity>,
    simulated: bool,
    /// By network; the changes go one at a time.
    live: tokio::sync::Mutex<BTreeMap<String, Live>>,
    /// One reading of the driver at a time; turning one off does not take it.
    reading: tokio::sync::Mutex<()>,
    told: std::sync::Mutex<Vec<Told>>,
    wake: Notify,
    /// The last reading failed: it is said once, not every turn.
    failed: AtomicBool,
}

impl Networks {
    pub fn new(driver: Arc<dyn Driver>, identity: Option<tls::Identity>, listen: Vec<SocketAddr>) -> Self {
        let this = Self { driver: Some(driver), listen, ..Default::default() };
        if let Some(identity) = identity {
            let _ = this.identity.set(identity);
        }
        this
    }

    /// For the mock: nothing is bound, and every wanted address counts as open.
    pub fn simulated(driver: Arc<dyn Driver>) -> Self {
        Self { driver: Some(driver), simulated: true, ..Default::default() }
    }

    /// The networks now and the addresses they are served on, without waiting for anything.
    pub(crate) fn snapshot(&self) -> Vec<Told> {
        self.told.lock().map(|told| told.clone()).unwrap_or_default()
    }

    /// The fingerprint the clients pin; `None` while nothing is on, so that no key was made.
    pub fn fingerprint(&self) -> Option<String> {
        self.identity.get().map(|identity| identity.fingerprint.clone())
    }

    /// The loop looks again now, for a network that was turned on or off.
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    /// Whether a driver is set up, and can therefore answer `networks`.
    pub fn has_driver(&self) -> bool {
        self.driver.is_some()
    }

    /// What the driver says of the networks; nothing is opened here.
    pub(crate) async fn read(&self) -> Result<Vec<DriverNetwork>, Failure> {
        let Some(driver) = &self.driver else { return Err(Failure::Unavailable) };
        let reply = station::call(driver.as_ref(), vec!["networks".into()], READING).await?;
        let reading: DriverNetworks = serde_json::from_slice(&reply.stdout)
            .map_err(|e| Failure::Failed(format!("the station driver printed no valid networks: {e}")))?;
        Ok(reading.networks)
    }

    /// The port the wanted addresses are bound on: that of the first address of the settings, else the usual one.
    fn port(&self) -> u16 {
        self.listen.first().map_or(8443, SocketAddr::port)
    }

    /// Whether an address of the settings already serves this one, on `port`.
    fn served(&self, port: u16, ip: &IpAddr) -> bool {
        self.listen.iter().any(|setting| setting.port() == port && covers(setting, *ip))
    }

    /// One turn: what was dropped and opened since the last one. Returns whether any network is on, and whether the
    /// loop must look again soon (an address refused, or the database unreadable).
    pub async fn apply(&self, app: &Arc<App>) -> (bool, bool) {
        let (any, failed) = self.close_off(app).await;
        // Nothing is closed on a database that cannot be read: what was said stands, and the turn comes soon.
        if failed {
            return (any, true);
        }
        if !any {
            return (false, false);
        }
        // Held over the reading and over what it changes, so that an older answer cannot win. `live` is not, so that
        // turning a network off never waits for the driver.
        let _reading = self.reading.lock().await;
        let read = match self.read().await {
            // Everything stays as it was: a driver that cannot be reached is no reason to close a network.
            Err(e) => {
                if !self.failed.swap(true, Ordering::Relaxed) {
                    eprintln!("networks: cannot read the networks: {e:?}");
                }
                return (true, true);
            }
            Ok(networks) => {
                self.failed.store(false, Ordering::Relaxed);
                networks
            }
        };
        let mut live = self.live.lock().await;
        // The administrator may have turned one off while the driver was asked.
        let Some(on) = self.on(app).await else { return (true, true) };
        live.retain(|id, _| on.contains(id));
        // Made here, so that it covers the whole turn — every address of every network — and not each one again.
        let deadline = tokio::time::Instant::now() + BIND_ALL;
        let mut soon = false;
        for (id, live) in live.iter_mut() {
            let read = read.iter().find(|n| n.network_id == *id);
            soon |= self.reconcile(app, live, id, read, deadline).await;
        }
        live.retain(|id, _| on.contains(id));
        self.publish(&live);
        (true, soon)
    }

    /// Drops what the networks that are no longer on hold and makes room for the ones that are, without asking the
    /// driver: what [`Networks::set`] does before it answers, so that turning one off takes effect at once however the
    /// driver is doing. `live` is held over the reading of the database, so a network turned on in between is not
    /// closed here. Returns whether any network is on, and whether the database could not be read.
    pub async fn close_off(&self, app: &Arc<App>) -> (bool, bool) {
        let mut live = self.live.lock().await;
        let Some(on) = self.on(app).await else { return (!live.is_empty(), true) };
        live.retain(|id, _| on.contains(id));
        for id in &on {
            live.entry(id.clone()).or_default();
        }
        // Always, also when nothing is on: a network turned off is not in the list any more, and that is how devices
        // learn to forget it.
        self.publish(&live);
        (!on.is_empty(), false)
    }

    /// The networks that are on, or `None` if the database cannot say.
    async fn on(&self, app: &Arc<App>) -> Option<BTreeSet<String>> {
        match app.db.call(|c| enabled(c)).await {
            Ok(on) => Some(on),
            Err(e) => {
                eprintln!("networks: cannot read which networks are on: {e}");
                None
            }
        }
    }

    /// Bring one network in line with the last reading: what to open, what to drop, what to tell. `None` — the driver
    /// does not name it any more. Returns whether its address is worth looking at again soon.
    async fn reconcile(
        &self,
        app: &Arc<App>,
        live: &mut Live,
        id: &str,
        read: Option<&DriverNetwork>,
        deadline: tokio::time::Instant,
    ) -> bool {
        live.refused = None;
        let (mut up, mut names, mut addresses) = (false, vec![], vec![]);
        match read {
            Some(network) => {
                live.seen = Some(network.clone());
                live.state = Some(network.state);
                up = network.state == NetworkState::Up;
                if up {
                    (names, addresses) = (valid_names(&network.names), valid_addresses(network));
                }
            }
            // Nothing is served, but the name of the last reading stays until it is named again.
            None => live.state = Some(NetworkState::Unknown),
        }
        let port = self.port();
        let wanted: Vec<SocketAddr> = if up {
            addresses.iter().filter(|ip| !self.served(port, ip)).map(|ip| SocketAddr::new(*ip, port)).collect()
        } else {
            vec![]
        };
        // What is dropped first frees its address at once, also for one that comes back a moment later.
        for address in live.open.keys().copied().collect::<Vec<_>>() {
            if !wanted.contains(&address) {
                live.open.remove(&address);
            }
        }
        for address in &wanted {
            if !live.open.contains_key(address) {
                self.open(app, live, id, *address, deadline).await;
            }
        }
        // Only what is open now, or one of the settings that serves it on this port, is told to the clients.
        let open: Vec<IpAddr> = live.open.keys().map(SocketAddr::ip).collect();
        let covered = addresses.iter().filter(|ip| self.served(port, ip)).copied();
        live.urls = urls(&names, &open.into_iter().chain(covered).collect::<Vec<_>>(), port);
        live.by_settings = settings_for(&addresses, &self.listen);
        live.said = live.refused;
        live.refused.is_some()
    }

    /// Open one address, or remember that it could not be. The others go on.
    async fn open(
        &self,
        app: &Arc<App>,
        live: &mut Live,
        id: &str,
        address: SocketAddr,
        deadline: tokio::time::Instant,
    ) {
        if self.simulated {
            live.open.insert(address, Opened { id: id.to_owned(), address, task: None });
            eprintln!("network {id}: listening on {address}");
            return;
        }
        let key = app.dirs.root.join("tls-key.pem");
        let identity = match self.identity.get() {
            Some(identity) => identity.clone(),
            None => match tls::Identity::own(&key) {
                Ok(identity) => {
                    let _ = self.identity.set(identity.clone());
                    identity
                }
                Err(e) => {
                    self.refuse(live, id, address, &format!("{e:#}"));
                    return;
                }
            },
        };
        loop {
            match tls::Listener::bind(address, &identity).await {
                Ok(listener) => {
                    let app = app.clone();
                    // Boxed, with its own type: the router of `App` and this loop are opaque to one another.
                    let task = tokio::spawn(Box::pin(async move {
                        tls::serve(listener, crate::http::network_router(app), tls::IDLE).await
                    }));
                    live.open.insert(address, Opened { id: id.to_owned(), address, task: Some(task) });
                    eprintln!("network {id}: listening on {address}");
                    return;
                }
                // Turned off and on again in a moment: the task that was aborted may still hold the port. The retries
                // of every address of every network share `deadline`, so a turn over several busy addresses is no
                // longer than that and not seconds.
                Err(e) => {
                    let left = deadline.saturating_duration_since(tokio::time::Instant::now());
                    if !in_use(&e) || left.is_zero() {
                        self.refuse(live, id, address, &format!("{e:#}"));
                        return;
                    }
                    tokio::time::sleep(left.min(Duration::from_millis(50))).await;
                }
            }
        }
    }

    fn refuse(&self, live: &mut Live, id: &str, address: SocketAddr, why: &str) {
        if live.refused.is_none() {
            live.refused = Some(address);
            // Only when it is another address than the one of the turn before.
            if live.said != Some(address) {
                eprintln!("network {id}: cannot listen on {address}: {why}");
            }
        }
    }

    /// Called with `live` locked, so that the snapshots cannot be stored out of order.
    fn publish(&self, live: &BTreeMap<String, Live>) {
        let told: Vec<Told> = live.iter().map(|(id, live)| live.told(id)).collect();
        if let Ok(mut now) = self.told.lock() {
            *now = told;
        }
    }
}

/// Whether the error says that the address is still held, in the chain anyhow keeps of it.
fn in_use(e: &anyhow::Error) -> bool {
    e.chain().filter_map(|c| c.downcast_ref::<std::io::Error>()).any(|e| e.kind() == ErrorKind::AddrInUse)
}

/// The addresses the driver named that may be served: not one of no use to a client, without duplicates and not too many.
fn valid_addresses(network: &DriverNetwork) -> Vec<IpAddr> {
    let mut out = vec![];
    for text in &network.addresses {
        let Ok(ip) = text.parse::<IpAddr>() else { continue };
        let useless = match ip {
            IpAddr::V4(v4) => v4.is_unspecified() || v4.is_loopback() || v4.is_multicast() || v4.is_broadcast(),
            IpAddr::V6(v6) => {
                v6.is_unspecified() || v6.is_loopback() || v6.is_multicast() || v6.is_unicast_link_local()
            }
        };
        if !useless && !out.contains(&ip) && out.len() < MAX_ADDRESSES {
            out.push(ip);
        }
    }
    out
}

/// The names the driver named that could be a host: without duplicates and not too many.
fn valid_names(names: &[String]) -> Vec<String> {
    let mut out = vec![];
    for name in names {
        if name_ok(name) && !out.contains(name) && out.len() < MAX_NAMES {
            out.push(name.clone());
        }
    }
    out
}

/// From one to 253 characters, in labels of one to 63 ASCII letters, digits and '-', joined by '.'.
fn name_ok(name: &str) -> bool {
    (1..=253).contains(&name.len())
        && !name.split('.').any(|label| {
            label.is_empty() || label.len() > 63 || !label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// Whether an address of the settings serves this one: the same address, or one that takes every address of its family.
/// The port is compared by the caller.
fn covers(setting: &SocketAddr, ip: IpAddr) -> bool {
    match (setting.ip(), ip) {
        (IpAddr::V4(a), IpAddr::V4(b)) => a == b || a.is_unspecified(),
        (IpAddr::V6(a), IpAddr::V6(b)) => a == b || a.is_unspecified(),
        // `[::]` serves IPv4 as well, so an IPv4 client of a private network is served by it.
        (IpAddr::V6(a), IpAddr::V4(_)) => a.is_unspecified(),
        (IpAddr::V4(_), IpAddr::V6(_)) => false,
    }
}

/// The addresses of the settings, `IP:port`, that take a connection to one of these addresses of a network whatever
/// the switch of that network says.
fn settings_for(addresses: &[IpAddr], settings: &[SocketAddr]) -> Vec<String> {
    settings
        .iter()
        .filter(|setting| addresses.iter().any(|ip| covers(setting, *ip)))
        .map(|setting| setting.to_string())
        .collect()
}

/// What a client is told to connect to: nothing while there is no reachable address, else every name, then one address.
fn urls(names: &[String], reachable: &[IpAddr], port: u16) -> Vec<String> {
    if reachable.is_empty() {
        return vec![];
    }
    let mut out: Vec<String> = names.iter().map(|name| verso_api::https_url(name, port)).collect();
    let host = reachable.iter().find(|ip| ip.is_ipv4()).or_else(|| reachable.first());
    if let Some(host) = host {
        out.push(verso_api::https_url(&host.to_string(), port));
    }
    out
}

/// Adds `value` unless the list holds it already.
fn add(list: &mut Vec<String>, value: String) {
    if !list.contains(&value) {
        list.push(value);
    }
}

/// How clients reach the server: `app.https`, and what the networks that are on add to it. With no HTTPS of the
/// server's own and a network up, an access of the key made for those networks; without a fingerprint — the mock,
/// which binds nothing — `app.https` is left as it is.
pub fn access(app: &App) -> Option<HttpsAccess> {
    let mut access = app.https.clone();
    let mut listen: Vec<String> = access.as_ref().map_or(vec![], |https| https.listen.clone());
    let mut urls: Vec<String> = access.as_ref().map_or(vec![], |https| https.urls.clone());
    for network in app.networks.snapshot() {
        for address in network.listen {
            add(&mut listen, address.to_string());
        }
        for url in network.urls {
            add(&mut urls, url);
        }
    }
    if access.is_none() && !urls.is_empty() {
        let fingerprint = app.networks.fingerprint()?;
        access = Some(HttpsAccess { listen, urls, fingerprint });
    } else if let Some(https) = &mut access {
        https.listen = listen;
        https.urls = urls;
    }
    access
}

/// Every address a client may reach the station by now: the ones of the settings and the URLs of the networks on.
pub fn addresses(app: &App) -> Vec<String> {
    let mut out = app.addresses.clone();
    for network in app.networks.snapshot() {
        for url in network.urls {
            add(&mut out, url);
        }
    }
    out
}

/// The networks a device may reach the station through, in the client's language.
pub fn reached_by(app: &App, prefers: &[String]) -> Vec<ReachedBy> {
    app.networks
        .snapshot()
        .into_iter()
        .map(|told| {
            let mut title = told.title;
            station::name_for(&mut title, &told.titles, prefers);
            let mut hint = told.hint;
            if let Some(text) = &mut hint {
                station::name_for(text, &told.hints, prefers);
            }
            ReachedBy { network_id: told.network_id, title, addresses: told.urls, hint }
        })
        .collect()
}

/// One network as the administrator sees it, in the client's language.
fn described(
    network: &DriverNetwork,
    told: Option<&Told>,
    on: bool,
    settings: &[SocketAddr],
    prefers: &[String],
) -> Network {
    let mut title = network.title.clone();
    station::name_for(&mut title, &network.titles, prefers);
    let mut detail = network.detail.clone();
    if let Some(text) = &mut detail {
        station::name_for(text, &network.details, prefers);
    }
    // The driver has nothing to say of an address it does not know it could not bind.
    let detail = detail.or_else(|| {
        told.and_then(|told| told.refused)
            .map(|address| i18n::tr(CANNOT_LISTEN, prefers).replace("{address}", &address.to_string()))
    });
    Network {
        network_id: network.network_id.clone(),
        title,
        enabled: on,
        state: network.state,
        detail,
        urls: told.map_or(vec![], |told| told.urls.clone()),
        by_settings: settings_for(&valid_addresses(network), settings),
    }
}

/// `GET /admin/networks`: every network of the driver, and what is on that it does not name any more.
pub async fn list(app: &App, prefers: &[String]) -> Result<NetworkList, Failure> {
    let on = app
        .db
        .call(|c| enabled(c))
        .await
        .map_err(|e| Failure::Failed(format!("cannot read which networks are on: {e}")))?;
    let known = app.networks.snapshot();
    if !app.networks.has_driver() && on.is_empty() {
        return Ok(NetworkList { networks: vec![] });
    }
    let read = app.networks.read().await?;
    let mut named: BTreeSet<String> = BTreeSet::new();
    let mut networks = vec![];
    for network in &read {
        named.insert(network.network_id.clone());
        let live = known.iter().find(|told| told.network_id == network.network_id);
        // What is open now is newer than what the last turn found: the loop looks again at once.
        if on.contains(&network.network_id) && live.is_some_and(|told| told.state != network.state) {
            app.networks.wake();
        }
        let on_it = on.contains(&network.network_id);
        networks.push(described(network, live, on_it, &app.networks.listen, prefers));
    }
    // What is on and the driver does not name: also right after the start, before the first turn has said anything.
    for id in on.iter().filter(|id| !named.contains(*id)) {
        let mut title = (*id).to_owned();
        let (mut urls, mut by_settings) = (vec![], vec![]);
        if let Some(told) = known.iter().find(|told| told.network_id == *id) {
            title = told.title.clone();
            station::name_for(&mut title, &told.titles, prefers);
            (urls, by_settings) = (told.urls.clone(), told.by_settings.clone());
        }
        networks.push(Network {
            network_id: (*id).to_owned(),
            title,
            enabled: true,
            state: NetworkState::Unknown,
            detail: None,
            urls,
            by_settings,
        });
    }
    Ok(NetworkList { networks })
}

/// The entry of [`list`] for one network.
async fn entry(app: &Arc<App>, id: &str, prefers: &[String]) -> Result<Network, Failure> {
    list(app, prefers)
        .await?
        .networks
        .into_iter()
        .find(|network| network.network_id == id)
        .ok_or_else(|| Failure::Unknown("unknown network ID".into()))
}

/// The row of one network, on its own task handle so that the ID outlives the caller's borrow.
async fn chosen(app: &App, id: &str, on: bool) -> Result<(), Failure> {
    let id = id.to_owned();
    app.db.call(move |c| store(c, &id, on)).await.map_err(|e| Failure::Failed(format!("cannot store the network: {e}")))
}

/// What is said of a network that is off now, from what was known of it before it was closed.
fn closed(told: Option<&Told>, id: &str, prefers: &[String]) -> Network {
    let mut title = told.map_or(id.to_owned(), |told| told.title.clone());
    if let Some(told) = told {
        station::name_for(&mut title, &told.titles, prefers);
    }
    Network {
        network_id: id.to_owned(),
        title,
        enabled: false,
        state: told.map_or(NetworkState::Unknown, |told| told.state),
        detail: None,
        urls: vec![],
        // What `--listen-https` still lets in is said exactly here, when the switch is off.
        by_settings: told.map_or(vec![], |told| told.by_settings.clone()),
    }
}

/// `PATCH /admin/networks/{id}`: one network on or off for the clients of the station.
pub async fn set(app: &Arc<App>, id: &str, turn_on: bool, prefers: &[String]) -> Result<Network, Failure> {
    // In a task of its own: axum drops the handler when the client leaves, and the choice would then be stored with
    // the address still open.
    let change = change(app.clone(), id.to_owned(), turn_on, prefers.to_vec());
    tokio::spawn(change).await.unwrap_or_else(|e| Err(Failure::Failed(e.to_string())))
}

/// The change itself: the row goes first, so that the loop opens nothing again.
async fn change(app: Arc<App>, id: String, turn_on: bool, prefers: Vec<String>) -> Result<Network, Failure> {
    let on = app
        .db
        .call(|c| enabled(c))
        .await
        .map_err(|e| Failure::Failed(format!("cannot read which networks are on: {e}")))?;
    if turn_on {
        let read = app.networks.read().await?;
        if !read.iter().any(|network| network.network_id == id) {
            return Err(Failure::Unknown("unknown network ID".into()));
        }
        chosen(&app, &id, true).await?;
        // One turn now, so that the answer carries the URLs or the address that was refused.
        app.networks.apply(&app).await;
        // With nothing on the loop waits for `wake` only; without this it sleeps for good and an address that goes
        // down afterwards is never dropped.
        app.networks.wake();
        eprintln!("network {id}: turned on");
        return entry(&app, &id, &prefers).await;
    }
    // What was known of it, taken before it is closed: it is gone from the snapshot the moment it is.
    let known = app.networks.snapshot().into_iter().find(|told| told.network_id == id);
    if !on.contains(&id) {
        // Not stored: already off, if the driver names it at all.
        let read = app.networks.read().await?;
        let Some(network) = read.iter().find(|network| network.network_id == id) else {
            return Err(Failure::Unknown("unknown network ID".into()));
        };
        return Ok(described(network, known.as_ref(), false, &app.networks.listen, &prefers));
    }
    chosen(&app, &id, false).await?;
    // Only what was opened is closed, and the driver is never asked: a hung one must not hold the answer.
    app.networks.close_off(&app).await;
    eprintln!("network {id}: turned off");
    Ok(closed(known.as_ref(), &id, &prefers))
}

/// How often the loop looks while something is on, and while an address is refused; `VERSO_NETWORK_TICK_MS` sets both.
fn tick(millis: u64) -> Duration {
    let set = std::env::var("VERSO_NETWORK_TICK_MS").ok().and_then(|v| v.parse().ok());
    Duration::from_millis(set.unwrap_or(millis))
}

/// The loop behind the networks. With nothing on every turn does nothing and waits for [`Networks::wake`], so that no
/// address is ever bound.
pub async fn run(app: Arc<App>) {
    loop {
        let (any, soon) = app.networks.apply(&app).await;
        if !any {
            app.networks.wake.notified().await;
            continue;
        }
        let every = if soon { 10_000 } else { 60_000 };
        tokio::select! {
            _ = tokio::time::sleep(tick(every)) => {}
            _ = app.networks.wake.notified() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::station::{Pending, Reply};
    use std::sync::{Mutex, MutexGuard};
    use tokio::time::timeout;

    /// What the fake driver prints next, and how many times it was asked.
    struct Answer {
        code: i32,
        stdout: Vec<u8>,
        /// Whether the reading waits for [`Fake::release`].
        hang: bool,
        calls: usize,
    }

    struct Shared {
        answer: Mutex<Answer>,
        gate: Notify,
    }

    /// A driver that prints what it was told to, counts its calls, and can be made to hang until [`Fake::release`].
    #[derive(Clone)]
    struct Fake(Arc<Shared>);

    impl Fake {
        fn new() -> Self {
            let answer = Answer { code: 0, stdout: b"{}".to_vec(), hang: false, calls: 0 };
            Self(Arc::new(Shared { answer: Mutex::new(answer), gate: Notify::new() }))
        }

        fn answer(&self) -> MutexGuard<'_, Answer> {
            self.0.answer.lock().unwrap_or_else(|e| e.into_inner())
        }

        /// The networks the next reading prints.
        fn say(&self, networks: Vec<DriverNetwork>) {
            let stdout = serde_json::to_vec(&DriverNetworks { networks }).unwrap();
            let mut answer = self.answer();
            answer.code = 0;
            answer.stdout = stdout;
            answer.hang = false;
        }

        /// The reading fails: exit code 1 and nothing to parse.
        fn fail(&self) {
            let mut answer = self.answer();
            answer.code = 1;
            answer.stdout = vec![];
        }

        /// The reading succeeds with no valid networks.
        fn garbage(&self) {
            let mut answer = self.answer();
            answer.code = 0;
            answer.stdout = b"not networks".to_vec();
        }

        fn hang(&self, hang: bool) {
            self.answer().hang = hang;
        }

        fn calls(&self) -> usize {
            self.answer().calls
        }

        /// Lets a hung reading answer.
        fn release(&self) {
            self.0.gate.notify_waiters();
        }
    }

    impl Default for Fake {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Driver for Fake {
        fn run(&self, _: Vec<String>) -> Pending {
            let shared = self.0.clone();
            Box::pin(async move {
                let (code, stdout, hang) = {
                    let mut answer = shared.answer.lock().unwrap_or_else(|e| e.into_inner());
                    answer.calls += 1;
                    (answer.code, answer.stdout.clone(), answer.hang)
                };
                if hang {
                    shared.gate.notified().await;
                }
                Ok(Reply { code, stdout, stderr: String::new() })
            })
        }
    }

    fn titles(ru: &str) -> verso_api::Titles {
        [("ru".to_owned(), ru.to_owned())].into_iter().collect()
    }

    fn network(id: &str, state: NetworkState, addresses: &[&str], names: &[&str]) -> DriverNetwork {
        DriverNetwork {
            network_id: id.into(),
            title: format!("{id} title"),
            titles: titles(&format!("{id} ru title")),
            state,
            detail: Some(format!("{id} detail")),
            details: titles(&format!("{id} ru detail")),
            addresses: addresses.iter().map(|a| (*a).to_owned()).collect(),
            names: names.iter().map(|n| (*n).to_owned()).collect(),
            hint: Some(format!("{id} hint")),
            hints: titles("ru hint"),
        }
    }

    /// One network up, with one address and one name of its own.
    fn up(id: &str) -> DriverNetwork {
        let mut network = network(id, NetworkState::Up, &["10.0.0.5"], &[]);
        network.names = vec![format!("{id}.tailnet.ts.net")];
        network
    }

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    /// A server of its own in a temporary directory, with these networks and no HTTPS of its own.
    async fn station(networks: Networks) -> (Arc<App>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let mut app =
            App::open(dir.path(), "t".into(), "a".into(), None, None, 0, crate::Engines::default()).await.unwrap();
        Arc::get_mut(&mut app).unwrap().networks = networks;
        (app, dir)
    }

    /// Every wait of these tests is bounded, so that a hung driver hangs the test and not the suite.
    async fn switch(app: &Arc<App>, id: &str, turn_on: bool) -> Network {
        timeout(Duration::from_secs(5), set(app, id, turn_on, &[])).await.expect("the switch did not end").unwrap()
    }

    async fn turn(app: &Arc<App>) -> (bool, bool) {
        timeout(Duration::from_secs(5), app.networks.apply(app)).await.expect("the turn did not end")
    }

    /// Waits, bounded, until the driver was asked `times` times.
    async fn called(driver: &Fake, times: usize) {
        for _ in 0..500 {
            if driver.calls() >= times {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the driver was asked {} times, not {times}", driver.calls());
    }

    #[tokio::test]
    async fn nothing_on_asks_no_driver() {
        let driver = Fake::new();
        let (app, _dir) = station(Networks::simulated(Arc::new(driver.clone()))).await;
        assert_eq!(turn(&app).await, (false, false));
        assert_eq!(driver.calls(), 0);
        assert!(reached_by(&app, &[]).is_empty());
        assert_eq!(addresses(&app), app.addresses.clone());
        assert!(access(&app).is_none());
    }

    #[tokio::test]
    async fn on_and_off() {
        let driver = Fake::new();
        driver.say(vec![up("tailnet")]);
        let (app, _dir) = station(Networks::simulated(Arc::new(driver.clone()))).await;
        let on = switch(&app, "tailnet", true).await;
        assert!(on.enabled);
        assert_eq!(on.state, NetworkState::Up);
        let urls = vec!["https://tailnet.tailnet.ts.net:8443".to_owned(), "https://10.0.0.5:8443".to_owned()];
        assert_eq!(on.urls, urls);
        assert_eq!(addresses(&app), [app.addresses.clone(), urls.clone()].concat());
        let reached = reached_by(&app, &[]);
        assert_eq!(reached.len(), 1);
        assert_eq!(reached[0].network_id, "tailnet");
        assert_eq!(reached[0].addresses, urls);
        // Turning one off never waits for the driver, hung or not.
        driver.hang(true);
        let before = driver.calls();
        let off = timeout(Duration::from_secs(1), switch(&app, "tailnet", false))
            .await
            .expect("turning one off waited for the driver");
        assert!(!off.enabled);
        assert!(off.urls.is_empty());
        assert!(reached_by(&app, &[]).is_empty());
        assert_eq!(driver.calls(), before, "turning one off asked the driver");
    }

    /// With nothing on the loop waits for [`Networks::wake`] only, so turning one on must rouse it: otherwise it never
    /// looks again and an address that goes down stays in what the clients are told. One switch on its own asks the
    /// driver three times — the reading that knows the ID, the turn, and the answer that is built — so the fourth is
    /// the loop's own, made without any `wake`.
    #[tokio::test]
    async fn turning_one_on_wakes_the_loop() {
        let driver = Fake::new();
        driver.say(vec![up("tailnet")]);
        let (app, _dir) = station(Networks::simulated(Arc::new(driver.clone()))).await;
        let looped = app.clone();
        let looped_task = tokio::spawn(async move { run(looped).await });
        assert!(switch(&app, "tailnet", true).await.enabled);
        called(&driver, 4).await;
        assert!(!app.networks.snapshot()[0].urls.is_empty());
        looped_task.abort();
    }

    #[tokio::test]
    async fn turned_off_during_a_reading_stays_closed() {
        let driver = Fake::new();
        driver.say(vec![up("tailnet")]);
        let (app, _dir) = station(Networks::simulated(Arc::new(driver.clone()))).await;
        switch(&app, "tailnet", true).await;
        driver.hang(true);
        let turn = app.clone();
        let reading = tokio::spawn(async move { turn.networks.apply(&turn).await });
        called(&driver, 2).await;
        assert!(!switch(&app, "tailnet", false).await.enabled);
        driver.release();
        timeout(Duration::from_secs(5), reading).await.expect("the turn never ended").unwrap();
        assert!(app.networks.snapshot().is_empty());
        assert!(reached_by(&app, &[]).is_empty());
    }

    #[tokio::test]
    async fn a_failed_reading_changes_nothing() {
        let driver = Fake::new();
        driver.say(vec![up("tailnet")]);
        let (app, _dir) = station(Networks::simulated(Arc::new(driver.clone()))).await;
        let on = switch(&app, "tailnet", true).await;
        driver.fail();
        assert_eq!(turn(&app).await, (true, true));
        assert_eq!(app.networks.snapshot()[0].urls, on.urls);
        driver.garbage();
        turn(&app).await;
        assert_eq!(app.networks.snapshot()[0].urls, on.urls);
        driver.say(vec![network("tailnet", NetworkState::Down, &[], &[])]);
        turn(&app).await;
        assert!(app.networks.snapshot()[0].urls.is_empty());
        let reached = reached_by(&app, &[]);
        assert_eq!(reached.len(), 1, "an entry stays while the network is on");
        assert_eq!(reached[0].network_id, "tailnet");
        assert_eq!(reached[0].hint.as_deref(), Some("tailnet hint"));
    }

    #[tokio::test]
    async fn not_named_any_more() {
        let driver = Fake::new();
        driver.say(vec![up("tailnet")]);
        let (app, _dir) = station(Networks::simulated(Arc::new(driver.clone()))).await;
        switch(&app, "tailnet", true).await;
        driver.say(vec![]);
        turn(&app).await;
        let listed = list(&app, &[]).await.unwrap().networks;
        assert_eq!(listed.len(), 1);
        assert!(listed[0].enabled);
        assert_eq!(listed[0].state, NetworkState::Unknown);
        assert_eq!(listed[0].title, "tailnet title");
        assert!(!switch(&app, "tailnet", false).await.enabled);
    }

    #[tokio::test]
    async fn unknown_id() {
        let driver = Fake::new();
        driver.say(vec![up("tailnet")]);
        let (app, _dir) = station(Networks::simulated(Arc::new(driver.clone()))).await;
        for turn_on in [true, false] {
            let answer =
                timeout(Duration::from_secs(5), set(&app, "other", turn_on, &[])).await.expect("it never ended");
            assert!(matches!(answer, Err(Failure::Unknown(_))), "{answer:?}");
        }
        assert!(app.db.call(|c| enabled(c)).await.unwrap().is_empty());
        assert!(app.networks.snapshot().is_empty());
    }

    #[tokio::test]
    async fn the_choice_is_kept() {
        let driver = Fake::new();
        driver.say(vec![up("tailnet")]);
        let dir = {
            let (app, dir) = station(Networks::simulated(Arc::new(driver.clone()))).await;
            switch(&app, "tailnet", true).await;
            dir
        };
        let app =
            App::open(dir.path(), "t".into(), "a".into(), None, None, 0, crate::Engines::default()).await.unwrap();
        assert!(app.db.call(|c| enabled(c)).await.unwrap().contains("tailnet"));
    }

    #[tokio::test]
    async fn the_texts_follow_the_client() {
        let driver = Fake::new();
        driver.say(vec![up("tailnet")]);
        let (app, _dir) = station(Networks::simulated(Arc::new(driver.clone()))).await;
        let ru = ["ru".to_owned()];
        let on = timeout(Duration::from_secs(5), set(&app, "tailnet", true, &ru)).await.unwrap().unwrap();
        assert_eq!(on.title, "tailnet ru title");
        assert_eq!(on.detail.as_deref(), Some("tailnet ru detail"));
        let reached = reached_by(&app, &ru);
        assert_eq!(reached[0].title, "tailnet ru title");
        assert_eq!(reached[0].hint.as_deref(), Some("ru hint"));
        let english = reached_by(&app, &[]);
        assert_eq!(english[0].title, "tailnet title");
        assert_eq!(english[0].hint.as_deref(), Some("tailnet hint"));
        assert_eq!(list(&app, &ru).await.unwrap().networks[0].detail.as_deref(), Some("tailnet ru detail"));
    }

    #[test]
    fn addresses_and_names_are_checked() {
        let only = |addresses: &[&str]| valid_addresses(&network("n", NetworkState::Up, addresses, &[]));
        assert!(only(&["nonsense", "", " "]).is_empty());
        let useless = ["127.0.0.1", "::1", "0.0.0.0", "224.0.0.1", "255.255.255.255", "fe80::1", "ff02::1"];
        assert!(only(&useless).is_empty());
        let many: Vec<String> = (1..=10).map(|i| format!("10.0.0.{i}")).collect();
        let texts: Vec<&str> = many.iter().map(String::as_str).collect();
        assert_eq!(only(&texts).len(), MAX_ADDRESSES, "not more than the most");
        assert_eq!(only(&["10.0.0.1", "10.0.0.1", "10.0.0.2"]), vec![ip("10.0.0.1"), ip("10.0.0.2")]);
        assert!(valid_names(&[]).is_empty());
        let long = "a".repeat(64);
        for bad in ["a b", "x..y", long.as_str(), "example.com.", "a..", "x_y"] {
            assert!(valid_names(&[bad.to_owned()]).is_empty(), "{bad}");
        }
        let many: Vec<String> = (b'a'..b'f').map(|c| format!("host{c}")).collect();
        assert_eq!(valid_names(&many).len(), MAX_NAMES);
        assert_eq!(valid_names(&["a.host".to_owned(), "a.host".to_owned()]), vec!["a.host".to_owned()]);
    }

    #[test]
    fn covers_and_urls() {
        let at = |text: &str| format!("{text}:9443").parse::<SocketAddr>().unwrap();
        assert!(covers(&at("10.0.0.5"), ip("10.0.0.5")));
        assert!(!covers(&at("10.0.0.5"), ip("10.0.0.6")));
        assert!(covers(&at("0.0.0.0"), ip("10.0.0.5")));
        assert!(covers(&at("[::]"), ip("10.0.0.5")));
        assert!(covers(&at("[::]"), ip("fd00::5")));
        assert!(covers(&at("[fd00::5]"), ip("fd00::5")));
        assert!(!covers(&at("0.0.0.0"), ip("fd00::5")));
        assert!(urls(&[], &[], 8443).is_empty());
        assert!(urls(&["pc.local".to_owned()], &[], 8443).is_empty(), "nothing reachable, nothing to say");
        assert_eq!(
            urls(&["pc.local".to_owned()], &[ip("fd00::5")], 8443),
            vec!["https://pc.local:8443".to_owned(), "https://[fd00::5]:8443".to_owned()]
        );
    }

    #[tokio::test]
    async fn the_settings_addresses_are_named() {
        let driver = Fake::new();
        driver.say(vec![up("tailnet")]);
        let mut networks = Networks::simulated(Arc::new(driver.clone()));
        networks.listen = vec!["[::]:9443".parse().unwrap()];
        let (app, _dir) = station(networks).await;
        let on = switch(&app, "tailnet", true).await;
        assert_eq!(on.by_settings, vec!["[::]:9443".to_owned()]);
        assert_eq!(on.urls, vec!["https://tailnet.tailnet.ts.net:9443".to_owned(), "https://10.0.0.5:9443".to_owned()]);
        // The address of the settings serves it, so the network opens nothing of its own.
        assert!(app.networks.snapshot()[0].listen.is_empty());
        assert_eq!(list(&app, &[]).await.unwrap().networks[0].by_settings, vec!["[::]:9443".to_owned()]);
        assert_eq!(switch(&app, "tailnet", false).await.by_settings, vec!["[::]:9443".to_owned()]);
    }
}

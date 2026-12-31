//! Private networks of the station, the first of them Tailscale: what `verso-station-driver networks` prints for the
//! server, one `DriverNetworks` as JSON. Everything about Tailscale stays here; the server knows only the general
//! notion of a network (`NetworkState`, `DriverNetwork` in verso-api).
//!
//! Nothing is changed and no root is asked: only `tailscale status --json --peers=false` is read.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::str::FromStr;
use std::time::Duration;

use serde::Deserialize;
use verso_api::{DriverNetwork, DriverNetworks, NetworkState, Titles};

use crate::{Fail, find_program, run};

/// How the server and the clients name this network: there is one private network here, and it is Tailscale.
const NETWORK_ID: &str = "tailscale";
const TITLE: &str = "Tailscale";
/// What a device needs in order to reach the station through this network; clients show it when no address answers.
const HINT: &str = "Outside the home network the station answers through Tailscale. Turn on Tailscale on this device.";
/// What is wrong and what to do on the station; the other languages are in `i18n/station-driver`.
const NOT_INSTALLED: &str = "Tailscale is not installed on the station.";
const TURNED_OFF: &str = "Tailscale is turned off on the station. To turn it on, run: tailscale up";
const NO_ANSWER: &str = "The Tailscale service does not answer on the station.";
const NEEDS_LOGIN: &str = "The station is not signed in to Tailscale. To sign in, run: sudo tailscale up";
const NEEDS_AUTH: &str = "The station waits for approval in the Tailscale admin console.";
const STARTING: &str = "Tailscale is starting on the station.";
const NO_ADDRESS: &str = "Tailscale has not given the station an address yet.";
/// `{date}` is put in after the lookup: the date itself is not translated.
const EXPIRING: &str = "The station's Tailscale key expires on {date}, and then it leaves the network. Renew the key \
                        or turn off key expiry in the Tailscale admin console.";
/// How long Tailscale is given to answer: the question is of its own service on this machine.
const STATUS_TIMEOUT: Duration = Duration::from_secs(5);
/// A key that ends within this many days, or has already, is worth a word to the owner.
const EXPIRY_DAYS: i64 = 14;
/// The texts above in other languages, `English text -> translation`, with the language codes of the server.
const RU: &str = include_str!("../../../i18n/station-driver/ru.json");
const ZH: &str = include_str!("../../../i18n/station-driver/zh-CN.json");

/// `verso-station-driver networks`: the networks of this machine as JSON. It never fails: a station that cannot
/// answer this must not lose the rest of its report.
pub fn command() -> Result<String, Fail> {
    let network = match program() {
        // no program anywhere: as much is known of the network as of one that is not installed at all
        None => one(NetworkState::Missing, Some(NOT_INSTALLED)),
        Some(program) => {
            let argv: Vec<String> = std::iter::once(program.display().to_string())
                .chain(["status", "--json", "--peers=false"].map(str::to_owned))
                .collect();
            // both streams together: a warning of the CLI is neither an answer nor a failure
            let text = run(&argv, &BTreeMap::new(), STATUS_TIMEOUT).text;
            network_of(&text, jiff::Timestamp::now())
        }
    };
    let report = DriverNetworks { networks: vec![network] };
    Ok(serde_json::to_string(&report).expect("the networks serialize"))
}

/// The Tailscale program: in the PATH, and on macOS in the app as well. `find_program` takes an absolute path as it
/// is, and looks the name up in the PATH.
fn program() -> Option<PathBuf> {
    find_program("tailscale").or_else(|| {
        if cfg!(target_os = "macos") {
            find_program("/Applications/Tailscale.app/Contents/MacOS/Tailscale")
        } else {
            None
        }
    })
}

/// The network as of `now`, from what `tailscale status` printed — a pure function of the two, so the tests need no
/// program. No JSON at all means no answer: no program, a refusal, a timeout, or a service that is not up.
fn network_of(text: &str, now: jiff::Timestamp) -> DriverNetwork {
    let Some(status) = status_of(text) else {
        return one(NetworkState::Down, Some(NO_ANSWER));
    };
    match status.backend_state.as_deref() {
        Some("Running") => up(&status, now),
        Some("Stopped") => one(NetworkState::Down, Some(TURNED_OFF)),
        Some("NeedsLogin") => one(NetworkState::SignedOut, Some(NEEDS_LOGIN)),
        Some("NeedsMachineAuth") => one(NetworkState::SignedOut, Some(NEEDS_AUTH)),
        Some("Starting") | Some("NoState") => one(NetworkState::Down, Some(STARTING)),
        // a state of a newer Tailscale: it is shown as it is, with no word of the driver's own
        _ => one(NetworkState::Unknown, None),
    }
}

/// Tailscale is running. Without an address of its own the station is in the network only in name; then a key that
/// ends soon is warned of, so that the owner renews it before the station leaves.
fn up(status: &Status, now: jiff::Timestamp) -> DriverNetwork {
    let addresses: Vec<String> = status
        .tailscale_ips
        .iter()
        .flatten()
        .flatten()
        .filter_map(|text| text.parse::<IpAddr>().ok())
        .map(|ip| ip.to_string())
        .collect();
    if addresses.is_empty() {
        return one(NetworkState::Down, Some(NO_ADDRESS));
    }
    let mut network = one(NetworkState::Up, None);
    network.names = names_of(status);
    network.addresses = addresses;
    if let Some((detail, details)) = expiry(status.self_device.as_ref().and_then(|s| s.key_expiry.as_deref()), now) {
        network.detail = Some(detail);
        network.details = details;
    }
    network
}

/// The name the devices of the tailnet find the station by, when MagicDNS is on. Tailscale writes it with a dot at
/// the end, which is no part of it.
fn names_of(status: &Status) -> Vec<String> {
    let magic = status.current_tailnet.as_ref().and_then(|t| t.magic_dns_enabled) == Some(true);
    let name = status.self_device.as_ref().and_then(|s| s.dns_name.as_deref()).unwrap_or("");
    let name = name.strip_suffix('.').unwrap_or(name);
    if magic && !name.is_empty() { vec![name.to_owned()] } else { vec![] }
}

/// A warning when the key of the station ends within `EXPIRY_DAYS` days or has already; a date that does not parse,
/// or no date at all, says nothing.
fn expiry(key_expiry: Option<&str>, now: jiff::Timestamp) -> Option<(String, Titles)> {
    let at = jiff::Timestamp::from_str(key_expiry?).ok()?;
    if at.as_second() - now.as_second() > EXPIRY_DAYS * 24 * 60 * 60 {
        return None;
    }
    // the date is put in after the lookup, into the English text and into every translation of it
    let date = date_of(at);
    let put = |text: &str| text.replace("{date}", &date);
    let mut details = translated(EXPIRING);
    for text in details.values_mut() {
        *text = put(text);
    }
    Some((put(EXPIRING), details))
}

/// `YYYY-MM-DD` of a moment in UTC, as Tailscale writes a key expiry too.
fn date_of(at: jiff::Timestamp) -> String {
    let stamp = at.to_string();
    stamp.split(['T', 't']).next().unwrap_or(&stamp).to_owned()
}

/// A network in `state`: `text` is what to tell the owner, `None` — nothing to tell. Addresses belong to a network
/// that is up, so they are empty here.
fn one(state: NetworkState, text: Option<&str>) -> DriverNetwork {
    let detail = text.map(str::to_owned);
    let details = text.map(translated).unwrap_or_default();
    DriverNetwork {
        network_id: NETWORK_ID.to_owned(),
        title: TITLE.to_owned(),
        titles: Titles::new(),
        state,
        detail,
        details,
        addresses: vec![],
        names: vec![],
        hint: Some(HINT.to_owned()),
        hints: translated(HINT),
    }
}

/// The same text in the languages the driver knows, by the codes the server uses.
fn translated(english: &str) -> Titles {
    [("ru", RU), ("zh", ZH)]
        .into_iter()
        .filter_map(|(code, json)| {
            let map: BTreeMap<String, String> = serde_json::from_str(json).expect("the texts are a JSON map");
            Some((code.to_owned(), map.get(english)?.clone()))
        })
        .collect()
}

/// What of `tailscale status --json` the driver reads. Every field is optional, the lists and the objects may be
/// `null`, and the fields of a newer Tailscale are ignored.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Status {
    #[serde(rename = "BackendState")]
    backend_state: Option<String>,
    #[serde(rename = "TailscaleIPs")]
    tailscale_ips: Option<Vec<Option<String>>>,
    #[serde(rename = "Self")]
    self_device: Option<Device>,
    #[serde(rename = "CurrentTailnet")]
    current_tailnet: Option<Tailnet>,
}

/// This computer as Tailscale knows it.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Device {
    #[serde(rename = "DNSName")]
    dns_name: Option<String>,
    #[serde(rename = "KeyExpiry")]
    key_expiry: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Tailnet {
    #[serde(rename = "MagicDNSEnabled")]
    magic_dns_enabled: Option<bool>,
}

/// The answer of the CLI. `run` takes stdout and stderr together and Tailscale may warn on stderr, so the JSON is
/// read from the first line that starts with `{`; what follows the one value is of no matter — the lines after the
/// answer, or the fields of a newer Tailscale.
fn status_of(text: &str) -> Option<Status> {
    let lines: Vec<&str> = text.lines().collect();
    let from = lines.iter().position(|line| line.starts_with('{'))?;
    let rest = lines[from..].join("\n");
    serde_json::Deserializer::from_str(&rest).into_iter::<Status>().next().and_then(|one| one.ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::collections::BTreeSet;

    /// The clock the networks are read by.
    fn now() -> jiff::Timestamp {
        jiff::Timestamp::from_str("2026-03-01T12:00:00Z").unwrap()
    }

    /// What `tailscale status --json` prints as it is: several lines, the fields of a newer Tailscale that the
    /// driver does not read, and the warnings of the CLI before and after it, both streams together.
    const REAL: &str = r#"a warning before
{
  "BackendState": "Running",
  "Self": {
    "DNSName": "pc.tailnet.ts.net.",
    "ID": 1234567,
    "KeyExpiry": "2026-03-10T00:00:00Z"
  },
  "TailscaleIPs": ["100.64.0.7", "fd7a:112c:a5f9::7"],
  "CurrentTailnet": { "MagicDNSEnabled": true, "Name": "tailnet.ts.net" },
  "Health": [
    "tailnet is in good shape"
  ],
  "Newer": { "x": 1 }
}
a warning after"#;

    /// What `tailscale status --json` says of this machine, as one line.
    fn status(ips: Value, expiry: Value, magic: Value) -> String {
        json!({
            "BackendState": "Running",
            "TailscaleIPs": ips,
            "Self": { "DNSName": "pc.tailnet.ts.net.", "KeyExpiry": expiry },
            "CurrentTailnet": { "MagicDNSEnabled": magic },
        })
        .to_string()
    }

    /// Every text the driver can print, which is what the translation files hold.
    fn every_text() -> BTreeSet<String> {
        [HINT, NOT_INSTALLED, TURNED_OFF, NO_ANSWER, NEEDS_LOGIN, NEEDS_AUTH, STARTING, NO_ADDRESS, EXPIRING]
            .into_iter()
            .map(str::to_owned)
            .collect()
    }

    /// One translation file as the driver reads it.
    fn file(code: &str) -> BTreeMap<String, String> {
        let text = if code == "ru" { RU } else { ZH };
        serde_json::from_str(text).expect("the texts are a JSON map")
    }

    #[test]
    fn every_state_of_tailscale_is_read() {
        let of = |backend: &str| {
            network_of(&json!({ "BackendState": backend, "TailscaleIPs": ["100.64.0.1"] }).to_string(), now())
        };
        assert_eq!(of("Running").state, NetworkState::Up);
        assert_eq!(of("Stopped").state, NetworkState::Down);
        assert_eq!(of("NeedsLogin").state, NetworkState::SignedOut);
        assert_eq!(of("NeedsMachineAuth").state, NetworkState::SignedOut);
        assert_eq!(of("Starting").state, NetworkState::Down);
        assert_eq!(of("NoState").state, NetworkState::Down);
        assert_eq!(of("SomethingNew").state, NetworkState::Unknown);
        let (stopped, unknown, up) = (of("Stopped"), of("SomethingNew"), of("Running"));
        assert_eq!(stopped.detail.as_deref(), Some(TURNED_OFF));
        assert_eq!(of("Starting").detail.as_deref(), Some(STARTING));
        assert!(unknown.detail.is_none(), "a state with no text of its own says nothing");
        assert!(unknown.titles.is_empty());
        assert_eq!(up.addresses, ["100.64.0.1"]);
        assert_eq!(up.names, Vec::<String>::new(), "no MagicDNS here, so no name");
        assert_eq!(up.hint.as_deref(), Some(HINT));
        assert_eq!(up.hints.len(), 2);
    }

    #[test]
    fn no_answer_at_all_is_not_an_answer() {
        for text in ["", "garbage", "tailscale: permission denied", "{ broken", r#"{"BackendState": 3}"#] {
            let network = network_of(text, now());
            assert_eq!(network.state, NetworkState::Down, "{text}");
            assert_eq!(network.detail.as_deref(), Some(NO_ANSWER), "{text}");
        }
    }

    #[test]
    fn the_answer_of_the_cli_is_read_as_it_prints_it() {
        let network = network_of(REAL, now());
        assert_eq!(network.state, NetworkState::Up);
        assert_eq!(network.addresses, ["100.64.0.7", "fd7a:112c:a5f9::7"]);
        assert_eq!(network.names, ["pc.tailnet.ts.net"]);
        assert!(network.detail.unwrap_or_default().contains("2026-03-10"), "the key ends soon");
    }

    #[test]
    fn the_json_is_taken_among_the_lines_of_the_cli() {
        let answer = status(json!(["100.64.0.7"]), json!(null), json!(true));
        let text = format!("a warning before\n{answer}\nand one after\n");
        let network = network_of(&text, now());
        assert_eq!(network.state, NetworkState::Up);
        assert_eq!(network.addresses, ["100.64.0.7"]);
        assert_eq!(network.names, ["pc.tailnet.ts.net"], "the dot at the end is not part of the name");
        assert!(network.detail.is_none(), "all is well");
    }

    #[test]
    fn null_and_unknown_fields_are_read_as_what_is_not_known() {
        let text = "{\"BackendState\": \"Running\", \"TailscaleIPs\": null, \"Self\": null, \
                    \"CurrentTailnet\": null, \"Newer\": {\"x\": 1}}";
        let network = network_of(text, now());
        assert_eq!(network.state, NetworkState::Down, "no address, so not in the network yet");
        assert_eq!(network.detail.as_deref(), Some(NO_ADDRESS));
        // an IPv4 and an IPv6 address, and a line that is no address at all
        let ips = json!(["100.64.0.2", "fd7a:112c:a5f9::1", "not an address"]);
        let network = network_of(&status(ips, json!(null), json!(false)), now());
        assert_eq!(network.addresses, ["100.64.0.2", "fd7a:112c:a5f9::1"]);
        assert!(network.names.is_empty(), "MagicDNS is off");
        assert!(network.detail.is_none(), "no key expiry, so nothing to warn of");
    }

    #[test]
    fn a_key_that_ends_soon_is_warned_of() {
        let detail = |expiry: Value| network_of(&status(json!(["100.64.0.1"]), expiry, json!(false)), now()).detail;
        assert!(detail(json!("2027-03-01T00:00:00Z")).is_none(), "far away");
        let near = detail(json!("2026-03-10T00:00:00Z")).unwrap_or_default();
        assert!(near.contains("2026-03-10"), "{near}");
        assert!(near.starts_with(EXPIRING.split('{').next().unwrap()), "{near}");
        let past = detail(json!("2026-01-01T00:00:00Z")).unwrap_or_default();
        assert!(past.contains("2026-01-01"), "{past}");
        // a date that does not parse says nothing
        assert!(detail(json!("never")).is_none());
    }

    #[test]
    fn the_date_is_put_into_every_translation() {
        let ips = json!(["100.64.0.1"]);
        let network = network_of(&status(ips, json!("2026-03-10T00:00:00Z"), json!(true)), now());
        assert_eq!(network.details.len(), 2);
        for (code, text) in &network.details {
            let texts = file(code);
            let english = texts.get(EXPIRING).unwrap_or_else(|| panic!("{code} has no text"));
            assert_eq!(text, &english.replace("{date}", "2026-03-10"), "{code}");
            assert!(!text.contains('{'), "{code}");
        }
        let hints = network.hints.len();
        assert_eq!(hints, 2, "the hint is there whatever the state");
    }

    #[test]
    fn the_translation_files_hold_exactly_the_texts_of_the_driver() {
        for code in ["ru", "zh"] {
            let keys: BTreeSet<String> = file(code).keys().cloned().collect();
            assert_eq!(keys, every_text(), "{code}");
        }
    }

    #[test]
    fn a_station_without_tailscale_is_missing_and_still_has_the_hint() {
        let network = one(NetworkState::Missing, Some(NOT_INSTALLED));
        assert_eq!(network.network_id, NETWORK_ID);
        assert_eq!(network.title, TITLE);
        assert_eq!(network.detail.as_deref(), Some(NOT_INSTALLED));
        assert_eq!(network.details.len(), 2);
        assert_eq!(network.addresses, Vec::<String>::new());
        assert_eq!(network.hint.as_deref(), Some(HINT));
    }
}

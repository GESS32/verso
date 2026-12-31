//! Types of the public `/api/v1` contract, shared by the server and the CLI (docs/architecture.md).
//! Clients ignore unknown fields and read an unknown state as `Unknown`.

pub mod manifest;
pub mod permissions;
pub mod signature;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// What a model is told of a file field, after the field's own words. The stdio bridge `verso mcp` takes a path on the
/// user's computer instead of an upload, so it looks for this text to say so.
pub const MODEL_FILE_NOTE: &str = "A file for the tool: exactly one of \"artifact_id\", the id of a file an earlier \
                                   tool result made, or \"upload_id\" of a file you uploaded.";
/// The tool that `verso mcp` adds to those of the station: no package takes its name.
pub const BRIDGE_SAVE_FILE: &str = "save_file";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Capabilities {
    pub server_version: String,
    pub api_version: String,
    pub features: Vec<String>,
    pub limits: Limits,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Limits {
    pub max_upload_bytes: u64,
    pub upload_ttl_seconds: u64,
    #[serde(default)]
    pub max_batch_items: u64,
    /// Bytes uploads may still take before the server refuses them with storage_full; absent if unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload_space_bytes: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Status {
    pub server_version: String,
    pub updated_at: String,
    pub runs: RunCounts,
    /// Another version of the station is installed: queued runs wait until the running ones are over and the station
    /// restarts.
    #[serde(default)]
    pub restart_pending: bool,
    /// It does not restart by itself: nobody would start it again, or another program runs inside its service. Until
    /// somebody restarts it, the queue stands.
    #[serde(default)]
    pub restart_by_hand: bool,
    /// A newer release of the station. The station looks once a day and installs nothing: the package manager does.
    /// `null` — none, not looked yet, or the administrator turned the check off.
    #[serde(default)]
    pub update_available: Option<NewVersion>,
    /// The update started with `POST /station/update`: it runs, has failed, or, with neither, is installed; then
    /// `restart_pending` comes on in a few seconds. The station forgets it when it restarts: `null` with the same
    /// `server_version` as before means that how it ended is not known.
    #[serde(default)]
    pub update: Option<StationUpdate>,
}

/// How the installation of a new version of the station goes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct StationUpdate {
    pub running: bool,
    /// Why the last one failed, in the words of the package manager.
    #[serde(default)]
    pub error: Option<String>,
}

/// A release newer than the running version.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct NewVersion {
    pub version: String,
    /// The page of the release: what is new and how to get it.
    pub url: String,
    /// What installs it on the station: `apt` — `apt-get install --only-upgrade verso-station` there, as an
    /// administrator. `null` — by hand, from the page. More values may come.
    #[serde(default)]
    pub package_manager: Option<String>,
    /// The station can install it by itself: `POST /station/update`. The administrator turns that on once.
    #[serde(default)]
    pub one_step: bool,
}

/// Load of the server machine: `GET /stats` once, `GET /stats/stream` as server-sent events. The field names are
/// stable. Bytes, percent, °C and watts; `null` where the machine has no such sensor.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(default)]
pub struct ServerStats {
    pub sampled_at: String,
    pub vram: Option<u64>,
    pub vram_total: Option<u64>,
    pub gpu_busy: Option<u8>,
    pub ram: Option<u64>,
    pub ram_total: Option<u64>,
    pub swap: Option<u64>,
    pub swap_total: Option<u64>,
    pub cpu: Option<u8>,
    pub cpu_temp: Option<f64>,
    pub gpu_temp: Option<f64>,
    /// GPU junction (hotspot) temperature; NVIDIA does not tell it.
    pub gpu_hot: Option<f64>,
    pub cpu_w: Option<f64>,
    pub gpu_w: Option<f64>,
    /// CPU and GPU together; `null` when the power of either is unknown.
    pub watts: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RunCounts {
    pub queued: u64,
    pub running: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Tool {
    pub tool_id: String,
    pub version: String,
    pub title: String,
    pub summary: String,
    pub available: bool,
    /// The technical reason, for whoever sets the station up.
    #[serde(default)]
    pub unavailable_reason: Option<String>,
    /// The reason in one sentence, in the client's language.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_summary: Option<String>,
    pub input_schema: Value,
    pub output_schema: Value,
    /// The station engine (`engine_id` in `/station`) the tool needs; a run of it may wait for the engine to start or
    /// for consent to switch engines (`engine_switch_needed`). Absent when the tool needs no engine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ToolList {
    pub tools: Vec<Tool>,
}

/// A device with its own access token.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Device {
    pub device_id: String,
    pub name: String,
    /// See `permissions::Permission`.
    pub permissions: Vec<String>,
    /// The role whose permissions these are exactly; absent for a set of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<permissions::Role>,
    pub created_at: String,
    /// Accurate to a minute.
    pub last_used_at: Option<String>,
    /// The device that added this one, itself or with its pairing code; revoking it revokes this one too. Absent when
    /// it was added with a token of the station, when that is not known, and once the other device is gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_by: Option<String>,
}

/// `DELETE /api/v1/admin/devices/{device_id}`: the device and those that went with it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RevokedDevice {
    #[serde(flatten)]
    pub device: Device,
    /// The devices it had added, and those they had added in turn: revoked with it.
    #[serde(default)]
    pub also_revoked: Vec<Device>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct DeviceList {
    pub devices: Vec<Device>,
    pub roles: Vec<RoleInfo>,
}

/// A role a new device can be given, put into words for the person who chooses.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RoleInfo {
    pub role: permissions::Role,
    /// The name and what the device may do, in the client's language.
    pub title: String,
    pub summary: String,
    /// False when the caller lacks some of its permissions: adding a device with this role answers `403`.
    pub grantable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct CreateDevice {
    pub name: String,
    /// The starting set; `client` unless `permissions` is given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<permissions::Role>,
    /// Exactly these permissions instead of a role.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<Vec<String>>,
}

/// `PATCH /api/v1/admin/devices/{device_id}`: the new full set, it works from the next request.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UpdateDevice {
    pub permissions: Vec<String>,
}

/// `GET /api/v1/me`: who the token belongs to and what it may do, so a client hides the rest.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Me {
    /// Absent for the tokens in the server's files.
    pub device: Option<Device>,
    pub permissions: Vec<String>,
    /// How devices reach the server now (`HttpsAccess::urls`), so that a paired device learns an address added
    /// after its pairing. A client only adds them to its own list: the pinned key keeps a wrong address harmless.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub addresses: Vec<String>,
    /// Private networks turned on at the station. An entry stays while the network is on, also when it is down for a
    /// while, and then its addresses may be empty; a client forgets the addresses it learned from a network that is
    /// not in the list any more. Absent — an older server: nothing is known and nothing is forgotten.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub networks: Option<Vec<ReachedBy>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct CreatedDevice {
    #[serde(flatten)]
    pub device: Device,
    /// Shown only once: the server keeps a hash.
    pub token: String,
    /// How to connect over the network, if it is enabled.
    pub https: Option<HttpsAccess>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct HttpsAccess {
    /// Addresses the server listens on; one can be unspecified, such as `0.0.0.0:8443`.
    pub listen: Vec<String>,
    /// How clients reach the server, such as at home and in a tailnet: its `--address` names, or else the listening
    /// addresses that are not unspecified. A client tries them all.
    pub urls: Vec<String>,
    /// Fingerprint of the server's public key, see `fingerprint`.
    pub fingerprint: String,
}

/// What a driver prints for `networks`: the private networks this machine is in. The names, addresses and hints are
/// the driver's own; the server resolves them for the language of the requester and never passes the maps on, so
/// these stay out of the public schemas, as `DriverStatus` does.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriverNetworks {
    pub networks: Vec<DriverNetwork>,
}

/// One private network as the machine that holds the station sees it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriverNetwork {
    pub network_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Titles::is_empty")]
    pub titles: Titles,
    pub state: NetworkState,
    /// What is wrong and what to do on the station, or what needs attention soon; absent while all is well.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Titles::is_empty")]
    pub details: Titles,
    /// IP addresses of this computer in the network, without a port; only when the state is `Up`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub addresses: Vec<String>,
    /// Names the devices of the network find this computer by; only when the state is `Up`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
    /// What a device needs in order to reach the station through this network; clients show it when no address
    /// answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(default, skip_serializing_if = "Titles::is_empty")]
    pub hints: Titles,
}

/// How a private network of the station is doing, whichever program carries it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum NetworkState {
    /// This computer is in the network.
    Up,
    /// Installed, but turned off, starting or not answering.
    Down,
    /// It needs a sign-in or an approval before it joins.
    SignedOut,
    /// Not installed on the station.
    Missing,
    #[serde(other)]
    Unknown,
}

/// `GET /api/v1/admin/networks`: one private network of the station, the texts already in the client's language.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Network {
    pub network_id: String,
    pub title: String,
    /// The owner of the station turned this network on for clients.
    pub enabled: bool,
    pub state: NetworkState,
    /// What is wrong, or what needs attention soon; absent while all is well.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// The addresses devices are given now; empty while the network is off or not up.
    pub urls: Vec<String>,
    /// Addresses of the server's settings (`--listen-https`) that take connections through this network whatever
    /// `enabled` says.
    pub by_settings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct NetworkList {
    pub networks: Vec<Network>,
}

/// `PATCH /api/v1/admin/networks/{network_id}`: the switch of one network for the clients of the station.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct UpdateNetwork {
    pub enabled: bool,
}

/// A private network a device may reach the station through, an entry of `networks` of `Me`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ReachedBy {
    pub network_id: String,
    pub title: String,
    /// Addresses learned from the station; empty while the network is down for a while.
    pub addresses: Vec<String>,
    /// What the device needs, in the client's language; clients show it when no address answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

/// Ask for a pairing code: the device that redeems it gets a token with this name and role.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct CreatePairing {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<permissions::Role>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<Vec<String>>,
}

/// A one-time code for adding a device without carrying its token over by hand.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Pairing {
    /// Shown only once: the server keeps a hash. Letter case, spaces and dashes do not matter.
    pub code: String,
    pub name: String,
    /// What the device gets once it redeems the code.
    pub permissions: Vec<String>,
    pub expires_at: String,
    /// How to connect over the network, if it is enabled; the device checks the key before sending the code.
    pub https: Option<HttpsAccess>,
}

/// `https://` URL of an address a client reaches the server by: a host or IP, with `port` unless it has its own.
pub fn https_url(address: &str, port: u16) -> String {
    let has_port = address.parse::<std::net::SocketAddr>().is_ok()
        || address.rsplit_once(':').is_some_and(|(host, port)| !host.contains(':') && port.parse::<u16>().is_ok());
    match (has_port, address.parse::<std::net::Ipv6Addr>()) {
        (true, _) => format!("https://{address}"),
        (false, Ok(ip)) => format!("https://[{ip}]:{port}"),
        (false, Err(_)) => format!("https://{address}:{port}"),
    }
}

/// What a pairing QR code holds: `verso://pair?url=…&fingerprint=…&code=…`. The client checks the server key
/// against `fingerprint` before it sends the code. With several addresses `url` repeats; the client tries them in turn.
pub fn pairing_uri(urls: &[String], fingerprint: Option<&str>, code: &str) -> String {
    // Unreserved characters, plus ':' '/' '@' that a query may carry as they are (RFC 3986).
    let encode = |text: &str| -> String {
        text.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b':' | b'/' | b'@' => {
                    (b as char).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect()
    };
    let addresses: Vec<_> = urls.iter().map(|url| format!("url={}", encode(url))).collect();
    let mut uri = format!("verso://pair?{}", addresses.join("&"));
    if let Some(fingerprint) = fingerprint {
        uri += &format!("&fingerprint={}", encode(fingerprint));
    }
    uri + &format!("&code={}", encode(code))
}

/// `POST /api/v1/pairings/redeem`: the answer is a `CreatedDevice`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RedeemPairing {
    pub code: String,
}

/// An installed tool as the administrator sees it, switched on or not. What it is comes from the manifest of the
/// active version, or of the newest one when none is active; absent when this server cannot read that manifest.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct InstalledTool {
    pub tool_id: String,
    #[serde(default)]
    pub active_version: Option<String>,
    /// In the order they were installed.
    pub versions: Vec<String>,
    /// In the client's language, as in `Tool`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// See `Tool.engine`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
    /// Why it cannot run now; an inactive tool with a reason is refused when it is activated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
    /// Whether the newest version has settings to read at `…/settings`.
    #[serde(default)]
    pub has_settings: bool,
    /// The answer of `…/llm`; absent when the tool is never offered to models.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub llm: Option<ToolLlm>,
}

impl InstalledTool {
    /// The highest installed version, whatever order they were installed in.
    pub fn newest(&self) -> Option<&str> {
        let parsed = |v: &str| semver::Version::parse(v).ok();
        self.versions.iter().map(String::as_str).max_by(|a, b| parsed(a).cmp(&parsed(b)))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct InstalledToolList {
    pub tools: Vec<InstalledTool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ToolVersion {
    pub tool_id: String,
    pub version: String,
}

/// Settings of the newest installed version: values of this machine, such as model files. Only administrators see them.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ToolSettings {
    pub tool_id: String,
    pub version: String,
    /// In the format of `Tool.input_schema`; a path is `{"type": "string", "format": "path"}`.
    pub schema: Value,
    /// Values set on this server; other settings have their defaults.
    pub values: Map<String, Value>,
    /// Why the settings keep the tool from running, such as a required one not set or a missing file.
    #[serde(default)]
    pub error: Option<String>,
}

/// New values by setting name; `null` returns a setting to its default. Settings not named stay as they are.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct UpdateToolSettings {
    pub values: Map<String, Value>,
}

/// Visibility of a tool for models: the `llm` section of the newest installed version and what models see of it now.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ToolLlm {
    pub tool_id: String,
    pub version: String,
    /// The name the model calls the tool by, `llm.name`.
    pub name: String,
    /// The group a client switches on and off, `llm.group`.
    pub group: String,
    /// Whether models see the tool after installation, `llm.default` of the manifest.
    pub default: bool,
    /// Whether models see the tool now: the choice of the station owner, or `default`.
    pub visible: bool,
}

/// `GET /api/v1/llm`: what a model of this device is offered now, and the instructions it gets with the chosen
/// groups. Built for clients that build group switches (iOS, Verso Deck) and for the CLI.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct LlmCatalog {
    /// The groups in the order the tools come, each with its own tools.
    pub groups: Vec<LlmGroup>,
    /// The text the model is told, built for these groups (`llm::instructions`).
    pub instructions: String,
}

/// One switch a client shows: the tools of the group, and whether the chat loop starts with it on.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct LlmGroup {
    /// `llm.group` of the tools; the built-in group is `station`.
    pub id: String,
    /// Name of the group in the client's language: the one its package gives, or the server's for a known group; the
    /// id when nobody names it.
    #[serde(default)]
    pub title: String,
    /// What a person is asked before switching the group on, in the client's language; absent when there is nothing
    /// to warn of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm: Option<String>,
    /// Whether the group is on in the chat loop when the client chose nothing; `web` is off by default, the rest on.
    pub default: bool,
    pub tools: Vec<LlmTool>,
}

/// One tool of a group as a model sees it; its input schema is not here, the model is given it with the request.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct LlmTool {
    pub name: String,
    /// In the client's language when the tool has a name in it.
    pub title: String,
    pub description: String,
}

/// New visibility of a tool for models; `null` returns it to `default` of the manifest.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(transform = required_visible_schema))]
#[serde(deny_unknown_fields)]
pub struct UpdateToolLlm {
    #[serde(deserialize_with = "required_visible")]
    pub visible: Option<bool>,
}

/// `visible` is added to `required` in the schema too: the server refuses a body without the key, and a client
/// must see that before it sends it. `null` stays a valid value of a required field.
#[cfg(feature = "schema")]
fn required_visible_schema(schema: &mut schemars::Schema) {
    let has_visible =
        schema.get("required").and_then(Value::as_array).is_some_and(|fields| fields.iter().any(|f| f == "visible"));
    if has_visible {
        return;
    }
    if !schema.get("required").is_some_and(Value::is_array) {
        schema.insert("required".into(), Value::Array(Vec::new()));
    }
    if let Some(fields) = schema.get_mut("required").and_then(Value::as_array_mut) {
        fields.push(Value::String("visible".to_string()));
    }
}

/// `visible` is read only when the key is in the body, so `{}` is refused by serde itself; a value of `null`
/// means the tool is left to `default` of the manifest.
fn required_visible<'de, D>(deserializer: D) -> Result<Option<bool>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<bool>::deserialize(deserializer)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ActivateTool {
    pub version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Upload {
    pub upload_id: String,
    pub name: String,
    pub size: u64,
    pub expires_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct CreateRun {
    pub tool_id: String,
    pub input: Value,
    /// The run may stop other work on the station to start its engine (needs `station.control`). Without it the
    /// run waits with `engine_switch_needed` while another engine holds the station.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_engine_switch: bool,
}

/// The optional body of `POST /pipelines/{id}/resume`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ResumePipeline {
    /// The steps still to run may switch engines, as `allow_engine_switch` of a run. The consent of the first start is
    /// not kept.
    #[serde(default)]
    pub allow_engine_switch: bool,
}

/// The optional body of `POST /batches/{id}/start`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct StartBatch {
    /// Every run of the batch may switch engines, as `allow_engine_switch` of a run.
    #[serde(default)]
    pub allow_engine_switch: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Queued,
    Running,
    Cancelling,
    Succeeded,
    Failed,
    Cancelled,
    #[serde(other)]
    #[cfg_attr(feature = "schema", schemars(skip))]
    Unknown,
}

impl RunStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Cancelling => "cancelling",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "queued" => Self::Queued,
            "running" => Self::Running,
            "cancelling" => Self::Cancelling,
            "succeeded" => Self::Succeeded,
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            _ => Self::Unknown,
        }
    }

    pub fn is_final(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Cancelled)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Run {
    pub run_id: String,
    /// The batch this run was created from.
    #[serde(default)]
    pub batch_id: Option<String>,
    /// The pipeline this run is a step of.
    #[serde(default)]
    pub pipeline_id: Option<String>,
    pub tool_id: String,
    pub tool_version: String,
    pub status: RunStatus,
    #[serde(default)]
    pub wait_reason: Option<String>,
    /// `wait_reason` in one sentence, in the client's language; absent for a reason the server has no sentence for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_summary: Option<String>,
    pub input: Value,
    /// Latest progress; only for a running run and only if the tool reports it.
    #[serde(default)]
    pub progress: Option<Progress>,
    /// Structured result of the tool. Files are in `artifacts`. Present only in a response about a single run:
    /// lists and batches omit it because it can be large.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default)]
    pub error: Option<RunError>,
    #[serde(default)]
    pub artifacts: Vec<Artifact>,
    pub created_at: String,
    #[serde(default)]
    pub started_at: Option<String>,
    #[serde(default)]
    pub finished_at: Option<String>,
    /// The run may stop other work on the station to start the engine its tool needs: consent given at creation or
    /// later with `allow-engine-switch`.
    #[serde(default)]
    pub allow_engine_switch: bool,
    /// How many times the server started the run again: a step of a pipeline whose service or engine went away, or
    /// that a restart of the server interrupted.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub retries: u32,
    /// When it is expected to start and end; absent once it is over and while nothing is known of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimate: Option<Estimate>,
}

/// The server's guess, from how long earlier runs with similar settings took, the queue and the starts of engines. It
/// moves as the work goes on. A `finishes_at` in the past means that the work takes longer than usual.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Estimate {
    /// How long the work takes by itself, without the queue and the starts of engines: of a run, or the sum over what is
    /// not over yet in a batch or a pipeline. Absent when none of it ran here before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds: Option<u64>,
    /// Of a queued run. Absent while it waits for the user's consent or for the station.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starts_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finishes_at: Option<String>,
    /// The times are the earliest possible, and `seconds` the least: how long some of the work takes is not known, or a
    /// pipeline may still add steps.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub at_least: bool,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Progress {
    /// Fraction from 0 to 1.
    pub value: f64,
    #[serde(default)]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RunError {
    pub code: String,
    pub message: String,
    /// What happened in one sentence, in the client's language, to show instead of `message`; absent for a code whose
    /// `message` says more than any general sentence would.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RunList {
    pub runs: Vec<Run>,
    #[serde(default)]
    pub next_cursor: Option<String>,
}

/// One recorded chat request (`GET /api/v1/requests`). The journal keeps metadata only: never the question or the
/// answer itself.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ChatRequestLog {
    pub id: String,
    pub created_at: String,
    /// The device that made the request; absent for the server's own tokens.
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub device_name: Option<String>,
    /// The program that asked, by the name in its `User-Agent` and without the version: `pi`, `opencode`. A program
    /// is free to call itself anything, so it tells the programs of a device apart and proves nothing.
    #[serde(default)]
    pub client: Option<String>,
    /// The model the request named; absent when the body was cut short or unreadable.
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub stream: Option<bool>,
    /// Image parts of the question, counted from the body.
    pub images: u32,
    /// Tokens the engine reported in `usage`, when it did.
    #[serde(default)]
    pub prompt_tokens: Option<u64>,
    #[serde(default)]
    pub completion_tokens: Option<u64>,
    /// Tokens of the prompt the engine read anew, without the cached ones, and how long that took: from `timings` of
    /// its answer, by its own clock. An engine without them leaves these four absent. The mean speed of several
    /// requests is the sum of the tokens over the sum of the times.
    #[serde(default)]
    pub read_tokens: Option<u64>,
    #[serde(default)]
    pub read_ms: Option<f64>,
    /// Tokens the engine generated, with its thinking, and how long that took.
    #[serde(default)]
    pub generated_tokens: Option<u64>,
    #[serde(default)]
    pub generated_ms: Option<f64>,
    pub duration_ms: u64,
    pub outcome: RequestOutcome,
    /// The HTTP status or a short cause when the outcome is `error`.
    #[serde(default)]
    pub detail: Option<String>,
}

/// How a chat request ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum RequestOutcome {
    /// The answer was delivered.
    Ok,
    /// The client went away before the answer ended; the engine stopped generating.
    Cancelled,
    /// The engine or the server refused or failed the request.
    Error,
}

impl RequestOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Cancelled => "cancelled",
            Self::Error => "error",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ChatRequestList {
    pub requests: Vec<ChatRequestLog>,
    #[serde(default)]
    pub next_cursor: Option<String>,
}

/// One sample of the machine load, kept by the performance journal (`GET /api/v1/perf`); the fields of
/// `ServerStats` with the time of the reading.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PerfSample {
    pub at: String,
    #[serde(default)]
    pub cpu: Option<u8>,
    #[serde(default)]
    pub ram: Option<u64>,
    #[serde(default)]
    pub ram_total: Option<u64>,
    #[serde(default)]
    pub swap: Option<u64>,
    #[serde(default)]
    pub swap_total: Option<u64>,
    #[serde(default)]
    pub vram: Option<u64>,
    #[serde(default)]
    pub vram_total: Option<u64>,
    #[serde(default)]
    pub gpu_busy: Option<u8>,
    #[serde(default)]
    pub cpu_temp: Option<f64>,
    #[serde(default)]
    pub gpu_temp: Option<f64>,
    #[serde(default)]
    pub gpu_hot: Option<f64>,
    #[serde(default)]
    pub cpu_w: Option<f64>,
    #[serde(default)]
    pub gpu_w: Option<f64>,
    #[serde(default)]
    pub watts: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PerfList {
    pub samples: Vec<PerfSample>,
    #[serde(default)]
    pub next_cursor: Option<String>,
}

/// One change of the station in the journal (`GET /api/v1/switches`): a start, a stop, an action or an engine update, how long the
/// driver took and whether it agreed.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct EngineSwitch {
    pub id: String,
    pub at: String,
    /// `start`, `stop`, `action` or `update`.
    pub kind: String,
    /// The engine or the action the change was about.
    pub target: String,
    /// The preset a start asked for, when it named one.
    #[serde(default)]
    pub preset: Option<String>,
    /// The device that asked, `executor` for a run's engine, or `server` for the server's own tokens.
    pub actor: String,
    pub duration_ms: u64,
    pub outcome: SwitchOutcome,
    /// The driver's reason when it refused or failed.
    #[serde(default)]
    pub detail: Option<String>,
}

/// How a change of the station ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum SwitchOutcome {
    /// The driver finished the change.
    Ok,
    /// The driver refused: the station was busy or the change would stop other work without consent.
    Refused,
    /// The driver failed or did not answer in time.
    Failed,
}

impl SwitchOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Refused => "refused",
            Self::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct EngineSwitchList {
    pub switches: Vec<EngineSwitch>,
    #[serde(default)]
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct CreateBatch {
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum BatchStatus {
    /// Items are being added, there are no runs yet.
    Draft,
    /// Started, some runs are not finished.
    Active,
    /// All runs are finished; their outcomes are in `progress`.
    Finished,
    /// The draft was cancelled before it started.
    Cancelled,
    #[serde(other)]
    #[cfg_attr(feature = "schema", schemars(skip))]
    Unknown,
}

impl BatchStatus {
    /// The batch will not change on its own any more. An unknown state does not count as such.
    pub fn is_settled(self) -> bool {
        matches!(self, Self::Draft | Self::Finished | Self::Cancelled)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Active => "active",
            Self::Finished => "finished",
            Self::Cancelled => "cancelled",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Batch {
    pub batch_id: String,
    pub name: String,
    pub status: BatchStatus,
    pub progress: BatchProgress,
    pub created_at: String,
    #[serde(default)]
    pub started_at: Option<String>,
    /// Contents. Omitted in the batch list and with `items=false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<BatchItem>>,
    /// When it is expected to start and end; absent once it is over and while nothing is known of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimate: Option<Estimate>,
}

/// `total` counts batch items, the rest count their runs by state (`running` includes runs being cancelled).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BatchProgress {
    pub total: u64,
    pub queued: u64,
    pub running: u64,
    pub succeeded: u64,
    pub failed: u64,
    pub cancelled: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BatchItem {
    pub item_id: String,
    pub tool_id: String,
    pub input: Value,
    /// Appears once the batch has started.
    #[serde(default)]
    pub run: Option<Run>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BatchList {
    pub batches: Vec<Batch>,
    #[serde(default)]
    pub next_cursor: Option<String>,
}

/// A step of a pipeline (docs/tools.md, pipelines). String values of `input` may refer to earlier steps:
/// `{{step.field}}` is a field of that step's result, `{{step.file}}` (the whole value of a file field) its first file.
/// In a pipeline with `input`, `{{input.field}}` is a value of it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct PipelineStep {
    /// Lowercase letters, digits, `-` and `_`. A step added by a plan may omit it to take the id of `like`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Copy another step (usually a template): its tool, input, `after` and `plan`; `input` given here replaces
    /// single fields of the copied input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub like: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_id: Option<String>,
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub input: serde_json::Map<String, Value>,
    /// Steps that must finish first without passing data.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<String>,
    /// The step decides what comes next: the `steps` field of its result adds steps, which may reuse its ids.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub plan: bool,
    /// The step does not run by itself; plans copy it with `like`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub template: bool,
    /// Runs `steps` once for every item of a list: a reference to one (`{{idea.scenes}}`), a list, or a text, whose
    /// lines that are not empty are the items. Such a step has no `tool_id`, `input` and `plan` of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreach: Option<Value>,
    /// The steps of one item, which they call `{{item}}` or `{{item.field}}`. They may refer to each other and to the
    /// steps above; a step below gets the values of all items as a list, `{{this_id.step.field}}`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<PipelineStep>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct CreatePipeline {
    #[serde(default)]
    pub name: String,
    /// One of `GET /pipeline-templates`: its steps, tools and limit are taken, so none are given here, and `input`
    /// follows its `input_schema`. The name is the template's title unless one is given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template_id: Option<String>,
    /// Values the steps refer to as `{{input.field}}`; a file is `{"upload_id": "..."}`. A step field that is only a
    /// reference to a value not given is left out. With `input` no step may be called `input`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<serde_json::Map<String, Value>>,
    /// Required without `template_id`.
    #[serde(default)]
    pub steps: Vec<PipelineStep>,
    /// Tools that steps added by plans may use besides the tools of `steps`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
    /// The most steps the pipeline may run, including the ones plans add. 50 if not given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_steps: Option<u32>,
    /// Every run of the pipeline may switch station engines, as `allow_engine_switch` of a run.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_engine_switch: bool,
    /// When the pipeline is over, start again the chat engine that runs now, if a step stopped it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub return_chat: bool,
}

/// A pipeline that is not started yet: `POST /pipelines/validate` tells what is wrong with it. To start it, send its
/// `name`, `steps`, `tools` and `max_steps` to `POST /pipelines` with the values of its form in `input`; an optional
/// field left empty is sent as null.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct PipelineDraft {
    #[serde(default)]
    pub name: String,
    /// The form a person fills in before the start; the steps refer to its fields as `{{input.name}}`.
    #[serde(default)]
    pub input: Vec<manifest::Field>,
    pub steps: Vec<PipelineStep>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_steps: Option<u32>,
}

/// What a check of a draft found. The titles are in the client's language.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct DraftCheck {
    pub valid: bool,
    /// Everything that is wrong, not only the first thing.
    pub problems: Vec<DraftProblem>,
    /// The form of `input`, as `input_schema` of a tool.
    pub input_schema: Value,
    /// The tools of the steps that this station has.
    pub tools: Vec<DraftTool>,
    /// Station engines those tools need.
    pub engines: Vec<String>,
    /// A chat engine runs now and a step needs another engine: the chat stops for as long as the pipeline runs.
    pub chat_unavailable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct DraftProblem {
    /// Absent when the problem is not of one step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
    /// The input field of the step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    /// Names the step and the field too.
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct DraftTool {
    pub tool_id: String,
    pub title: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum PipelineStatus {
    /// Some steps are not finished or not started yet.
    Running,
    /// Every step that could run succeeded.
    Succeeded,
    /// A step failed, was cancelled, or a plan added steps the pipeline does not allow; the others still finished.
    Failed,
    Cancelled,
    #[serde(other)]
    #[cfg_attr(feature = "schema", schemars(skip))]
    Unknown,
}

impl PipelineStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Pipeline {
    pub pipeline_id: String,
    pub name: String,
    pub status: PipelineStatus,
    /// The pipeline as it was created.
    pub definition: CreatePipeline,
    /// Steps that have started, in order. Omitted in the pipeline list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nodes: Option<Vec<PipelineNode>>,
    pub created_at: String,
    #[serde(default)]
    pub finished_at: Option<String>,
    /// When it is expected to start and end; absent once it is over and while nothing is known of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimate: Option<Estimate>,
}

/// The first event of `/events`: what is not over yet.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Activity {
    pub runs: Vec<Run>,
    pub pipelines: Vec<Pipeline>,
}

/// One started step. Steps added by a plan live in a branch named after it: `@check`, and `@check/@check` for the
/// steps the next plan added there. The steps of a `foreach` live in a branch for each item: `scenes#1`, `scenes#2`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PipelineNode {
    pub step_id: String,
    pub branch: String,
    /// Empty for a `foreach` step, which is here only when it could not start.
    pub tool_id: String,
    /// Absent if the step could not start (see `error`).
    #[serde(default)]
    pub run: Option<Run>,
    /// Why the step could not start, or why the steps its plan added were refused.
    #[serde(default)]
    pub error: Option<String>,
}

/// `GET /pipeline-templates`: a pipeline this station has ready, started with `template_id` and `input`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PipelineTemplate {
    pub template_id: String,
    /// In the client's language when the template has a name in it.
    pub title: String,
    pub summary: String,
    /// Every tool it uses is turned on and can run now.
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
    /// The reason in one sentence, in the client's language.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_summary: Option<String>,
    /// The form of `input`, as `input_schema` of a tool.
    pub input_schema: Value,
    /// Tools its steps may use.
    pub tools: Vec<String>,
    /// Station engines those tools need. With more than one the station switches them on the way, which needs
    /// consent (`allow_engine_switch`).
    pub engines: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PipelineTemplateList {
    pub templates: Vec<PipelineTemplate>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PipelineList {
    pub pipelines: Vec<Pipeline>,
    #[serde(default)]
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Artifact {
    pub artifact_id: String,
    pub run_id: String,
    pub name: String,
    pub size: u64,
    pub media_type: String,
}

/// API error, `application/problem+json` (RFC 9457).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Problem {
    #[serde(rename = "type")]
    pub kind: String,
    pub title: String,
    pub status: u16,
    pub detail: String,
    pub code: String,
    /// What happened in one sentence, in the client's language, to show instead of `detail`; absent for a code whose
    /// `detail` says more than any general sentence would.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub request_id: String,
    /// With `permission_denied`: the permission the request needs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<String>,
}

/// Identifies a server by its public key (DER of SubjectPublicKeyInfo), so a new certificate for the same key keeps it.
pub fn fingerprint(public_key_info: &[u8]) -> String {
    use sha2::Digest;
    let hash = sha2::Sha256::digest(public_key_info);
    format!("sha256:{}", hash.iter().map(|b| format!("{b:02x}")).collect::<String>())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_newest_version_is_the_highest_one() {
        let tool = |versions: &[&str]| -> super::InstalledTool {
            serde_json::from_value(serde_json::json!({ "tool_id": "a/b", "versions": versions })).unwrap()
        };
        assert_eq!(tool(&["1.10.0", "1.9.0", "1.10.0-rc1"]).newest(), Some("1.10.0"));
        assert_eq!(tool(&[]).newest(), None);
    }

    #[test]
    fn pairing_uri_keeps_the_address_readable() {
        let fingerprint = format!("sha256:{}", "ab".repeat(32));
        assert_eq!(
            super::pairing_uri(&["https://192.168.1.10:8443".into()], Some(&fingerprint), "ABCD-EFGH"),
            format!("verso://pair?url=https://192.168.1.10:8443&fingerprint={fingerprint}&code=ABCD-EFGH")
        );
        assert_eq!(
            super::pairing_uri(&["https://[fe80::1]:8443".into(), "https://pc.ts.net:8443".into()], None, "A B"),
            "verso://pair?url=https://%5Bfe80::1%5D:8443&url=https://pc.ts.net:8443&code=A%20B"
        );
        assert_eq!(super::https_url("192.168.1.10", 8443), "https://192.168.1.10:8443");
        assert_eq!(super::https_url("pc.local:9000", 8443), "https://pc.local:9000");
        assert_eq!(super::https_url("fe80::1", 8443), "https://[fe80::1]:8443");
        assert_eq!(super::https_url("[fe80::1]:9000", 8443), "https://[fe80::1]:9000");
    }

    #[test]
    fn update_tool_llm_needs_the_visible_key() {
        let parse = |body: &str| serde_json::from_str::<super::UpdateToolLlm>(body).map(|u| u.visible);
        assert_eq!(parse(r#"{"visible": true}"#).unwrap(), Some(true));
        assert_eq!(parse(r#"{"visible": false}"#).unwrap(), Some(false));
        // `null` is a choice of its own: the tool goes back to the manifest default.
        assert_eq!(parse(r#"{"visible": null}"#).unwrap(), None);
        assert!(parse("{}").is_err(), "a missing key is refused");
        assert!(parse(r#"{"visible": 1}"#).is_err(), "only true, false or null");
        assert!(parse(r#"{"visible": true, "x": 1}"#).is_err(), "unknown fields are refused");
    }
}

/// `GET /api/v1/station`: engines and actions of the station. The station's driver (see `docs/engines.md`) reports
/// them; without a driver the engines come from the server's settings and cannot be controlled.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Station {
    /// A driver is set up: engines can be started and stopped, actions run.
    pub controllable: bool,
    pub engines: Vec<Engine>,
    #[serde(default)]
    pub actions: Vec<StationAction>,
    /// The groups the actions belong to: `title` is what clients show, `group_id` is the key of
    /// `StationAction::group` and what a client falls back to when the group is absent.
    #[serde(default)]
    pub groups: Vec<StationGroup>,
    /// Why the station refuses changes now, such as a task queue holding the GPU.
    #[serde(default)]
    pub busy: Option<String>,
    /// Programs other than the engines that hold GPU memory, such as a container; clients warn before starting an
    /// engine, which the station does not stop them for.
    #[serde(default)]
    pub gpu_others: Vec<String>,
    pub updated_at: String,
}

/// What a driver prints for `status`: a `Station` without the fields the server adds.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriverStatus {
    pub engines: Vec<Engine>,
    #[serde(default)]
    pub actions: Vec<StationAction>,
    #[serde(default)]
    pub groups: Vec<StationGroup>,
    #[serde(default)]
    pub busy: Option<String>,
    #[serde(default)]
    pub gpu_others: Vec<String>,
    /// The busiest processes of the machine. The general driver reports them by its own `load` call; `status`
    /// leaves them `None`, so it stays cheap to poll.
    #[serde(default)]
    pub load: Option<Vec<LoadProcess>>,
}

/// One process of the station, for the load journal (`GET /api/v1/load`): who holds the machine now, and whose it
/// is — an engine of the station, a run of this server, or nobody's.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct LoadProcess {
    pub pid: u32,
    pub name: String,
    /// Percent of all CPU cores the process spent in the moment measured; over 100 on several cores.
    pub cpu_percent: f64,
    /// Resident memory, in bytes.
    pub memory_bytes: u64,
    /// The engine the process belongs to, when a rule of the station's settings says so.
    #[serde(default)]
    pub engine_id: Option<String>,
    /// The run of this server the process belongs to; the server fills it in, the driver knows no runs.
    #[serde(default)]
    pub run_id: Option<String>,
    /// The engine whose port this process talks to itself, so it reaches the engine without Verso; the driver finds
    /// it from the engine's `ports` in the station's settings. Absent when the process is nobody's client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_of: Option<String>,
    /// Video memory the process holds, when the driver can read it (amdgpu through the fdinfo of the process's own
    /// user, NVIDIA through nvidia-smi); absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vram_bytes: Option<u64>,
}

/// A connection to an engine's port whose client process the driver cannot see: another machine, or a local process
/// of another user. It reaches the engine without Verso, and nothing of it is in `LoadList::processes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct OtherClient {
    /// The address on the other side, without the port; an IPv4-mapped one is printed as the IPv4 address.
    pub address: String,
    /// The engine those connections go to.
    pub engine_id: String,
    /// How many connections this address holds to that engine.
    pub connections: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct LoadList {
    pub processes: Vec<LoadProcess>,
    /// Connections to an engine's ports from clients the station cannot see, by address and engine.
    #[serde(default)]
    pub other_clients: Vec<OtherClient>,
    /// When the driver was asked; absent without a driver.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

/// Names of one thing in other languages (`language code → name`); `title` is the English one. Only the driver
/// prints it in its `status`; the server resolves the requester's language into `title` and never passes the map
/// on, so it is kept out of the public schemas.
pub type Titles = BTreeMap<String, String>;

/// A model server or another program that holds the GPU: chat, image generation, 3D.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Engine {
    pub engine_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Titles::is_empty")]
    #[cfg_attr(feature = "schema", schemars(skip))]
    pub titles: Titles,
    /// `chat`, `images`, `3d`, `upscale`, `video`, `voice`, `transcribe`, `music`, `embeddings` or another word; clients show an unknown kind as a plain engine.
    pub kind: String,
    pub state: EngineState,
    /// The running preset.
    #[serde(default)]
    pub preset: Option<String>,
    #[serde(default)]
    pub presets: Vec<Preset>,
    /// A short note, such as the context size.
    #[serde(default)]
    pub detail: Option<String>,
    /// What stopping the engine cuts off, for the question before it: a stop, another preset, the start of an engine
    /// that takes its GPU. A refusal without `confirm` carries the same text. `null` — the station adds nothing.
    #[serde(default)]
    pub stop_confirm: Option<String>,
    #[serde(default, skip_serializing_if = "Titles::is_empty")]
    #[cfg_attr(feature = "schema", schemars(skip))]
    pub stop_confirms: Titles,
    /// The last answer of a running chat engine; `null` until it answers.
    #[serde(default)]
    pub speed: Option<EngineSpeed>,
    /// The engine can be updated by the station: its version and the last check. `null` — the station does not
    /// update this engine.
    #[serde(default)]
    pub update: Option<EngineUpdate>,
    /// Where ComfyUI answers, for the server alone: clients are not told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(skip))]
    pub address: Option<String>,
    /// The engine was added through the server, and `DELETE /api/v1/admin/engines/{engine_id}` takes it off the
    /// station. Absent for the engines the owner of the station described in its settings.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub removable: bool,
}

/// `GET /api/v1/admin/engine-templates`: what kinds of engines can be added on this station. The form of each is the
/// station's own; texts are English, and a client translates the ones it knows.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct EngineTemplateList {
    pub templates: Vec<EngineTemplate>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct EngineTemplate {
    pub template_id: String,
    pub title: String,
    #[serde(default)]
    pub detail: Option<String>,
    pub fields: Vec<EngineField>,
}

/// One field of the form. Values are strings, whatever the kind.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct EngineField {
    pub field_id: String,
    pub title: String,
    /// `text`, `path` (a file on the station), `folder`, `port`, `number`, `switch` (`true` or `false`) or `choice`; clients
    /// show an unknown kind as text.
    pub kind: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub default: Option<String>,
    /// A hint under the field.
    #[serde(default)]
    pub detail: Option<String>,
    /// The values of a `choice`.
    #[serde(default)]
    pub choices: Vec<EngineChoice>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct EngineChoice {
    pub choice_id: String,
    pub title: String,
}

/// `POST /api/v1/admin/engines`: add an engine from a template. No commands here: the station writes them.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct AddEngine {
    pub template_id: String,
    /// `field_id` → value; a field left out takes its default.
    #[serde(default)]
    pub values: std::collections::BTreeMap<String, String>,
}

/// The update state of an engine, as of the station's last check. The versions are the engine's own words, shown
/// as they are; the station compares them, not the client.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct EngineUpdate {
    /// The installed version; `null` until the first check.
    #[serde(default)]
    pub current: Option<String>,
    /// A newer version the station can install; `null` — up to date or not checked.
    #[serde(default)]
    pub available: Option<String>,
    /// When the station last checked, RFC 3339; `null` — never.
    #[serde(default)]
    pub checked_at: Option<String>,
    /// Why the last check or update failed, or a note on what the update brings.
    #[serde(default)]
    pub detail: Option<String>,
}

/// `GET`/`PATCH /api/v1/admin/updates`: how the server keeps engines up to date. Only the station's local
/// administrator changes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct UpdatePolicy {
    /// Install a found update by itself, once the station is idle: no tasks, no chat requests through the server
    /// for `idle_minutes`, nothing that makes the station busy. Off — only check and show.
    pub auto: bool,
    /// How often to check, in hours; `0` — never by itself, only on request.
    pub check_hours: u32,
    /// How long the station must be quiet before an automatic update stops a running engine.
    pub idle_minutes: u32,
    /// IDs of the engines left out of `auto`: they are checked as the others, and updated only on request.
    #[serde(default)]
    pub manual: Vec<String>,
}

impl Default for UpdatePolicy {
    fn default() -> Self {
        Self { auto: false, check_hours: 6, idle_minutes: 30, manual: vec![] }
    }
}

/// How fast a chat engine answered last time.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct EngineSpeed {
    pub tokens_per_second: f64,
    /// Tokens of the answer.
    pub tokens: u64,
    /// Tokens of the request the answer continued; with `tokens` it is the context in use.
    #[serde(default)]
    pub prompt_tokens: Option<u64>,
    /// Tokens the engine read anew for the request and how fast, when the request was long enough to tell.
    #[serde(default)]
    pub read_tokens: Option<u64>,
    #[serde(default)]
    pub read_tokens_per_second: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum EngineState {
    Running,
    Starting,
    Stopped,
    #[serde(other)]
    Unknown,
}

/// A ready set of launch settings; `title` is named by the station, in the requester's language when it has one.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Preset {
    pub preset_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Titles::is_empty")]
    #[cfg_attr(feature = "schema", schemars(skip))]
    pub titles: Titles,
    #[serde(default)]
    pub detail: Option<String>,
    /// The mode action (`group` = `mode`, such as `mode.server`) that must be active to start this preset. While it
    /// is not, the station refuses the start; a client offers to run the action first.
    #[serde(default)]
    pub requires_mode: Option<String>,
}

/// Something the station can do besides engines: switch its mode, free the GPU, power off.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct StationAction {
    /// A stable key of the action for the station's own rules; clients show `title`, resolved by the server for
    /// the requester's language.
    pub action_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Titles::is_empty")]
    #[cfg_attr(feature = "schema", schemars(skip))]
    pub titles: Titles,
    /// What the action does and what it costs, for a line under its title.
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Titles::is_empty")]
    #[cfg_attr(feature = "schema", schemars(skip))]
    pub details: Titles,
    /// The question to ask the user before the action: without `confirm` in the request it is refused with
    /// `409 confirmation_required` and this text. `null` — the action runs without asking.
    #[serde(default)]
    pub confirm: Option<String>,
    #[serde(default, skip_serializing_if = "Titles::is_empty")]
    #[cfg_attr(feature = "schema", schemars(skip))]
    pub confirms: Titles,
    /// The action cannot be taken back from a client, such as a power off; clients set it apart.
    #[serde(default)]
    pub danger: bool,
    /// Actions of one group exclude each other, such as modes; `active` marks the current one. The name of the
    /// group is in `Station::groups`.
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub active: bool,
}

/// A group of station actions, such as the modes of the machine; named by the station, so clients do not keep
/// their own names.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct StationGroup {
    pub group_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Titles::is_empty")]
    #[cfg_attr(feature = "schema", schemars(skip))]
    pub titles: Titles,
}

/// `POST /api/v1/station/engines/{engine_id}/start`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct StartEngine {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    /// The user agreed to stop what else runs; without it a busy station answers `409 confirmation_required`.
    #[serde(default)]
    pub confirm: bool,
}

/// Body of `…/stop` and `…/actions/{action_id}`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Confirm {
    #[serde(default)]
    pub confirm: bool,
}

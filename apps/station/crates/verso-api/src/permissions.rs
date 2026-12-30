//! Device permissions (docs/architecture.md, the device permissions section). On the wire a permission is a string:
//! `tools.run:*`, `tools.run:ns/*`, `tools.run:ns/name`, `tools.deny:*`, `tools.deny:ns/*`, `tools.deny:ns/name`,
//! `runs.all`, `chat`, `stats`, `tools.manage`, `tools.trust`, `devices.manage`, `station.control`. A bare
//! `tools.run` means `tools.run:*`; a bare `tools.deny` is an error. In `station`, the namespace of the built-in
//! tools, a deny name may also hold `_`, as in `station/read_file`.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::manifest::split_id;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Permission {
    /// See and run tools matching the pattern, and upload files for them.
    Run(String),
    /// Tools the caller may not run, by the same patterns; a deny takes tools away and grants none of its own.
    Deny(String),
    /// See, cancel and download runs and batches of other devices; a device always sees its own.
    RunsAll,
    /// The OpenAI-compatible chat under `/v1`.
    Chat,
    /// `/stats` and `/stats/stream`.
    Stats,
    /// Import, activate and deactivate tool packages; they run in the sandbox.
    ToolsManage,
    /// Manage tools that run without the sandbox (`--tool-trust`). Only the local administrator token can grant it.
    ToolsTrust,
    /// Add, change and revoke devices and pairing codes, with no more permissions than the caller has.
    DevicesManage,
    /// Start and stop engines and run the station's actions, such as switching its mode or powering it off.
    StationControl,
}

/// Whether `pattern` covers the tool `tool`: `*` every tool, `NAMESPACE/*` every tool of that namespace, a name
/// only itself.
fn pattern_covers(pattern: &str, tool: &str) -> bool {
    pattern == "*"
        || pattern == tool
        || pattern.strip_suffix('*').is_some_and(|prefix| prefix.ends_with('/') && tool.starts_with(prefix))
}

/// Whether a deny names a built-in tool of the station: a lowercase letter first, then lowercase letters, digits,
/// `_` and `-`.
fn station_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

impl Permission {
    /// Holding `self` is enough for `other`.
    pub fn covers(&self, other: &Permission) -> bool {
        match (self, other) {
            (Self::Run(mine), Self::Run(theirs)) | (Self::Deny(mine), Self::Deny(theirs)) => {
                pattern_covers(mine, theirs)
            }
            (mine, theirs) => mine == theirs,
        }
    }
}

impl FromStr for Permission {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        Ok(match s {
            "tools.run" => Self::Run("*".into()),
            "runs.all" => Self::RunsAll,
            "chat" => Self::Chat,
            "stats" => Self::Stats,
            "tools.manage" => Self::ToolsManage,
            "tools.trust" => Self::ToolsTrust,
            "devices.manage" => Self::DevicesManage,
            "station.control" => Self::StationControl,
            _ => {
                let deny = s.starts_with("tools.deny:");
                let pattern = s
                    .strip_prefix(if deny { "tools.deny:" } else { "tools.run:" })
                    .ok_or_else(|| format!("unknown permission: {s}"))?;
                let valid = pattern == "*"
                    || split_id(pattern).is_some()
                    || pattern.strip_suffix("/*").is_some_and(|ns| split_id(&format!("{ns}/x")).is_some())
                    // in `station` a name may also hold `_` and `-`, as the built-in tools are named
                    || (deny && pattern.strip_prefix("station/").is_some_and(station_name));
                if !valid {
                    return Err(format!("{s}: the pattern must be *, NAMESPACE/* or NAMESPACE/NAME"));
                }
                if deny { Self::Deny(pattern.into()) } else { Self::Run(pattern.into()) }
            }
        })
    }
}

impl fmt::Display for Permission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Run(pattern) => write!(f, "tools.run:{pattern}"),
            Self::Deny(pattern) => write!(f, "tools.deny:{pattern}"),
            Self::RunsAll => f.write_str("runs.all"),
            Self::Chat => f.write_str("chat"),
            Self::Stats => f.write_str("stats"),
            Self::ToolsManage => f.write_str("tools.manage"),
            Self::ToolsTrust => f.write_str("tools.trust"),
            Self::DevicesManage => f.write_str("devices.manage"),
            Self::StationControl => f.write_str("station.control"),
        }
    }
}

/// A starting set of permissions; after that they are changed one by one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// `tools.run:*`, `runs.all`, `chat`, `stats`.
    Client,
    /// A client that also manages tools, devices and the station: `tools.manage`, `devices.manage`, `station.control`.
    Admin,
}

impl Role {
    pub const ALL: [Self; 2] = [Self::Client, Self::Admin];
}

/// The permissions of one caller, sorted and without repeats.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Grants(Vec<Permission>);

impl Grants {
    pub fn role(role: Role) -> Self {
        use Permission::*;
        let mut list = vec![Run("*".into()), RunsAll, Chat, Stats];
        if role == Role::Admin {
            list.extend([ToolsManage, DevicesManage, StationControl]);
        }
        Self::new(list)
    }

    /// The role with exactly these permissions.
    pub fn as_role(&self) -> Option<Role> {
        Role::ALL.into_iter().find(|role| Self::role(*role) == *self)
    }

    /// Everything, including `tools.trust`: the local administrator token.
    pub fn all() -> Self {
        let mut grants = Self::role(Role::Admin);
        grants.0.push(Permission::ToolsTrust);
        Self::new(grants.0)
    }

    pub fn new(mut list: Vec<Permission>) -> Self {
        list.sort();
        list.dedup();
        Self(list)
    }

    pub fn parse<S: AsRef<str>>(list: &[S]) -> Result<Self, String> {
        list.iter().map(|s| s.as_ref().trim().parse()).collect::<Result<_, _>>().map(Self::new)
    }

    pub fn has(&self, permission: &Permission) -> bool {
        match permission {
            // A deny takes a tool away, so a denied tool is not one the caller may run; for every other
            // permission a deny neither gives nor takes anything.
            Permission::Run(tool) => self.0.iter().any(|mine| mine.covers(permission)) && !self.denied(tool),
            other => self.0.iter().any(|mine| mine.covers(other)),
        }
    }

    pub fn can_run(&self, tool_id: &str) -> bool {
        self.has(&Permission::Run(tool_id.into()))
    }

    /// Whether a deny takes the tool `tool_id` away.
    pub fn denied(&self, tool_id: &str) -> bool {
        self.0.iter().any(|p| matches!(p, Permission::Deny(pattern) if pattern_covers(pattern, tool_id)))
    }

    /// Whether one of the denies takes away every tool the pattern matches.
    fn wholly_denied(&self, pattern: &str) -> bool {
        self.0.iter().any(|p| matches!(p, Permission::Deny(mine) if pattern_covers(mine, pattern)))
    }

    /// Uploads are inputs of runs, so any run right a deny does not take away entirely allows them.
    pub fn runs_any_tool(&self) -> bool {
        self.0.iter().any(|p| matches!(p, Permission::Run(pattern) if !self.wholly_denied(pattern)))
    }

    /// What keeps a caller holding `self` from handing out `other`: the first permission of `other` but a deny that
    /// no permission of `self` covers, else the first deny of `self` that does not hold over `other`, else `None`.
    pub fn missing(&self, other: &Grants) -> Option<Permission> {
        other
            .0
            .iter()
            .filter(|p| !matches!(p, Permission::Deny(_)))
            .find(|p| !self.0.iter().any(|mine| mine.covers(p)))
            .cloned()
            .or_else(|| {
                self.0.iter().find(|p| matches!(p, Permission::Deny(pattern) if !deny_holds(pattern, other))).cloned()
            })
    }

    /// Whether a caller holding these may hand out `other`: every permission but a deny of `other` is covered
    /// outright, without regard to this caller's own denials, and every deny here still takes the same tools away —
    /// `other` either denies them too, or has no run right they overlap. Extra denials in `other` are always fine.
    pub fn covers(&self, other: &Grants) -> bool {
        self.missing(other).is_none()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Permission> {
        self.0.iter()
    }

    pub fn strings(&self) -> Vec<String> {
        self.0.iter().map(ToString::to_string).collect()
    }
}

/// Whether the deny `pattern` still holds for a caller with `other`: `other` either has a deny covering it, or has
/// no run whose pattern overlaps it. The built-ins need no run right, so a deny on them (`*` or `station/...`)
/// must be denied by `other` as well.
fn deny_holds(pattern: &str, other: &Grants) -> bool {
    let denied_too = |p: &Permission| matches!(p, Permission::Deny(mine) if pattern_covers(mine, pattern));
    if pattern == "*" || pattern.starts_with("station/") {
        return other.0.iter().any(denied_too);
    }
    other.0.iter().any(denied_too)
        || !other
            .0
            .iter()
            .any(|p| matches!(p, Permission::Run(theirs) if pattern_covers(pattern, theirs) || pattern_covers(theirs, pattern)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permissions_parse_and_cover() {
        let grants = Grants::parse(&["tools.run:media/*", "tools.run:text/stats", "stats", "stats"]).unwrap();
        assert_eq!(grants.strings(), ["tools.run:media/*", "tools.run:text/stats", "stats"]);
        assert!(grants.can_run("media/transcribe") && grants.can_run("text/stats"));
        assert!(!grants.can_run("text/other") && !grants.can_run("mediax/a"));
        assert!(grants.runs_any_tool() && !grants.has(&Permission::Chat));
        assert!(Grants::parse(&["tools.run"]).unwrap().can_run("any/tool"));
        for bad in ["admin", "tools.run:", "tools.run:Media/*", "tools.run:a/b/c", "tools.run:*/x", "tools.run:a*"] {
            assert!(Grants::parse(&[bad]).is_err(), "{bad}");
        }
        let admin = Grants::role(Role::Admin);
        assert!(admin.covers(&Grants::role(Role::Client)) && admin.covers(&grants));
        assert!(!Grants::role(Role::Client).covers(&admin) && !admin.covers(&Grants::all()));
        assert!(Grants::all().has(&Permission::ToolsTrust));
        let narrow = Grants::parse(&["tools.run:media/*"]).unwrap();
        assert!(narrow.covers(&Grants::parse(&["tools.run:media/x"]).unwrap()));
        assert!(!narrow.covers(&Grants::parse(&["tools.run:*"]).unwrap()));
    }

    #[test]
    fn a_deny_takes_tools_away_but_grants_none() {
        let grants = Grants::parse(&["tools.run:*", "tools.deny:media/x", "stats"]).unwrap();
        assert!(grants.can_run("media/y") && grants.can_run("text/stats"));
        assert!(!grants.can_run("media/x"), "a denied tool is not runnable");
        assert!(grants.denied("media/x") && !grants.denied("media/y"));
        // a deny neither gives nor takes anything else
        assert!(grants.has(&Permission::Stats));
        assert!(!grants.has(&Permission::Chat));
        // holding a deny alone is no right at all
        let only = Grants::parse(&["tools.deny:media/*"]).unwrap();
        assert!(!only.can_run("media/x") && !only.runs_any_tool() && !only.has(&Permission::Stats));
        // a deny of one name leaves the rest of the namespace alone
        let name = Grants::parse(&["tools.run:media/*", "tools.deny:media/x"]).unwrap();
        assert!(name.can_run("media/y") && name.denied("media/x"));
    }

    #[test]
    fn deny_patterns_parse_and_display() {
        let parsed: Vec<Permission> = Grants::parse(&["tools.deny:*", "tools.deny:media/*", "tools.deny:media/x"])
            .unwrap()
            .strings()
            .iter()
            .map(|s| s.parse().unwrap())
            .collect();
        assert_eq!(parsed[0], Permission::Deny("*".into()));
        assert_eq!(parsed[1], Permission::Deny("media/*".into()));
        assert_eq!(parsed[2], Permission::Deny("media/x".into()));
        // in `station` a name may also hold `_`, elsewhere it may not
        assert!(Grants::parse(&["tools.deny:station/read_file"]).is_ok());
        assert!(Grants::parse(&["tools.deny:media/read_file"]).is_err());
        for bad in
            ["tools.deny", "tools.deny:", "tools.deny:*/*", "tools.deny:a/b/c", "tools.deny:*/x", "tools.deny:a*"]
        {
            assert!(Grants::parse(&[bad]).is_err(), "{bad}");
        }
    }

    #[test]
    fn runs_any_tool_counts_only_a_run_a_deny_does_not_take_wholly() {
        assert!(Grants::parse(&["tools.run:media/*", "tools.deny:media/x"]).unwrap().runs_any_tool());
        assert!(!Grants::parse(&["tools.run:media/*", "tools.deny:media/*"]).unwrap().runs_any_tool());
        assert!(!Grants::parse(&["tools.run:*", "tools.deny:*"]).unwrap().runs_any_tool());
        assert!(
            Grants::parse(&["tools.run:media/*", "tools.run:text/x", "tools.deny:media/*"]).unwrap().runs_any_tool()
        );
        assert!(!Grants::parse(&["stats"]).unwrap().runs_any_tool());
    }

    #[test]
    fn a_deny_passes_only_with_a_deny_of_its_own() {
        let client = Grants::role(Role::Client);
        let with_deny = Grants::parse(&["tools.run:*", "runs.all", "chat", "stats", "tools.deny:media/x"]).unwrap();
        // the deny takes media/x away, which a client may run
        assert!(!with_deny.covers(&client));
        // the same deny on both sides keeps every right the same
        assert!(
            with_deny
                .covers(&Grants::parse(&["tools.run:*", "runs.all", "chat", "stats", "tools.deny:media/x"]).unwrap())
        );
        // adding a deny to a device makes the new grants not cover the old ones
        assert!(!with_deny.covers(&client), "the device loses media/x");
    }

    #[test]
    fn a_deny_on_built_ins_needs_a_deny_on_the_other_side() {
        let client = Grants::role(Role::Client);
        let with_deny = Grants::parse(&["tools.run:*", "tools.deny:station/read_file"]).unwrap();
        // a built-in needs no run right, so a client without the same deny still holds it
        assert!(!with_deny.covers(&client));
        assert!(with_deny.covers(&Grants::parse(&["tools.run:*", "tools.deny:station/read_file"]).unwrap()));
        // a wide deny is not covered by a narrow one
        let wide = Grants::parse(&["tools.deny:*"]).unwrap();
        assert!(!wide.covers(&with_deny));
    }

    #[test]
    fn covers_is_reflexive_and_leaves_a_deny_it_cannot_hold() {
        // open streams are cut only when the new grants do not cover the old ones, so covers is reflexive
        for list in [
            vec!["tools.run:media/x", "tools.deny:media/*"],
            vec!["tools.run:*", "tools.deny:*"],
            vec!["tools.run:*", "tools.deny:media/x"],
            vec!["tools.deny:station/read_file"],
        ] {
            let grants = Grants::parse(&list).unwrap();
            assert!(grants.covers(&grants), "{list:?} must cover itself");
        }
        // a caller with no deny hands out a client plus any deny
        let client = Grants::role(Role::Client);
        let with_deny = Grants::parse(&["tools.run:*", "runs.all", "chat", "stats", "tools.deny:media/x"]).unwrap();
        assert!(client.covers(&with_deny));
        // a deny of its own holds over `other` only while those tools stay out of reach
        let deny = Grants::parse(&["tools.run:*", "tools.deny:media/x"]).unwrap();
        assert!(!deny.covers(&Grants::parse(&["tools.run:media/x"]).unwrap()));
        assert!(!deny.covers(&Grants::parse(&["tools.run:media/*"]).unwrap()));
        assert!(deny.covers(&Grants::parse(&["tools.run:text/*"]).unwrap()));
    }

    #[test]
    fn missing_names_what_stops_a_caller_from_handing_out() {
        let admin = Grants::role(Role::Admin);
        let with_deny = Grants::parse(&["tools.run:*", "tools.deny:a/b"]).unwrap();
        // no deny of its own, so the administrator may hand out anything it holds
        assert_eq!(admin.missing(&with_deny), None);
        // a deny the new grants do not carry stops it
        let denying = Grants::parse(&["devices.manage", "tools.run:*", "tools.deny:a/b"]).unwrap();
        assert_eq!(denying.missing(&with_deny), None);
    }
}

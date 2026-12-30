//! `shared/api/manifest.schema.json` — the JSON Schema of `verso.json` for editors — matches the `verso-api` manifest
//! types, accepts every manifest in the repository and catches common mistakes.
//! After changing the types: `VERSO_UPDATE_SCHEMA=1 cargo test --test manifest_schema`.

use std::path::PathBuf;

use schemars::generate::SchemaSettings;
use serde_json::{Value, json};
use verso_api::manifest::Manifest;

fn server_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// `shared/` of the repository; dev/run.sh mounts it as `/shared`, where this path leads too.
fn schema_path() -> PathBuf {
    server_dir().join("../../shared/api/manifest.schema.json")
}

fn generated() -> Value {
    let schema = SchemaSettings::draft2020_12().into_generator().into_root_schema_for::<Manifest>();
    serde_json::to_value(schema).unwrap()
}

/// Every `verso.json` under `apps/station/`: the official tools and the examples.
fn manifests() -> Vec<(PathBuf, Value)> {
    let mut found = Vec::new();
    for group in ["tools", "examples"] {
        for entry in std::fs::read_dir(server_dir().join(group)).unwrap() {
            let path = entry.unwrap().path().join("verso.json");
            if path.is_file() {
                let text = std::fs::read_to_string(&path).unwrap();
                found.push((path, serde_json::from_str(&text).unwrap()));
            }
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

fn errors(validator: &jsonschema::Validator, value: &Value) -> Vec<String> {
    validator.iter_errors(value).map(|e| format!("{}: {e}", e.instance_path())).collect()
}

#[test]
fn the_manifest_schema_matches_the_types() {
    let path = schema_path();
    let generated = generated();
    let saved: Option<Value> = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok());
    if saved.as_ref() != Some(&generated) {
        if std::env::var_os("VERSO_UPDATE_SCHEMA").is_some() {
            std::fs::write(&path, serde_json::to_string_pretty(&generated).unwrap() + "\n").unwrap();
        } else {
            panic!(
                "manifest.schema.json differs from verso-api: VERSO_UPDATE_SCHEMA=1 cargo test --test manifest_schema"
            );
        }
    }
}

#[test]
fn the_schema_accepts_every_manifest_and_agrees_with_the_parser() {
    let validator = jsonschema::validator_for(&generated()).unwrap();
    let manifests = manifests();
    assert!(manifests.len() >= 5, "too few manifests found: {}", manifests.len());
    for (path, value) in &manifests {
        let shown = path.strip_prefix(server_dir()).unwrap_or(path);
        assert_eq!(errors(&validator, value), Vec::<String>::new(), "{}", shown.display());
        Manifest::parse(&value.to_string()).unwrap_or_else(|e| panic!("{}: {e}", shown.display()));
    }
    // a reference to the schema is allowed, so an editor can find it
    let mut with_schema = manifests[0].1.clone();
    with_schema["$schema"] = json!("../manifest.schema.json");
    assert_eq!(errors(&validator, &with_schema), Vec::<String>::new());
    Manifest::parse(&with_schema.to_string()).expect("the parser accepts $schema");
}

#[test]
fn the_schema_catches_mistakes() {
    let validator = jsonschema::validator_for(&generated()).unwrap();
    let base = json!({
        "schema_version": 1, "id": "me/tool", "version": "1.0.0", "title": "T", "summary": "S",
        "input": [{"name": "text", "type": "string", "required": true}],
        "executor": {"type": "process", "command": "echo", "args": ["{input.text}", {"if": "text", "args": ["-n"]}]}
    });
    assert_eq!(errors(&validator, &base), Vec::<String>::new());
    Manifest::parse(&base.to_string()).unwrap();

    type Break = fn(&mut Value);
    let broken: [(&str, Break); 13] = [
        ("a typo in a field", |m| m["sumary"] = json!("S")),
        ("schema_version 2", |m| m["schema_version"] = json!(2)),
        ("an id without an author", |m| m["id"] = json!("tool")),
        ("an id with capitals", |m| m["id"] = json!("Me/Tool")),
        ("a version that is not semver", |m| m["version"] = json!("1.0")),
        ("an empty title", |m| m["title"] = json!(" ")),
        ("an unknown platform", |m| m["platforms"] = json!(["beos"])),
        ("a zero timeout", |m| m["timeout_seconds"] = json!(0)),
        ("an unknown field type", |m| m["input"][0]["type"] = json!("text")),
        ("a field name with capitals", |m| m["input"][0]["name"] = json!("Text")),
        ("an unknown executor", |m| m["executor"]["type"] = json!("docker")),
        ("a process without a command", |m| {
            m["executor"].as_object_mut().unwrap().remove("command").map(drop).unwrap()
        }),
        ("a busy exit code of 0", |m| m["executor"]["busy_exit_code"] = json!(0)),
    ];
    for (what, change) in broken {
        let mut manifest = base.clone();
        change(&mut manifest);
        assert!(!validator.is_valid(&manifest), "the schema accepted {what}");
        assert!(Manifest::parse(&manifest.to_string()).is_err(), "the parser accepted {what}");
    }
}

#[test]
fn the_package_ships_the_schema() {
    let deb = std::fs::read_to_string(server_dir().join("dev/deb.sh")).unwrap();
    assert!(deb.contains("manifest.schema.json"), "dev/deb.sh does not install manifest.schema.json");
    assert!(schema_path().is_file());
}

//! `shared/api/openapi.json` matches the server: its schemas are generated from the `verso-api` types, its paths are the
//! routes of `http.rs` and `chat.rs`. After changing the types: `VERSO_UPDATE_OPENAPI=1 cargo test --test openapi`.

use std::collections::BTreeSet;
use std::path::PathBuf;

use schemars::generate::SchemaSettings;
use serde_json::Value;
use verso_api::*;

fn spec_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../../shared/api/openapi.json")
}

fn schemas() -> Value {
    let mut generator =
        SchemaSettings::draft2020_12().with(|s| s.definitions_path = "/components/schemas".into()).into_generator();
    macro_rules! add {
        ($($t:ty),*) => { $( generator.subschema_for::<$t>(); )* };
    }
    add!(
        Capabilities,
        Status,
        ServerStats,
        ToolList,
        DeviceList,
        RevokedDevice,
        Me,
        CreateDevice,
        UpdateDevice,
        Station,
        StartEngine,
        Confirm,
        UpdatePolicy,
        NetworkList,
        UpdateNetwork,
        EngineTemplateList,
        AddEngine,
        CreatedDevice,
        CreatePairing,
        Pairing,
        RedeemPairing,
        ChatRequestList,
        ChatRequestLog,
        RequestOutcome,
        PerfList,
        PerfSample,
        EngineSwitchList,
        EngineSwitch,
        SwitchOutcome,
        LoadList,
        LoadProcess,
        InstalledToolList,
        ToolVersion,
        ActivateTool,
        ToolSettings,
        UpdateToolSettings,
        ToolLlm,
        UpdateToolLlm,
        LlmCatalog,
        LlmGroup,
        LlmTool,
        Upload,
        CreateRun,
        Run,
        RunList,
        CreateBatch,
        StartBatch,
        CreatePipeline,
        ResumePipeline,
        PipelineDraft,
        DraftCheck,
        Pipeline,
        PipelineList,
        Activity,
        PipelineTemplateList,
        Batch,
        BatchList,
        BatchItem,
        Artifact,
        Problem
    );
    let mut schemas = Value::Object(generator.take_definitions(true).into_iter().collect());
    drop_empty_enums(&mut schemas);
    schemas
}

/// A skipped `Unknown` variant leaves `{"enum": []}` among the variants of a documented enum.
fn drop_empty_enums(value: &mut Value) {
    match value {
        Value::Object(map) => {
            if let Some(Value::Array(variants)) = map.get_mut("oneOf") {
                variants.retain(|v| v.get("enum") != Some(&Value::Array(vec![])));
            }
            map.values_mut().for_each(drop_empty_enums);
        }
        Value::Array(items) => items.iter_mut().for_each(drop_empty_enums),
        _ => {}
    }
}

/// `(method, path)` of every route, from the router source: `/admin` and `/api/v1` nests, chat under `/v1`, `/mcp`.
fn routes() -> BTreeSet<(String, String)> {
    let http = include_str!("../src/http.rs");
    let chat = include_str!("../src/chat.rs");
    let admin_end = http.find("let api = ").unwrap();
    let mut found = BTreeSet::new();
    let mut scan = |source: &str, prefix: &dyn Fn(usize, &str) -> String| {
        for (at, _) in source.match_indices(".route(\"") {
            let rest = &source[at + 8..];
            let (path, rest) = rest.split_once('"').unwrap();
            let end = [rest.find('\n'), rest.find(".route(")].into_iter().flatten().min();
            let call = &rest[..end.unwrap_or(rest.len())];
            for method in ["get", "post", "delete", "put", "patch"] {
                if call.contains(&format!("{method}(")) {
                    found.insert((method.to_string(), prefix(at, path)));
                }
            }
        }
    };
    scan(http, &|at, path| match path {
        "/health" | "/api/v1/pairings/redeem" | "/mcp" => path.into(),
        _ if at < admin_end => format!("/api/v1/admin{path}"),
        _ => format!("/api/v1{path}"),
    });
    scan(chat, &|_, path| format!("/v1{path}"));
    found
}

fn refs(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            if let Some(Value::String(r)) = map.get("$ref") {
                out.push(r.clone());
            }
            map.values().for_each(|v| refs(v, out));
        }
        Value::Array(items) => items.iter().for_each(|v| refs(v, out)),
        _ => {}
    }
}

#[test]
fn openapi_matches_the_server() {
    let mut spec: Value = serde_json::from_str(&std::fs::read_to_string(spec_path()).unwrap()).unwrap();
    let generated = schemas();
    if spec["components"]["schemas"] != generated {
        if std::env::var_os("VERSO_UPDATE_OPENAPI").is_some() {
            spec["components"]["schemas"] = generated;
            std::fs::write(spec_path(), serde_json::to_string_pretty(&spec).unwrap() + "\n").unwrap();
        } else {
            panic!("openapi.json schemas differ from verso-api: VERSO_UPDATE_OPENAPI=1 cargo test --test openapi");
        }
    }

    let documented: BTreeSet<_> = spec["paths"]
        .as_object()
        .unwrap()
        .iter()
        .flat_map(|(path, item)| item.as_object().unwrap().keys().map(move |m| (m.clone(), path.clone())))
        .filter(|(method, _)| method != "parameters")
        .collect();
    let routes = routes();
    assert!(routes.len() > 25, "the route scan found too little: {routes:?}");
    assert_eq!(documented, routes, "openapi.json paths and the router differ");

    let mut found = Vec::new();
    refs(&spec, &mut found);
    for r in found {
        let name = r.strip_prefix("#/components/").unwrap_or_else(|| panic!("external $ref {r}"));
        let (kind, name) = name.split_once('/').unwrap();
        assert!(spec["components"][kind].get(name).is_some(), "$ref {r} does not resolve");
    }
}

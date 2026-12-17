//! The app's native client depends on reqwest and Axum. Generate just the
//! authenticated settings read for workerd from the same service contract.
use serde_json::Value;
use std::{env, fmt::Write, fs, path::PathBuf};

fn main() {
    let source = "../../contracts/generated/o11y.ir.json";
    println!("cargo:rerun-if-changed={source}");
    let ir: Value = serde_json::from_slice(&fs::read(source).unwrap()).unwrap();
    let get = ir["services"][0]["endpoints"]
        .as_array()
        .unwrap()
        .iter()
        .find(|op| op["name"] == "get_forwarder_settings")
        .unwrap();
    assert_eq!(get["method"], "GET");
    assert_eq!(get["auth"], "bearer");
    assert_eq!(get["response"], "ForwarderSettings");
    let url = format!(
        "{}{}",
        ir["server"].as_str().unwrap(),
        get["path"].as_str().unwrap()
    );
    let mut output = format!(
        r#"
        #[cfg(target_arch = "wasm32")]
        pub async fn get_forwarder_settings(token: &str) -> worker::Result<Settings> {{
            let bytes = crate::edge::get_json({url:?}, token).await?;
            Settings::parse(&bytes).ok_or_else(|| "invalid settings".into())
        }}
    "#
    );
    for (name, ty) in [
        ("ForwarderSettings", "Settings"),
        ("ForwarderRoute", "Route"),
        ("ForwarderKey", "Jwk"),
    ] {
        let schema = &ir["schemas"][format!("o11y.{name}")];
        let fields = schema["properties"].as_object().unwrap();
        assert_eq!(schema["required"].as_array().unwrap().len(), fields.len());
        writeln!(
            output,
            "#[derive(Deserialize)] #[serde(deny_unknown_fields)] pub struct {ty} {{"
        )
        .unwrap();
        for (field, spec) in fields {
            let field_type = match spec["type"].as_str() {
                Some("string") => "String",
                Some("array") => match spec["items"]["$ref"].as_str().unwrap() {
                    "#/components/schemas/o11y.ForwarderRoute" => "Vec<Route>",
                    // Deserialize through TryFrom<Jwk> to validate and cache curve points.
                    "#/components/schemas/o11y.ForwarderKey" => "Vec<PublicKey>",
                    "#/components/schemas/o11y.Signal" => "Vec<Signal>",
                    other => panic!("unsupported settings reference {other}"),
                },
                _ => panic!("unsupported settings field {name}.{field}"),
            };
            writeln!(output, "pub {field}: {field_type},").unwrap();
        }
        writeln!(output, "}}").unwrap();
    }
    fs::write(
        PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("settings.rs"),
        output,
    )
    .unwrap();
}

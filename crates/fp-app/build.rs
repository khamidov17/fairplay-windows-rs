use std::{env, fs, path::PathBuf};

const KEYS: &[(&str, &str)] = &[
    ("FAIRPLAY_SERVER", "ServerUrl"),
    ("FAIRPLAY_APP_KEY", "AppKey"),
    ("FAIRPLAY_NATIVE_EXIT_PUBLIC_KEY", "NativeExitPublicKey"),
    (
        "FAIRPLAY_NATIVE_LOCK_SIGNING_PUBLIC_KEY",
        "NativeLockSigningPublicKey",
    ),
    ("FAIRPLAY_WATCHDOG_SHA256", "WatchdogSha256"),
];

fn main() {
    for name in KEYS.iter().map(|(n, _)| *n).chain([
        "FAIRPLAY_PINS",
        "FAIRPLAY_REQUIRE_SEPARATE_DESKTOP",
        "FAIRPLAY_BUILD_JSON",
        "FAIRPLAY_VERSION",
    ]) {
        println!("cargo:rerun-if-env-changed={name}");
    }
    let json = match env::var("FAIRPLAY_BUILD_JSON") {
        Ok(raw) if !raw.is_empty() => Some(raw),
        _ => compose(),
    };
    let literal = match json {
        Some(raw) => format!("Some({:?})", raw),
        None => "None".to_owned(),
    };
    let out = PathBuf::from(env::var("OUT_DIR").unwrap()).join("embedded.rs");
    let version = env::var("FAIRPLAY_VERSION").unwrap_or_else(|_| "0.9.0".into());
    let parts: Vec<_> = version.split('.').collect();
    assert!(
        (3..=4).contains(&parts.len())
            && parts.iter().all(|part| !part.is_empty()
                && part.bytes().all(|byte| byte.is_ascii_digit())
                && part.parse::<u16>().is_ok()),
        "FAIRPLAY_VERSION must contain three or four numeric components bounded to 65535"
    );
    fs::write(
        out,
        format!("pub const EMBEDDED_RELEASE_JSON: Option<&str> = {literal};\npub const EMBEDDED_APP_VERSION: &str = {version:?};\n"),
    )
    .unwrap();
}

fn compose() -> Option<String> {
    let app_key = env::var("FAIRPLAY_APP_KEY")
        .ok()
        .filter(|v| !v.is_empty())?;
    let mut map = serde_json::Map::new();
    for (name, field) in KEYS {
        if *name == "FAIRPLAY_APP_KEY" {
            continue;
        }
        if let Ok(value) = env::var(name)
            && !value.is_empty()
        {
            map.insert((*field).into(), value.into());
        }
    }
    map.insert("AppKey".into(), app_key.into());
    let pins: Vec<String> = env::var("FAIRPLAY_PINS")
        .unwrap_or_else(|_| default_pins().to_owned())
        .split(',')
        .map(|pin| pin.trim().to_owned())
        .filter(|pin| !pin.is_empty())
        .collect();
    map.insert("Pins".into(), pins.into());
    map.entry("ServerUrl")
        .or_insert_with(|| "https://dku.speakupai.uz".into());
    map.insert("RequireSignedVerdicts".into(), true.into());
    map.insert(
        "RequireSeparateDesktop".into(),
        (env::var("FAIRPLAY_REQUIRE_SEPARATE_DESKTOP").as_deref() == Ok("true")).into(),
    );
    Some(serde_json::Value::Object(map).to_string())
}

fn default_pins() -> &'static str {
    "lrzsBiZJdvN0YHeazyjFp8/oo8Cq4RqP/O4FwL3fCMY=,aXKbjhWobvwXelevtxcd/GSt0owvyozxUH40RTzLFHA=,2UdDKr3nt/qQ/C5rWRAbEoDg4cfk5A+jxoh//1en9M8=,NNinPuII2bzbDZVlIJNLTkDmlIJZbotvc8hCawEKb0g=,NJ36QFjF4mMSOzmK55VXPE4TE8g/5o+TVWzV6AMbPH0="
}

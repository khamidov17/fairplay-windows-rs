//! Embeds the immutable release configuration at compile time (C# `fairplay-build.json`).
//!
//! The release workflow points `FAIRPLAY_RELEASE_CONFIG_FILE` at the generated JSON. Without it the
//! embedded text is empty, so a build made without release configuration is "not configured" and
//! the app refuses to run: nothing a student can change on disk or in the environment decides it.

use std::{env, fs, path::PathBuf};

const MAX_CONFIG_BYTES: usize = 65_536;

fn main() {
    println!("cargo:rerun-if-env-changed=FAIRPLAY_RELEASE_CONFIG_FILE");
    println!("cargo:rerun-if-changed=build.rs");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"))
        .join("release-config.json");
    let body = match env::var_os("FAIRPLAY_RELEASE_CONFIG_FILE").filter(|path| !path.is_empty()) {
        Some(path) => {
            let path = PathBuf::from(path);
            println!("cargo:rerun-if-changed={}", path.display());
            let text = fs::read_to_string(&path).unwrap_or_else(|error| {
                panic!(
                    "FAIRPLAY_RELEASE_CONFIG_FILE {} is unreadable: {error}",
                    path.display()
                )
            });
            assert!(
                !text.trim().is_empty() && text.len() <= MAX_CONFIG_BYTES,
                "FAIRPLAY_RELEASE_CONFIG_FILE must hold 1..={MAX_CONFIG_BYTES} bytes of JSON"
            );
            text
        }
        None => String::new(),
    };
    fs::write(out, body).expect("the release configuration can be written to OUT_DIR");
}

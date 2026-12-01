//! Build-time settings for official builds: the Google desktop client used for Drive backups
//! when the admin did not register their own (`DSE_GOOGLE_CLIENT_ID`, `DSE_GOOGLE_CLIENT_SECRET`).
//!
//! They come from the environment (CI secrets) or, for local builds, from the repository's `.env`,
//! which is never committed. Without them the engine builds fine and Drive asks for the admin's
//! own client, as before.

use std::path::Path;

const KEYS: [&str; 4] = ["DSE_GOOGLE_CLIENT_ID", "DSE_GOOGLE_CLIENT_SECRET", "DSE_UPDATE_REPO", "DSE_UPDATE_TOKEN"];

fn main() {
    let env_file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.env");
    println!("cargo:rerun-if-changed={}", env_file.display());
    for key in KEYS {
        println!("cargo:rerun-if-env-changed={key}");
        if std::env::var_os(key).is_some_and(|v| !v.is_empty()) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&env_file) else { continue };
        let value = text.lines().find_map(|line| {
            // Notepad may save UTF-8 with a byte order mark
            let (k, v) = line.trim_start_matches('\u{feff}').trim().split_once('=')?;
            (k.trim() == key).then(|| v.trim().trim_matches('"').to_owned())
        });
        if let Some(value) = value.filter(|v| !v.is_empty()) {
            println!("cargo:rustc-env={key}={value}");
        }
    }
}

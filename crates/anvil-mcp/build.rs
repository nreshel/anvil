//! Puts Anvil's own registrations with services into the build, if there are
//! any: see `sign-in/README.md`. They aren't in the repository.

use std::error::Error;
use std::path::Path;
use std::{env, fs};

use serde_json::Value;

/// The services in `src/known.rs`.
const SERVICES: [&str; 1] = ["google"];

fn main() -> Result<(), Box<dyn Error>> {
    // The folder is always there. A file that isn't would make cargo build
    // this again every time.
    println!("cargo::rerun-if-changed=sign-in");
    let mut apps = String::new();
    for service in SERVICES {
        let variable = format!("ANVIL_SIGN_IN_{}", service.to_uppercase());
        println!("cargo::rerun-if-env-changed={variable}");
        let file = format!("sign-in/{service}.json");
        let (from, text) = match env::var(&variable) {
            Ok(text) if !text.trim().is_empty() => (variable, text),
            _ => match fs::read_to_string(&file) {
                Ok(text) => (file, text),
                Err(_) => continue,
            },
        };
        match read(&text) {
            Some((id, secret)) => apps.push_str(&format!("({service:?}, {id:?}, {secret:?}),")),
            // Never what's in it: it has a secret.
            None => println!(
                "cargo::error={from} has no client_id. It should be the JSON file you download \
                 when you register Anvil there."
            ),
        }
    }
    let code = format!("&[{apps}]");
    fs::write(Path::new(&env::var("OUT_DIR")?).join("apps.rs"), code)?;
    Ok(())
}

/// `client_id` and `client_secret`, as Google writes them: in an object
/// called "installed" or "web". Or without one.
fn read(text: &str) -> Option<(String, Option<String>)> {
    let file: Value = serde_json::from_str(text).ok()?;
    let app = ["installed", "web"].iter().find_map(|kind| file.get(kind));
    let app = app.unwrap_or(&file);
    let text = |name: &str| {
        let text = app[name].as_str()?.trim();
        (!text.is_empty()).then(|| text.to_string())
    };
    Some((text("client_id")?, text("client_secret")))
}

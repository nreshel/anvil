//! Keys a tool server needs, like an API key or a token.
//!
//! They're kept in the system's own key store: the Keychain on a Mac,
//! Credential Manager on Windows, the Secret Service on Linux. Never in the
//! plugin's files: its `.mcp.json` says `${BRAVE_API_KEY}`, and the key is put
//! in only when the server starts ([`super::Plugin::connection`]).
//!
//! Each key belongs to one plugin, as `<plugin>/<NAME>`, and goes when the
//! plugin does.

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

/// What the system's key store lists them under.
const SERVICE: &str = "Anvil tool servers";

/// Keys kept in this process only, instead of in the system's store. Some
/// while testing: tests shouldn't touch your real key store.
static MEMORY: Mutex<Option<BTreeMap<String, String>>> = Mutex::new(None);

/// From now on, this process keeps keys in its memory only. For tests.
pub fn keep_in_memory() {
    let mut memory = MEMORY.lock().unwrap_or_else(PoisonError::into_inner);
    memory.get_or_insert_default();
}

/// Runs `work` on the keys in memory, if that's where they're kept.
fn in_memory<T>(work: impl FnOnce(&mut BTreeMap<String, String>) -> T) -> Option<T> {
    if cfg!(test) {
        keep_in_memory();
    }
    let mut memory = MEMORY.lock().unwrap_or_else(PoisonError::into_inner);
    memory.as_mut().map(work)
}

fn account(plugin: &str, name: &str) -> String {
    format!("{plugin}/{name}")
}

fn entry(plugin: &str, name: &str) -> keyring::Result<keyring::Entry> {
    keyring::Entry::new(SERVICE, &account(plugin, name))
}

/// Keeps `value` as the key `name` of `plugin`, in place of an older one.
pub fn save(plugin: &str, name: &str, value: &str) -> Result<(), String> {
    let kept = in_memory(|keys| keys.insert(account(plugin, name), value.to_string()));
    if kept.is_some() {
        return Ok(());
    }
    entry(plugin, name)
        .and_then(|entry| entry.set_password(value))
        .map_err(|error| format!("the system's key store didn't take {name}: {error}"))
}

/// The key `name` of `plugin`, if one was kept.
pub fn get(plugin: &str, name: &str) -> Option<String> {
    if let Some(found) = in_memory(|keys| keys.get(&account(plugin, name)).cloned()) {
        return found;
    }
    match entry(plugin, name).and_then(|entry| entry.get_password()) {
        Ok(key) => Some(key),
        Err(keyring::Error::NoEntry) => None,
        Err(error) => {
            tracing::debug!(%error, name, "a key couldn't be read");
            None
        }
    }
}

/// Deletes these keys of `plugin`. Those that aren't there don't matter.
pub fn forget(plugin: &str, names: &[String]) {
    for name in names {
        if in_memory(|keys| keys.remove(&account(plugin, name))).is_some() {
            continue;
        }
        match entry(plugin, name).and_then(|entry| entry.delete_credential()) {
            Ok(()) | Err(keyring::Error::NoEntry) => {}
            Err(error) => tracing::warn!(%error, name, "a key couldn't be deleted"),
        }
    }
}

/// What the key store lists Anvil's own secrets under, like your email's
/// app password: apart from the plugins', so no plugin can share a name.
const OWN: &str = "Anvil";

/// Where Anvil's own secret `name` is kept, in memory (`own:` in front).
fn own(name: &str) -> String {
    format!("own:{name}")
}

/// Keeps Anvil's own secret `name`, in place of an older one.
pub fn save_own(name: &str, value: &str) -> Result<(), String> {
    if in_memory(|keys| keys.insert(own(name), value.to_string())).is_some() {
        return Ok(());
    }
    keyring::Entry::new(OWN, name)
        .and_then(|entry| entry.set_password(value))
        .map_err(|error| format!("the system's key store didn't take it: {error}"))
}

/// Anvil's own secret `name`, if one was kept.
pub fn get_own(name: &str) -> Option<String> {
    if let Some(found) = in_memory(|keys| keys.get(&own(name)).cloned()) {
        return found;
    }
    match keyring::Entry::new(OWN, name).and_then(|entry| entry.get_password()) {
        Ok(key) => Some(key),
        Err(keyring::Error::NoEntry) => None,
        Err(error) => {
            tracing::debug!(%error, name, "a secret couldn't be read");
            None
        }
    }
}

/// Deletes Anvil's own secret `name`, if it's there.
pub fn forget_own(name: &str) {
    if in_memory(|keys| keys.remove(&own(name))).is_some() {
        return;
    }
    match keyring::Entry::new(OWN, name).and_then(|entry| entry.delete_credential()) {
        Ok(()) | Err(keyring::Error::NoEntry) => {}
        Err(error) => tracing::warn!(%error, name, "a secret couldn't be deleted"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_kept_per_plugin_and_forgotten() {
        save("keys-test-a", "TOKEN", "one").unwrap();
        save("keys-test-b", "TOKEN", "two").unwrap();
        save("keys-test-a", "TOKEN", "three").unwrap();
        assert_eq!(get("keys-test-a", "TOKEN").as_deref(), Some("three"));
        forget("keys-test-a", &["TOKEN".into(), "OTHER".into()]);
        assert_eq!(get("keys-test-a", "TOKEN"), None);
        assert_eq!(get("keys-test-b", "TOKEN").as_deref(), Some("two"));
    }

    #[test]
    fn anvils_own_secrets_are_apart_from_the_plugins() {
        save("own", "x", "a plugin's").unwrap();
        save_own("x", "Anvil's").unwrap();
        assert_eq!(get_own("x").as_deref(), Some("Anvil's"));
        assert_eq!(get("own", "x").as_deref(), Some("a plugin's"));
        forget_own("x");
        assert_eq!(get_own("x"), None);
        assert_eq!(get("own", "x").as_deref(), Some("a plugin's"));
    }
}

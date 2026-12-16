//! Keys a tool server needs, like an API key or a token.
//!
//! They're kept in the system's own key store: the Keychain on a Mac or an
//! iPhone, Credential Manager on Windows, the Secret Service on Linux. Never in the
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

#[cfg(not(target_os = "ios"))]
fn entry(plugin: &str, name: &str) -> keyring::Result<keyring::Entry> {
    keyring::Entry::new(SERVICE, &account(plugin, name))
}

/// On an iPhone the keychain is the one that uses data protection, which
/// `keyring` doesn't pick by itself: it's set up here, once.
#[cfg(target_os = "ios")]
fn entry(plugin: &str, name: &str) -> keyring::Result<keyring_core::Entry> {
    static STORE: std::sync::Once = std::sync::Once::new();
    STORE.call_once(
        || match apple_native_keyring_store::protected::Store::new() {
            Ok(store) => keyring_core::set_default_store(store),
            Err(error) => tracing::warn!(%error, "the keychain can't keep keys"),
        },
    );
    keyring_core::Entry::new(SERVICE, &account(plugin, name))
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
}

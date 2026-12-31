//! Keys a tool server needs, like an API key or a token.
//!
//! They're kept in the system's own key store: the Keychain on a Mac or an
//! iPhone, Credential Manager on Windows, the Secret Service on Linux. Never in the
//! plugin's files: its `.mcp.json` says `${BRAVE_API_KEY}`, and the key is put
//! in only when the server starts ([`super::Plugin::connection`]).
//!
//! Each key belongs to one plugin, as `<plugin>/<NAME>`, and goes when the
//! plugin does. So does your sign-in to a server on the web ([`sign_in`]).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use anvil_mcp::{Keep, Keeper};

/// What the system's key store lists the keys under.
const KEYS: &str = "Anvil tool servers";
/// And your sign-ins. Apart from the keys: a plugin's settings can name any
/// of its keys to have it filled in, and a sign-in is never for that.
const SIGN_INS: &str = "Anvil sign-ins";

/// Keys kept in this process only, instead of in the system's store. Some
/// while testing: tests shouldn't touch your real key store.
static MEMORY: Mutex<Option<BTreeMap<String, String>>> = Mutex::new(None);

/// From now on, this process keeps keys in its memory only. For tests.
pub fn keep_in_memory() {
    let mut memory = MEMORY.lock().unwrap_or_else(PoisonError::into_inner);
    memory.get_or_insert_default();
}

/// One place in the key store.
struct Place {
    service: &'static str,
    account: String,
}

impl Place {
    fn key(plugin: &str, name: &str) -> Self {
        Self {
            service: KEYS,
            account: format!("{plugin}/{name}"),
        }
    }

    /// Runs `work` on the keys in memory, if that's where they're kept, with
    /// this one's name there.
    fn in_memory<T>(
        &self,
        work: impl FnOnce(&mut BTreeMap<String, String>, String) -> T,
    ) -> Option<T> {
        if cfg!(test) {
            keep_in_memory();
        }
        let mut memory = MEMORY.lock().unwrap_or_else(PoisonError::into_inner);
        let name = format!("{}/{}", self.service, self.account);
        memory.as_mut().map(|keys| work(keys, name))
    }

    #[cfg(not(target_os = "ios"))]
    fn entry(&self) -> keyring::Result<keyring::Entry> {
        keyring::Entry::new(self.service, &self.account)
    }

    /// On an iPhone the keychain is the one that uses data protection, which
    /// `keyring` doesn't pick by itself: it's set up here, once.
    #[cfg(target_os = "ios")]
    fn entry(&self) -> keyring::Result<keyring_core::Entry> {
        static STORE: std::sync::Once = std::sync::Once::new();
        STORE.call_once(
            || match apple_native_keyring_store::protected::Store::new() {
                Ok(store) => keyring_core::set_default_store(store),
                Err(error) => tracing::warn!(%error, "the keychain can't keep keys"),
            },
        );
        keyring_core::Entry::new(self.service, &self.account)
    }

    fn save(&self, value: &str) -> Result<(), String> {
        let kept = self.in_memory(|keys, name| keys.insert(name, value.to_string()));
        if kept.is_some() {
            return Ok(());
        }
        self.entry()
            .and_then(|entry| entry.set_password(value))
            .map_err(|error| error.to_string())
    }

    fn get(&self) -> Option<String> {
        if let Some(found) = self.in_memory(|keys, name| keys.get(&name).cloned()) {
            return found;
        }
        match self.entry().and_then(|entry| entry.get_password()) {
            Ok(key) => Some(key),
            Err(keyring::Error::NoEntry) => None,
            Err(error) => {
                tracing::debug!(%error, self.account, "a key couldn't be read");
                None
            }
        }
    }

    /// One that isn't there doesn't matter.
    fn forget(&self) {
        if self.in_memory(|keys, name| keys.remove(&name)).is_some() {
            return;
        }
        match self.entry().and_then(|entry| entry.delete_credential()) {
            Ok(()) | Err(keyring::Error::NoEntry) => {}
            Err(error) => tracing::warn!(%error, self.account, "a key couldn't be deleted"),
        }
    }
}

/// Keeps `value` as the key `name` of `plugin`, in place of an older one.
pub fn save(plugin: &str, name: &str, value: &str) -> Result<(), String> {
    let saved = Place::key(plugin, name).save(value);
    saved.map_err(|why| format!("the system's key store didn't take {name}: {why}"))
}

/// The key `name` of `plugin`, if one was kept.
pub fn get(plugin: &str, name: &str) -> Option<String> {
    Place::key(plugin, name).get()
}

/// Deletes these keys of `plugin`. Those that aren't there don't matter.
pub fn forget(plugin: &str, names: &[String]) {
    for name in names {
        Place::key(plugin, name).forget();
    }
}

/// Where your sign-in to a plugin's `server` is kept.
pub fn sign_in(plugin: &str, server: &str) -> Keeper {
    Arc::new(SignIn {
        plugin: plugin.into(),
        server: server.into(),
    })
}

struct SignIn {
    plugin: String,
    server: String,
}

/// How much of a sign-in goes in one place, in characters. Windows takes
/// 2560 bytes at two a character, and some services' tokens are longer. One
/// place elsewhere: a Mac may ask you about each.
const PIECE: usize = if cfg!(any(windows, test)) {
    1200
} else {
    usize::MAX
};

impl SignIn {
    fn place(&self, piece: usize) -> Place {
        Place {
            service: SIGN_INS,
            account: match piece {
                0 => format!("{}/{}", self.plugin, self.server),
                more => format!("{}/{}/{}", self.plugin, more + 1, self.server),
            },
        }
    }

    /// How many pieces there are, and the first.
    fn first(&self) -> Option<(usize, String)> {
        let first = self.place(0).get()?;
        let (pieces, text) = first.split_once(' ')?;
        Some((pieces.parse().ok()?, text.to_string()))
    }
}

impl Keep for SignIn {
    fn load(&self) -> Option<String> {
        let (pieces, mut text) = self.first()?;
        for piece in 1..pieces {
            text.push_str(&self.place(piece).get()?);
        }
        Some(text)
    }

    fn save(&self, text: &str) -> Result<(), String> {
        let before = self.first().map_or(0, |(pieces, _)| pieces);
        let letters: Vec<char> = text.chars().collect();
        let pieces: Vec<String> = letters.chunks(PIECE).map(|p| p.iter().collect()).collect();
        // The first says how many there are, so it goes last.
        for (index, piece) in pieces.iter().enumerate().rev() {
            let saved = if index == 0 {
                self.place(0).save(&format!("{} {piece}", pieces.len()))
            } else {
                self.place(index).save(piece)
            };
            saved.map_err(|why| format!("the system's key store didn't take it: {why}"))?;
        }
        for index in pieces.len()..before {
            self.place(index).forget();
        }
        Ok(())
    }

    fn clear(&self) {
        let pieces = self.first().map_or(1, |(pieces, _)| pieces);
        for piece in 0..pieces {
            self.place(piece).forget();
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

    #[test]
    fn a_long_sign_in_is_kept_in_pieces() {
        let one = sign_in("keys-test-c", "docs");
        let other = sign_in("keys-test-c", "mail");
        assert_eq!(one.load(), None);
        other.save("other").unwrap();
        for text in ["é ".repeat(2000), "short".into(), "x".repeat(1200)] {
            one.save(&text).unwrap();
            assert_eq!(one.load(), Some(text));
        }
        // Not something a plugin's settings can ask for.
        assert_eq!(get("keys-test-c", "docs"), None);
        one.save(&"y".repeat(5000)).unwrap();
        one.clear();
        assert_eq!(one.load(), None);
        assert_eq!(other.load().as_deref(), Some("other"));
        let left = |keys: &mut BTreeMap<String, String>, _| {
            let ours = keys.keys().filter(|name| name.contains("keys-test-c"));
            ours.count()
        };
        assert_eq!(Place::key("", "").in_memory(left), Some(1));
    }
}

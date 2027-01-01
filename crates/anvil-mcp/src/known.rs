//! Services that only take apps they know, where Anvil can be registered.
//!
//! A build may have Anvil's own client ID for one (`sign-in/README.md`).
//! It's only for the servers listed here, by their whole address. Any server
//! can say "sign in at Google": with Anvil's name on that page, it would be
//! handed a token to your calendar.

/// A server we know the sign-in of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Known {
    /// Whose registration it takes, as in [`APPS`].
    pub service: &'static str,
    pub server: &'static str,
    /// Who does its sign-ins.
    pub issuer: &'static str,
    /// What to ask for. Some servers list all there is.
    pub scopes: &'static [&'static str],
}

const KNOWN: [Known; 1] = [Known {
    service: "google",
    server: "https://calendarmcp.googleapis.com/mcp/v1",
    issuer: "https://accounts.google.com",
    // The ones Google's guide to this server names.
    scopes: &[
        "https://www.googleapis.com/auth/calendar.calendarlist.readonly",
        "https://www.googleapis.com/auth/calendar.events",
        "https://www.googleapis.com/auth/calendar.events.freebusy",
        "https://www.googleapis.com/auth/calendar.events.readonly",
    ],
}];

/// A service, Anvil's client ID there, and its secret.
type Registered = (&'static str, &'static str, Option<&'static str>);

/// What this build has: `build.rs` writes it.
const APPS: &[Registered] = include!(concat!(env!("OUT_DIR"), "/apps.rs"));

pub(crate) fn known(url: &str) -> Option<Known> {
    #[cfg(test)]
    if let Some((known, _)) = testing::added(url) {
        return Some(known);
    }
    KNOWN.into_iter().find(|known| known.server == url)
}

impl Known {
    /// Anvil's own registration there, if this build has one.
    pub(crate) fn app(&self) -> Option<crate::App> {
        #[cfg(test)]
        if let Some((_, app)) = testing::added(self.server) {
            return app;
        }
        let (_, id, secret) = APPS.iter().find(|(service, ..)| *service == self.service)?;
        Some(crate::App {
            id: id.to_string(),
            secret: secret.map(str::to_string),
        })
    }

    pub(crate) fn is_done_by(&self, issuer: Option<&str>) -> bool {
        issuer.is_some_and(|issuer| issuer.trim_end_matches('/') == self.issuer)
    }
}

/// Its tools only work once you sign in, even if it doesn't say so at first.
pub fn wants_sign_in(url: &str) -> bool {
    known(url).is_some()
}

/// Everyone can sign in to it with this build: it takes any app, or knows
/// Anvil.
pub fn lets_anvil_in(url: &str) -> bool {
    known(url).is_none_or(|known| known.app().is_some())
}

/// Adds a known server, for tests.
#[cfg(test)]
pub(crate) mod testing {
    use std::sync::{Mutex, PoisonError};

    use super::Known;
    use crate::App;

    static ADDED: Mutex<Vec<(Known, Option<App>)>> = Mutex::new(Vec::new());

    pub(super) fn added(url: &str) -> Option<(Known, Option<App>)> {
        let added = ADDED.lock().unwrap_or_else(PoisonError::into_inner);
        added.iter().find(|(known, _)| known.server == url).cloned()
    }

    pub(crate) fn add(server: &str, issuer: &str, scope: &str, app: Option<App>) {
        // Leaked: there are a few, and the process ends with the tests.
        let forever = |text: &str| -> &'static str { Box::leak(text.to_string().into()) };
        let known = Known {
            service: "a test",
            server: forever(server),
            issuer: forever(issuer),
            scopes: Box::leak(Box::new([forever(scope)])),
        };
        let mut added = ADDED.lock().unwrap_or_else(PoisonError::into_inner);
        added.push((known, app));
    }
}

//! Remote mode: your phone uses Anvil on your computer, over your own
//! network or Tailscale: the computer's bigger models, its projects, and
//! Developer mode, with the same approvals.
//!
//! You pair them once with a QR code ([`pairing`]). After that the phone
//! talks HTTPS to the computer ([`Server`]), trusting only the certificate
//! the QR code named, and signs in with a key of its own. Nothing goes
//! through anyone else's servers.

mod attachments;
mod client;
pub mod pairing;
pub mod protocol;
#[cfg(feature = "server")]
mod received;
#[cfg(feature = "server")]
mod server;
#[cfg(feature = "server")]
mod tailnet;
mod tls;

pub use attachments::{MOST_BYTES, MOST_FILES};
pub use client::Client;
pub use pairing::{Computer, Link, PORT};
#[cfg(feature = "server")]
pub use received::Received;
#[cfg(feature = "server")]
pub use server::{Call, Desk, Phone, Reply, Server, local_name};
pub use tls::fingerprint;

/// What went wrong, in words to show.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RemoteError {
    #[error("{0}")]
    Link(String),
    #[error(
        "{0} can't be reached. Is Anvil open there, with phones allowed in its Settings, and is this phone on the same network or Tailscale?"
    )]
    Unreachable(String),
    #[error("Something at {0}'s address isn't the computer you paired with, so nothing was sent.")]
    NotThatComputer(String),
    #[error("This phone isn't paired with {0} any more: pair it again.")]
    NotPaired(String),
    #[error("{0}")]
    Refused(String),
    #[error("{0}")]
    Other(String),
}

#[cfg(all(test, feature = "server"))]
mod tests;

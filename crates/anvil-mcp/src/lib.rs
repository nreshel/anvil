//! Tools from outside Anvil.
//!
//! The Model Context Protocol (MCP) is how a program offers tools to a model:
//! it says which tools it has, each with a schema, and runs them when asked.
//! Such a program is a *server*, even when it runs on this computer and only
//! talks to us through its input and output.
//!
//! - [`config`]: reads a `.mcp.json`, the file plugins and other apps use to
//!   say which servers to start.
//! - [`server`]: starts one or connects to it, asks for its tools, calls them.
//! - [`schema`]: makes a tool's schema small and plain enough for a grammar.
//! - [`sign_in`]: signs in to a server through your browser, and stays so.
//! - [`web`]: web search. It's built from two public servers that search and
//!   read pages, but with Anvil's own two tools in front.
//! - [`registry`]: searches the MCP Registry, a public list of servers.
//!
//! Like anvil-tools, this crate knows nothing about the agent or the window.

pub mod config;
mod known;
pub mod registry;
pub mod schema;
pub mod server;
pub mod sign_in;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod web;

pub use config::{Connection, ServerSpec};
pub use known::{lets_anvil_in, wants_sign_in};
pub use server::{Limits, Server, Tool, find_program};
pub use sign_in::{App, InMemory, Keep, Keeper, sign_in};
pub use web::{Provider, Web};

/// What can go wrong with a server.
///
/// People read these (why a plugin's tools are missing) and so does the model
/// (why its call failed), so each one says what is so in plain words.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum McpError {
    #[error("{0} isn't installed on this computer, or isn't on the PATH")]
    NotFound(String),
    /// The settings use a variable that has no value.
    #[error("it needs the environment variable {0}, which isn't set")]
    Missing(String),
    #[error("{0}")]
    Address(String),
    #[error("it couldn't be started: {0}")]
    Start(String),
    /// Nobody signed in, or that ended.
    #[error("it wants you to sign in")]
    SignIn,
    #[error("it has no sign-in that Anvil knows. It may want a key in its settings")]
    NoSignIn,
    /// It doesn't take apps it hasn't met: see [`App`].
    #[error("it only takes apps that are registered with it, so it needs a client ID")]
    NeedsApp,
    #[error("the sign-in didn't work: {0}")]
    NotSignedIn(String),
    #[error("no answer after {0} s")]
    Slow(u64),
    #[error("the connection broke: {0}")]
    Lost(String),
    /// It answered, and the answer is an error. Its own words.
    #[error("{0}")]
    Refused(String),
    #[error("stopped by the user")]
    Cancelled,
}

/// The start of `text`, at most `max` characters, and how many were left out.
pub(crate) fn start_of(text: &str, max: usize) -> (&str, usize) {
    match text.char_indices().nth(max) {
        Some((end, _)) => (&text[..end], text[end..].chars().count()),
        None => (text, 0),
    }
}

//! From anvil.toml to the settings each crate takes.
//!
//! The command line and the window (Milestone 9) start agents the same way,
//! so this lives in a library both use, not in the `anvil` binary: a binary
//! crate's code can't be used by another crate. The same goes for opening the
//! task's model (`route` and `models`).
//!
//! Without the `desktop` feature only the model list and the tuner are left
//! (`first_run`), for a phone: there the model runs inside the app.

pub mod cores;
pub mod first_run;
#[cfg(feature = "desktop")]
pub mod models;
#[cfg(feature = "desktop")]
pub mod power;
#[cfg(feature = "desktop")]
mod prompt_cache;
#[cfg(feature = "desktop")]
pub mod route;
#[cfg(feature = "desktop")]
mod settings;
mod template;
#[cfg(feature = "desktop")]
pub mod thinking;

#[cfg(feature = "desktop")]
pub(crate) use settings::server_subcommand;
#[cfg(feature = "desktop")]
pub use settings::*;

/// How hard a model can think, read from its chat template (Jinja): the
/// levels Anvil can ask for, least first, and the one it uses unasked.
pub fn thinking_in(chat_template: &str) -> anvil_llm::Thinking {
    template::tidy(template::in_template(chat_template))
}

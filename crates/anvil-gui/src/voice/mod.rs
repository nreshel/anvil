//! Talking with Anvil, without the window: the microphone, phrases on their
//! way to the model that listens, and answers read aloud. All of it happens
//! on this computer. `app::voice` puts it in the window.

pub mod aloud;
pub mod listening;
pub mod microphone;
pub mod natural;
pub mod spoken;

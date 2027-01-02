//! Why the graphics chip stopped. llama.cpp only says "-3" to who called it,
//! and the chip's own words to its log: this listens there.

use std::sync::{Arc, Mutex, PoisonError};

use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Dispatch, Event, Level, Metadata, Subscriber};

/// What the chip said last, if it failed: "Insufficient Memory
/// (00000008:kIOGPUCommandBufferCallbackErrorOutOfMemory)".
#[derive(Clone, Default)]
pub(crate) struct Trouble(Arc<Mutex<Option<String>>>);

impl Trouble {
    /// Runs `work`, hearing what llama.cpp logs on this thread. Everything
    /// still goes to whoever listened before.
    pub(crate) fn hear<T>(&self, work: impl FnOnce() -> T) -> T {
        let before = tracing::dispatcher::get_default(Dispatch::clone);
        let ear = Ear {
            heard: self.clone(),
            before,
        };
        tracing::subscriber::with_default(ear, work)
    }

    /// The chip failed since the last `take`.
    pub(crate) fn any(&self) -> bool {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }

    pub(crate) fn take(&self) -> Option<String> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }

    pub(crate) fn note(&self, what: String) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(what);
    }
}

/// What to tell you. `why`: the chip's own words, if it said any.
pub(crate) fn explained(why: Option<&str>) -> String {
    let why = why.unwrap_or_default();
    if out_of_memory(why) {
        "The graphics chip ran out of memory. Close other apps and send it again, or use a \
         smaller model."
            .into()
    } else if why.contains("NotPermitted") || why.contains("background") {
        "It stopped because Anvil wasn't on the screen: only then can it use the graphics chip. \
         Send it again."
            .into()
    } else if why.is_empty() {
        "The graphics chip stopped working on this. Send it again, or use a smaller model.".into()
    } else {
        format!(
            "The graphics chip stopped working on this. Send it again, or use a smaller model. \
             It said: {why}"
        )
    }
}

pub(crate) fn out_of_memory(why: &str) -> bool {
    why.contains("OutOfMemory") || why.contains("Insufficient Memory")
}

struct Ear {
    heard: Trouble,
    before: Dispatch,
}

/// An event's words. llama-cpp-2 takes "error: " off the front of a line and
/// says so in `module`.
#[derive(Default)]
struct Line {
    message: String,
    module: String,
}

impl Visit for Line {
    fn record_str(&mut self, field: &Field, value: &str) {
        match field.name() {
            "message" => value.clone_into(&mut self.message),
            "module" => value.clone_into(&mut self.module),
            _ => {}
        }
    }

    fn record_debug(&mut self, _: &Field, _: &dyn std::fmt::Debug) {}
}

impl Subscriber for Ear {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        *metadata.level() == Level::ERROR || self.before.enabled(metadata)
    }

    fn event(&self, event: &Event<'_>) {
        if *event.metadata().level() == Level::ERROR {
            let mut line = Line::default();
            event.record(&mut line);
            if line.module == "ggml::error" {
                self.heard.note(line.message.trim().to_owned());
            }
        }
        if self.before.enabled(event.metadata()) {
            self.before.event(event);
        }
    }

    fn new_span(&self, span: &Attributes<'_>) -> Id {
        self.before.new_span(span)
    }

    fn record(&self, span: &Id, values: &Record<'_>) {
        self.before.record(span, values);
    }

    fn record_follows_from(&self, span: &Id, follows: &Id) {
        self.before.record_follows_from(span, follows);
    }

    fn enter(&self, span: &Id) {
        self.before.enter(span);
    }

    fn exit(&self, span: &Id) {
        self.before.exit(span);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_hears_what_the_chip_said_and_nothing_else() {
        let trouble = Trouble::default();
        trouble.hear(|| {
            // As llama-cpp-2 passes llama.cpp's lines on.
            tracing::error!(
                module = "ggml::ggml_metal_synchronize",
                message = "error: command buffer 0 failed with status 5"
            );
            assert!(!trouble.any());
            tracing::error!(
                module = "ggml::error",
                message =
                    "Insufficient Memory (00000008:kIOGPUCommandBufferCallbackErrorOutOfMemory)"
            );
            tracing::warn!(module = "ggml::error", message = "only a warning");
            tracing::error!(
                module = "ggml::ggml_metal_graph_compute",
                message = "backend is in error state from a previous command buffer failure"
            );
        });
        assert!(trouble.any());
        let why = trouble.take().unwrap();
        assert!(why.starts_with("Insufficient Memory"), "{why}");
        assert!(!trouble.any());
        assert!(explained(Some(&why)).contains("ran out of memory"));
    }

    #[test]
    fn each_trouble_has_its_own_words() {
        let away = "Insufficient Permission (to submit GPU work from background) \
                    (00000006:kIOGPUCommandBufferCallbackErrorBackgroundExecutionNotPermitted)";
        assert!(explained(Some(away)).contains("wasn't on the screen"));
        assert!(!explained(None).contains("It said"));
        assert!(explained(Some("GPU Hang")).ends_with("It said: GPU Hang"));
    }
}

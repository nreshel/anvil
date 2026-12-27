//! Settings → Models: what today's model list has that's new for this
//! computer (`first_run::news`). A newer file of a model setup downloaded can
//! be downloaded in its place, and a clearly better model than the one setup
//! chose is offered, to set up as setup does.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use super::dialogs::{divider, setting};
use super::{App, CancellationToken};
use crate::theme;
use anvil_setup::first_run::{self, Assessment, Candidate, GIB, Kept, Purpose, Update};
use eframe::egui::{self, RichText, Ui};

/// Today's list is looked at again after this.
const AGAIN: Duration = Duration::from_secs(60 * 60);

/// What's new, as the list had it when it was looked at.
pub(super) struct News {
    scan: Arc<Assessment>,
    pub(super) updates: Vec<Update>,
    /// A better model than setup's for each purpose, if one is out.
    pub(super) better: Vec<(Purpose, Candidate)>,
}

pub(super) struct ModelNews {
    rx: Option<mpsc::Receiver<Result<News, String>>>,
    pub(super) news: Option<News>,
    checked: Instant,
}

/// A newer file downloading in place of one you have.
pub(super) struct Updating {
    pub(super) file: PathBuf,
    progress: Arc<Mutex<String>>,
    rx: mpsc::Receiver<Result<PathBuf, String>>,
    cancel: CancellationToken,
}

impl Drop for Updating {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// "4.6 GB".
fn gb(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / GIB as f64)
}

/// What's new on this computer, from a scan with today's list.
pub(super) fn news(scan: Assessment, setup: &[(Purpose, PathBuf)]) -> News {
    let updates = scan.updates();
    let better = setup
        .iter()
        .filter_map(|(purpose, file)| Some((*purpose, scan.better_than(file, *purpose)?)))
        .collect();
    News {
        scan: Arc::new(scan),
        updates,
        better,
    }
}

impl App {
    /// Looks at today's list in the background, unless it was looked at
    /// within the hour. Only where setup keeps models.
    pub(super) fn check_model_news(&mut self, ctx: &egui::Context) {
        let Some(root) = self.models_root.clone() else {
            return;
        };
        let recent = self
            .model_news
            .as_ref()
            .is_some_and(|news| news.checked.elapsed() < AGAIN);
        if recent || self.updating.is_some() {
            return;
        }
        let config = self.config.as_ref().map(|(config, _)| config.clone());
        let setup: Vec<(Purpose, PathBuf)> = config
            .iter()
            .flat_map(|config| {
                [Purpose::Chat, Purpose::Coding]
                    .into_iter()
                    .filter_map(|purpose| {
                        let profile = config.profiles.get(purpose.key())?;
                        let file = profile.model_path.clone().filter(|_| profile.from_setup)?;
                        Some((purpose, file))
                    })
            })
            .collect();
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        self.handle.spawn_blocking(move || {
            // Tests stay off the network.
            let online = !cfg!(test);
            let scan = Assessment::scan(root, config.as_ref(), online);
            let _ = tx.send(
                scan.map(|scan| news(scan, &setup))
                    .map_err(|e| format!("{e:#}")),
            );
            ctx.request_repaint();
        });
        self.model_news = Some(ModelNews {
            rx: Some(rx),
            news: None,
            checked: Instant::now(),
        });
    }

    /// Takes in what the background work found.
    pub(super) fn poll_model_news(&mut self) {
        if let Some(model_news) = &mut self.model_news
            && let Some(rx) = &model_news.rx
            && let Ok(found) = rx.try_recv()
        {
            model_news.rx = None;
            match found {
                Ok(news) => model_news.news = Some(news),
                // Offline, or a computer setup doesn't know: nothing is new.
                Err(error) => tracing::info!(%error, "could not look for new models"),
            }
        }
        let finished = self
            .updating
            .as_ref()
            .and_then(|updating| updating.rx.try_recv().ok());
        if let Some(result) = finished {
            self.updating = None;
            self.kept_error = result.err();
            // Look again: the list and the folder have changed.
            self.model_news = None;
            self.forget_kept_models();
        }
    }

    /// The newer file the list has for a model in the folder, if any.
    pub(super) fn update_for(&self, kept: &Kept) -> Option<&Update> {
        let news = self.model_news.as_ref()?.news.as_ref()?;
        news.updates.iter().find(|update| kept.has(&update.file))
    }

    /// While a model's newer file downloads: how far it is.
    pub(super) fn update_progress(&self, kept: &Kept) -> Option<String> {
        let updating = self
            .updating
            .as_ref()
            .filter(|updating| kept.has(&updating.file))?;
        let progress = updating
            .progress
            .lock()
            .map(|text| text.clone())
            .unwrap_or_default();
        Some(if progress.is_empty() {
            "Getting the newer file…".into()
        } else {
            progress
        })
    }

    /// Downloads the newer file; it replaces the one here once it's whole
    /// and checked. The model is stopped first: Windows can't replace a file
    /// that's open.
    pub(super) fn start_update(&mut self, update: Update, ctx: &egui::Context) {
        let Some(news) = self.model_news.as_ref().and_then(|news| news.news.as_ref()) else {
            return;
        };
        if let Some(models) = &self.models {
            models.stop_ours();
        }
        let (tx, rx) = mpsc::channel();
        let progress = Arc::new(Mutex::new(String::new()));
        let cancel = CancellationToken::new();
        let (scan, newer) = (news.scan.clone(), update.newer.clone());
        let (said, token, ctx) = (progress.clone(), cancel.clone(), ctx.clone());
        self.handle.spawn(async move {
            let status = |text: String| {
                if let Ok(mut progress) = said.lock() {
                    *progress = text;
                }
                ctx.request_repaint();
            };
            let done = first_run::download(&scan, &newer, &token, status).await;
            let _ = tx.send(done.map_err(|error| format!("{error:#}")));
            ctx.request_repaint();
        });
        self.updating = Some(Updating {
            file: update.file,
            progress,
            rx,
            cancel,
        });
    }

    /// A better model that's out, for each purpose setup set one up for.
    pub(super) fn better_models_settings(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let Some(news) = self.model_news.as_ref().and_then(|news| news.news.as_ref()) else {
            return;
        };
        let busy = self.tasks.iter().any(super::Task::running)
            || self.models.as_ref().is_some_and(super::Models::busy)
            || self.updating.is_some();
        let mut chosen = None;
        for (purpose, better) in &news.better {
            let what = match purpose {
                Purpose::Chat => "everyday chat",
                Purpose::Coding => "coding",
            };
            let quant = match better {
                Candidate::Download(download) => format!(" {}", download.quant),
                Candidate::Existing(_) => String::new(),
            };
            let help = format!(
                "{}{quant}, {}: clearly better for {what} on this computer",
                better.name(),
                gb(better.bytes())
            );
            setting(ui, "A better model is out", &help, |ui| {
                if ui
                    .add_enabled(!busy, egui::Button::new("Set it up…"))
                    .on_disabled_hover_text(
                        "Wait for the current task, load or download to finish.",
                    )
                    .clicked()
                {
                    chosen = Some((*purpose, better.name().to_owned()));
                }
            });
            divider(ui);
        }
        if let Some((purpose, name)) = chosen {
            self.settings_open = false;
            self.open_model_setup(ctx);
            if let Some(setup) = &mut self.model_setup {
                setup.purpose = purpose;
                setup.prefer = Some(name);
            }
        }
    }
}

/// A line under a model in the list: a newer file is out.
pub(super) fn newer_note(ui: &mut Ui, update: &Update) {
    let t = theme::of(ui);
    let text = format!("A newer file is in the list ({})", gb(update.newer.bytes()));
    ui.label(RichText::new(text).size(12.0).color(t.info));
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;

    use anvil_setup::first_run::Device;
    use egui_kittest::kittest::Queryable;

    use super::super::model_setup::tests::{scan_arrives, selected};
    use super::super::ui_tests::{demo, frames};
    use super::*;

    /// The start of a GGUF file of a 7B model, without its weights.
    fn model_file(path: &Path) {
        fn text(out: &mut Vec<u8>, text: &str) {
            out.extend((text.len() as u64).to_le_bytes());
            out.extend(text.as_bytes());
        }
        let numbers: &[(&str, u32)] = &[
            ("block_count", 28),
            ("context_length", 32768),
            ("embedding_length", 3584),
            ("attention.head_count", 28),
            ("attention.head_count_kv", 4),
        ];
        let mut out = b"GGUF".to_vec();
        out.extend(3u32.to_le_bytes());
        out.extend(0u64.to_le_bytes());
        out.extend((numbers.len() as u64 + 3).to_le_bytes());
        for (key, value) in [("general.architecture", "qwen2"), ("general.name", "")] {
            text(&mut out, key);
            out.extend(8u32.to_le_bytes());
            text(&mut out, value);
        }
        for (name, number) in numbers {
            text(&mut out, &format!("qwen2.{name}"));
            out.extend(4u32.to_le_bytes());
            out.extend(number.to_le_bytes());
        }
        text(&mut out, "tokenizer.ggml.tokens");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, out).unwrap();
    }

    /// A computer with 12 GB free, and the list that comes with Anvil.
    pub(crate) fn computer(root: &Path) -> Assessment {
        let device = Device {
            name: "Test computer".into(),
            chip: String::new(),
            ram: 32 * GIB,
            available: 24 * GIB,
            disk: 500 * GIB,
            engine: String::new(),
            memory_speed: Some(100e9),
        };
        let runnable: BTreeSet<String> = [
            "llama",
            "qwen2",
            "qwen3",
            "qwen3moe",
            "qwen35",
            "qwen35moe",
            "gemma3",
            "gemma4",
            "gpt-oss",
            "granite",
            "granitehybrid",
            "lfm2",
            "phi3",
            "mistral3",
        ]
        .map(String::from)
        .into();
        Assessment::device(device, root.into(), None, &runnable).unwrap()
    }

    #[test]
    fn settings_offer_a_newer_file_and_a_better_model() {
        let project = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        // A file of the list's smallest model, as an older download would be.
        let smallest = computer(root.path())
            .choices(Purpose::Chat)
            .into_iter()
            .filter(|candidate| !candidate.existing())
            .min_by_key(Candidate::bytes)
            .unwrap();
        let file = root
            .path()
            .join("models")
            .join(smallest.file_name().unwrap());
        model_file(&file);
        let scan = computer(root.path());
        let found = news(scan, &[(Purpose::Chat, file.clone())]);
        assert_eq!(found.updates.len(), 1, "the list's file is larger");
        assert_eq!(found.updates[0].file, file);
        let better = found
            .better
            .first()
            .map(|(_, better)| better.name().to_owned());
        let better = better.expect("a 32 GB computer has room for better than the smallest");

        let mut h = demo(project.path());
        {
            let app = h.state_mut();
            app.models_root = Some(root.path().to_path_buf());
            app.model_news = Some(ModelNews {
                rx: None,
                news: Some(found),
                checked: Instant::now(),
            });
            app.settings_open = true;
        }
        frames(&mut h, 4);
        assert!(
            h.query_by_label_contains("A newer file is in the list")
                .is_some()
        );
        assert!(h.query_by_label("Update").is_some());
        assert!(h.query_by_label_contains(&better).is_some());
        // Setup scans the computer running this test, which may take no time or
        // long, and may not offer that model. So it waits for the only thread
        // it can have, until the test ends.
        let one_thread = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        let (_busy, ends) = mpsc::channel::<()>();
        one_thread.spawn_blocking(move || ends.recv());
        h.state_mut().handle = one_thread.handle().clone();
        h.get_by_label("Set it up…").click();
        frames(&mut h, 3);

        // Before the scan is there, setup remembers the model.
        let app = h.state_mut();
        assert!(!app.settings_open);
        let setup = app.model_setup.as_mut().expect("setup opens");
        assert_eq!(setup.purpose, Purpose::Chat);
        assert!(selected(setup).is_none());
        assert_eq!(setup.prefer.as_deref(), Some(better.as_str()));

        // Once it is, that model is selected, not the one you have.
        scan_arrives(setup, root.path());
        frames(&mut h, 3);
        let setup = h.state().model_setup.as_ref().unwrap();
        let selected = selected(setup).expect("the scan is there");
        assert_eq!(selected.name(), better);
        assert!(!selected.existing());
        assert_eq!(setup.prefer, None);
    }
}

//! The status bar's live numbers that don't come from a run: whether
//! llama-server is up (and starting or stopping it), and the GPU's memory.
//! Each is watched in the background and shared through an `Arc<Mutex<_>>`:
//! the watcher writes, the window reads each frame.

use std::fs::File;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anvil_llm::Health;
use eframe::egui::{self, Color32, Ui};
use tokio::runtime::Handle;

use crate::theme;
use crate::thread::Budget;

/// llama-server, as the status bar shows it.
pub struct Server {
    /// The address being watched (the profile's base_url).
    url: Arc<Mutex<String>>,
    health: Arc<Mutex<Health>>,
    /// The server we started, if we did. Only that one can be stopped here.
    child: Option<Child>,
    pub error: Option<String>,
    /// Where a server we start writes its log.
    pub log: PathBuf,
}

impl Server {
    /// Starts watching `url`, every 2 seconds.
    pub fn watch(url: String, runtime: &Handle, ctx: &egui::Context) -> Self {
        let url = Arc::new(Mutex::new(url));
        let health = Arc::new(Mutex::new(Health::Down));
        let (watched, seen, ctx) = (Arc::clone(&url), Arc::clone(&health), ctx.clone());
        runtime.spawn(async move {
            loop {
                let url = lock(&watched).clone();
                let now = anvil_llm::health(&url).await;
                let changed = {
                    let mut seen = lock(&seen);
                    std::mem::replace(&mut *seen, now) != now
                };
                if changed {
                    ctx.request_repaint();
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        });
        Self {
            url,
            health,
            child: None,
            error: None,
            log: std::env::temp_dir().join("anvil-llama-server.log"),
        }
    }

    pub fn health(&self) -> Health {
        *lock(&self.health)
    }

    /// Watches another profile's server.
    pub fn set_url(&self, url: &str) {
        *lock(&self.url) = url.to_string();
    }

    /// True if the server running is one we started.
    pub fn ours(&mut self) -> bool {
        match &mut self.child {
            Some(child) => matches!(child.try_wait(), Ok(None)),
            None => false,
        }
    }

    /// Starts llama-server with these arguments, its output going to the log.
    pub fn start(&mut self, binary: PathBuf, args: Vec<String>) {
        self.error = None;
        let started = File::create(&self.log).and_then(|log| {
            let errors = log.try_clone()?;
            Command::new(&binary)
                .args(&args)
                .stdin(Stdio::null())
                .stdout(log)
                .stderr(errors)
                .spawn()
        });
        match started {
            Ok(child) => self.child = Some(child),
            Err(error) => {
                self.error = Some(format!("could not start {}: {error}", binary.display()));
            }
        }
    }

    /// Stops the server we started.
    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for Server {
    /// Closing the window stops a server it started: an idle server holds
    /// most of the GPU's memory.
    fn drop(&mut self) {
        self.stop();
    }
}

/// The GPU's memory in use, from `nvidia-smi` every 5 seconds.
pub struct Gpu {
    /// Used and total, in MiB. None: no NVIDIA GPU (or no nvidia-smi).
    memory: Arc<Mutex<Option<(u32, u32)>>>,
}

impl Gpu {
    pub fn watch(ctx: &egui::Context) -> Self {
        let memory = Arc::new(Mutex::new(None));
        let (seen, ctx) = (Arc::clone(&memory), ctx.clone());
        // A plain thread: it only waits for a program now and then.
        std::thread::spawn(move || {
            loop {
                let output = Command::new("nvidia-smi")
                    .args([
                        "--query-gpu=memory.used,memory.total",
                        "--format=csv,noheader,nounits",
                    ])
                    .stdin(Stdio::null())
                    .output();
                let now = output
                    .ok()
                    .filter(|output| output.status.success())
                    .and_then(|output| parse_memory(&String::from_utf8_lossy(&output.stdout)));
                if std::mem::replace(&mut *lock(&seen), now) != now {
                    ctx.request_repaint();
                }
                if now.is_none() {
                    // Nothing to watch.
                    return;
                }
                std::thread::sleep(Duration::from_secs(5));
            }
        });
        Self { memory }
    }

    pub fn memory(&self) -> Option<(u32, u32)> {
        *lock(&self.memory)
    }
}

/// "5123, 16311" (the first GPU's line) → (5123, 16311).
pub fn parse_memory(text: &str) -> Option<(u32, u32)> {
    let line = text.lines().next()?;
    let (used, total) = line.split_once(',')?;
    Some((used.trim().parse().ok()?, total.trim().parse().ok()?))
}

/// A poisoned lock (a watcher panicked while writing) still holds a usable
/// value: these are plain numbers.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The context budget: a bar with a part each for the system prompt, the repo
/// map, the files and task, and the history, then the numbers.
pub fn budget_meter(ui: &mut Ui, budget: &Budget) {
    let t = theme::of(ui);
    let parts = segments(budget, &t);
    let used: usize = parts.iter().map(|(tokens, _, _)| tokens).sum();
    let response = ui
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let (rect, _) = ui.allocate_exact_size(egui::vec2(96.0, 5.0), egui::Sense::hover());
            let painter = ui.painter();
            painter.rect_filled(rect, 2.5, t.border_strong);
            let total = budget.total.max(1) as f32;
            let mut x = rect.left();
            for (index, (tokens, color, _)) in parts.iter().enumerate() {
                let width = rect.width() * (*tokens as f32 / total).min(1.0);
                let part = egui::Rect::from_min_size(
                    egui::pos2(x, rect.top()),
                    egui::vec2(width, rect.height()),
                );
                // The first part starts where the track's round end does.
                let round = if index == 0 { 2 } else { 0 };
                let corners = egui::CornerRadius {
                    nw: round,
                    sw: round,
                    ne: 0,
                    se: 0,
                };
                painter.rect_filled(part.intersect(rect), corners, *color);
                x += width;
            }
            let text = format!("{} / {}", short(used), short(budget.total));
            ui.label(egui::RichText::new(text).size(12.0).color(t.text_2));
        })
        .response;
    response.on_hover_ui(|ui| {
        ui.label(format!("The prompt: {used} of {} tokens", budget.total));
        for (tokens, color, name) in parts {
            ui.horizontal(|ui| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::Vec2::splat(8.0), egui::Sense::hover());
                ui.painter().rect_filled(rect, 2.0, color);
                ui.label(format!("{name}: {tokens}"));
            });
        }
    });
}

/// "1.9k" for 1890, "16k" for 16384.
fn short(tokens: usize) -> String {
    match tokens {
        0..1000 => tokens.to_string(),
        1000..10_000 => format!("{:.1}k", tokens as f64 / 1000.0),
        _ => format!("{}k", tokens / 1000),
    }
}

fn segments(budget: &Budget, t: &theme::Tokens) -> [(usize, Color32, &'static str); 4] {
    [
        (budget.system, t.text_3, "System prompt"),
        (budget.map, t.info, "Repo map"),
        (
            budget.files,
            Color32::from_rgb(0x9B, 0x6C, 0xD9),
            "Files and task",
        ),
        (budget.history, t.accent, "History"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvidia_smi_output_is_read() {
        assert_eq!(parse_memory("5123, 16311\n"), Some((5123, 16311)));
        assert_eq!(parse_memory("812, 16311\n420, 8192\n"), Some((812, 16311)));
        assert_eq!(parse_memory("No devices were found\n"), None);
        assert_eq!(parse_memory(""), None);
    }

    #[test]
    fn token_counts_are_short() {
        assert_eq!(short(459), "459");
        assert_eq!(short(1890), "1.9k");
        assert_eq!(short(16384), "16k");
    }
}

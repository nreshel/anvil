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

/// The context budget as a segmented bar: system prompt, repo map, files
/// and task, history; the rest is free.
pub fn budget_meter(ui: &mut Ui, budget: &Budget) {
    let size = egui::vec2(140.0, 10.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, ui.visuals().extreme_bg_color);
    let total = budget.total.max(1) as f32;
    let parts = segments(budget);
    let mut x = rect.left();
    for (tokens, color, _) in &parts {
        let width = rect.width() * (*tokens as f32 / total).min(1.0);
        let part =
            egui::Rect::from_min_size(egui::pos2(x, rect.top()), egui::vec2(width, rect.height()));
        painter.rect_filled(part.intersect(rect), 0.0, *color);
        x += width;
    }
    let used: usize = parts.iter().map(|(tokens, _, _)| tokens).sum();
    response.on_hover_ui(|ui| {
        ui.label(format!("Context: {used} of {} tokens", budget.total));
        for (tokens, color, name) in parts {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("■").color(color));
                ui.label(format!("{name}: {tokens}"));
            });
        }
    });
}

fn segments(budget: &Budget) -> [(usize, Color32, &'static str); 4] {
    [
        (
            budget.system,
            Color32::from_rgb(0x8A, 0x8F, 0x98),
            "system prompt",
        ),
        (budget.map, Color32::from_rgb(0x4C, 0x9A, 0xF2), "repo map"),
        (
            budget.files,
            Color32::from_rgb(0x9B, 0x6C, 0xD9),
            "files and task",
        ),
        (budget.history, theme::ACCENT, "history"),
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
}

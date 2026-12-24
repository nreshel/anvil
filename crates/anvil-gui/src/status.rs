//! The status bar's numbers: the GPU's memory and the context budget. (The
//! open model is in models.rs.)
//!
//! The GPU is watched in the background and shared through an
//! `Arc<Mutex<_>>`: the watcher writes, the window reads each frame.

use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui::{self, Color32, Ui};

use crate::theme;
use crate::thread::Budget;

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
                let mut child = Command::new("nvidia-smi");
                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt;
                    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                    child.creation_flags(CREATE_NO_WINDOW);
                }
                let output = child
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

/// The RAM the model's llama-server holds, every 5 seconds: the only memory
/// figure on a Mac, whose GPU shares the RAM, or without an NVIDIA card.
pub struct ServerMemory {
    bytes: Arc<Mutex<Option<u64>>>,
}

impl ServerMemory {
    pub fn watch(host: anvil_setup::models::Host, ctx: &egui::Context) -> Self {
        let bytes = Arc::new(Mutex::new(None));
        // Weak: once the window is gone, so is the watcher.
        let (seen, ctx) = (Arc::downgrade(&bytes), ctx.clone());
        std::thread::spawn(move || {
            loop {
                let now = host.server_memory();
                let Some(seen) = seen.upgrade() else {
                    return;
                };
                // Changes under a tenth of a GB aren't worth a frame.
                let before = std::mem::replace(&mut *lock(&seen), now);
                let tenths = |bytes: Option<u64>| bytes.map(|bytes| bytes / (100 << 20));
                if tenths(before) != tenths(now) {
                    ctx.request_repaint();
                }
                drop(seen);
                std::thread::sleep(Duration::from_secs(5));
            }
        });
        Self { bytes }
    }

    pub fn bytes(&self) -> Option<u64> {
        *lock(&self.bytes)
    }
}

/// Whether this computer runs on its battery, every 30 seconds.
pub struct Power {
    battery: Arc<Mutex<Option<anvil_setup::power::Battery>>>,
}

impl Power {
    pub fn watch(ctx: &egui::Context) -> Self {
        let battery = Arc::new(Mutex::new(anvil_setup::power::on_battery()));
        // Weak: once the window is gone, so is the watcher.
        let (seen, ctx) = (Arc::downgrade(&battery), ctx.clone());
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_secs(30));
                let now = anvil_setup::power::on_battery();
                let Some(seen) = seen.upgrade() else {
                    return;
                };
                let before = std::mem::replace(&mut *lock(&seen), now);
                // Only plugging in or out is worth a frame, and Low Power Mode.
                let state = |battery: Option<anvil_setup::power::Battery>| {
                    battery.map(|battery| battery.saver)
                };
                if state(before) != state(now) {
                    ctx.request_repaint();
                }
            }
        });
        Self { battery }
    }

    /// The battery, while it runs on it.
    pub fn battery(&self) -> Option<anvil_setup::power::Battery> {
        *lock(&self.battery)
    }

    /// Always this, for tests.
    #[cfg(test)]
    pub fn fixed(battery: Option<anvil_setup::power::Battery>) -> Self {
        Self {
            battery: Arc::new(Mutex::new(battery)),
        }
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

fn segments(budget: &Budget, t: &theme::Tokens) -> [(usize, Color32, &'static str); 5] {
    [
        (budget.system, t.text_3, "System prompt"),
        (budget.tools, t.warn, "Tools"),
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

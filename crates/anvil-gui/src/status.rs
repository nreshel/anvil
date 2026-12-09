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

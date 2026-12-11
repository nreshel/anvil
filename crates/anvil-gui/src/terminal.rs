//! A local shell per open project, with output drained off the UI thread.
use eframe::egui::{self, Key, RichText, Ui};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};

pub struct Terminal {
    pub root: PathBuf,
    child: Box<dyn Child + Send + Sync>,
    // Release the bounded channel before closing the PTY so its reader can exit.
    output: Receiver<Vec<u8>>,
    writer: Box<dyn Write + Send>,
    _master: Box<dyn MasterPty + Send>,
    parser: vt100::Parser,
    input: String,
    error: Option<String>,
}

impl Terminal {
    pub fn open(root: &Path, ctx: egui::Context) -> anyhow::Result<Self> {
        let pair = native_pty_system().openpty(PtySize {
            rows: 32,
            cols: 90,
            pixel_width: 0,
            pixel_height: 0,
        })?;
        let mut cmd = if cfg!(windows) {
            CommandBuilder::new("cmd.exe")
        } else if cfg!(target_os = "macos") {
            // Your own shell as a login shell, like the Mac's Terminal: an app
            // opened from Finder has no PATH with Homebrew in it to pass on.
            CommandBuilder::new_default_prog()
        } else {
            CommandBuilder::new(std::env::var_os("SHELL").unwrap_or_else(|| "/bin/sh".into()))
        };
        cmd.cwd(root);
        cmd.env("TERM", "xterm-256color");
        // Nor LANG, which tells programs that they can print more than ASCII.
        if cfg!(target_os = "macos") && cmd.get_env("LANG").is_none() {
            cmd.env("LANG", "en_US.UTF-8");
        }
        let mut reader = pair.master.try_clone_reader()?;
        let mut writer = pair.master.take_writer()?;
        let child = pair.slave.spawn_command(cmd)?;
        // ConPTY starts with INHERIT_CURSOR. Answer its initial position
        // request before accepting input, or cmd waits for a reply.
        if cfg!(windows) {
            writer.write_all(b"\x1b[1;1R")?;
            writer.flush()?;
        }
        drop(pair.slave);
        let (tx, output) = mpsc::sync_channel(128);
        std::thread::spawn(move || {
            let mut bytes = [0; 8192];
            while let Ok(n) = reader.read(&mut bytes) {
                if n == 0 || tx.send(bytes[..n].to_vec()).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
            ctx.request_repaint();
        });
        Ok(Self {
            root: root.into(),
            child,
            _master: pair.master,
            writer,
            output,
            parser: vt100::Parser::new(32.try_into()?, 90.try_into()?, 1500),
            input: String::new(),
            error: None,
        })
    }

    pub fn poll(&mut self) {
        for bytes in self.output.try_iter().take(128) {
            self.parser.process(&bytes);
        }
    }

    fn write(&mut self, bytes: &[u8]) {
        if let Err(error) = self
            .writer
            .write_all(bytes)
            .and_then(|_| self.writer.flush())
        {
            self.error = Some(error.to_string());
        }
    }

    pub fn contents(&self) -> String {
        self.parser.screen().contents()
    }

    pub fn show(&mut self, ui: &mut Ui) {
        ui.add(egui::Label::new(self.root.display().to_string()).truncate())
            .on_hover_text(self.root.display().to_string());
        let screen = self.parser.screen_mut();
        let history = screen.scrollback_len();
        let mut offset = screen.scrollback();
        if history > 0 {
            ui.horizontal(|ui| {
                if ui.small_button("Earlier").clicked() {
                    offset = (offset + 25).min(history);
                }
                if ui.small_button("Later").clicked() {
                    offset = offset.saturating_sub(25);
                }
                if ui.small_button("Live").clicked() {
                    offset = 0;
                }
            });
            screen.set_scrollback(offset);
        }
        let output = screen.contents();
        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .max_height((ui.available_height() - 72.0).max(60.0))
            .show(ui, |ui| {
                ui.add(
                    egui::Label::new(RichText::new(output).monospace().size(12.0))
                        .extend()
                        .selectable(true),
                );
            });
        if let Some(error) = &self.error {
            ui.label(error);
        }
        if let Ok(Some(_)) = self.child.try_wait() {
            ui.label("Shell exited. Start a new terminal to continue.");
            return;
        }
        // From the right: the field gets what the buttons leave.
        let row = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
        let layout = egui::Layout::right_to_left(egui::Align::Center);
        ui.allocate_ui_with_layout(row, layout, |ui| {
            let stop = ui.button("Ctrl+C").clicked();
            let send = ui.button("Send").clicked();
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.input)
                    .font(egui::TextStyle::Monospace)
                    .hint_text("Command or input")
                    .desired_width(ui.available_width()),
            );
            if (field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))) || send {
                let line = std::mem::take(&mut self.input);
                self.parser.screen_mut().set_scrollback(0);
                self.write(format!("{line}\r").as_bytes());
                field.request_focus();
            }
            if stop {
                self.write(&[3]);
            }
        });
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn local_shell_runs_in_the_selected_folder() {
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("test.txt"), "anvil-terminal-test").unwrap();
    let mut terminal = Terminal::open(project.path(), egui::Context::default()).unwrap();
    terminal.write(if cfg!(windows) {
        b"type test.txt\r"
    } else {
        b"cat test.txt\r"
    });
    let start = std::time::Instant::now();
    loop {
        terminal.poll();
        if terminal.contents().contains("anvil-terminal-test") {
            break;
        }
        assert!(start.elapsed().as_secs() < 8, "{}", terminal.contents());
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

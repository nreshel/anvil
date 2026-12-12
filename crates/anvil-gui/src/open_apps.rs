//! The apps that are open beside Anvil: how much memory they use, and how to ask
//! them to quit. Only on a Mac so far; elsewhere there are none to show.

use std::time::Duration;

use anvil_llm::CancellationToken;
use anyhow::Result;

/// True where Anvil can tell which apps are open.
pub const KNOWN: bool = cfg!(target_os = "macos");

/// How long to wait for every app, if the memory is enough without the last ones.
pub const SOON: Duration = Duration::from_secs(10);
/// How long an app may take to close. It may be asking about unsaved work.
pub const PATIENCE: Duration = Duration::from_secs(50);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenApp {
    pub name: String,
    /// What closing it gives back.
    pub bytes: u64,
    pid: i32,
}

impl OpenApp {
    #[cfg(test)]
    pub fn example(name: &str, bytes: u64) -> Self {
        // No program has this number.
        let pid = -1;
        Self {
            name: name.into(),
            bytes,
            pid,
        }
    }
}

/// Asks `apps` to quit, as ⌘Q does. Never forces one: it would lose unsaved work.
pub fn ask_to_quit(apps: &[OpenApp]) {
    for app in apps {
        system::ask_to_quit(app);
    }
}

/// Waits until `apps` have closed, at most this long. Returns those still open.
pub async fn wait(
    apps: &[OpenApp],
    limit: Duration,
    cancel: &CancellationToken,
    status: impl Fn(String),
) -> Result<String> {
    let started = tokio::time::Instant::now();
    loop {
        let open: Vec<&str> = apps
            .iter()
            .filter(|app| system::is_open(app))
            .map(|app| app.name.as_str())
            .collect();
        let open = open.join(", ");
        if open.is_empty() || started.elapsed() >= limit {
            // The memory comes back a moment after the app has gone.
            pause(Duration::from_secs(2), cancel).await?;
            return Ok(open);
        }
        status(format!(
            "Waiting for {open} to close. It may be asking about unsaved work."
        ));
        pause(Duration::from_millis(500), cancel).await?;
    }
}

async fn pause(time: Duration, cancel: &CancellationToken) -> Result<()> {
    tokio::select! {
        () = cancel.cancelled() => anyhow::bail!("Setup cancelled"),
        () = tokio::time::sleep(time) => Ok(()),
    }
}

/// The open apps you could close, the largest first.
pub fn list() -> Vec<OpenApp> {
    let mut apps = system::list();
    apps.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
    apps
}

#[cfg(not(target_os = "macos"))]
mod system {
    use super::OpenApp;

    pub fn list() -> Vec<OpenApp> {
        Vec::new()
    }
    pub fn ask_to_quit(_: &OpenApp) {}
    pub fn is_open(_: &OpenApp) -> bool {
        false
    }
}

#[cfg(target_os = "macos")]
mod system {
    use std::path::PathBuf;

    use objc2::rc::{Retained, autoreleasepool};
    use objc2_app_kit::{NSApplicationActivationPolicy, NSRunningApplication, NSWorkspace};
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

    use super::OpenApp;

    /// It's always open: macOS starts it again.
    const FINDER: &str = "com.apple.finder";

    pub fn list() -> Vec<OpenApp> {
        let programs = programs();
        autoreleasepool(|_| {
            let running = NSWorkspace::sharedWorkspace().runningApplications();
            let apps = running.iter().filter_map(|app| {
                let pid = app.processIdentifier();
                // Regular ones have a window and a place in the Dock. The rest
                // work in the background, and you'd miss them.
                let yours = app.activationPolicy() == NSApplicationActivationPolicy::Regular
                    && u32::try_from(pid).is_ok_and(|pid| pid != std::process::id())
                    && app
                        .bundleIdentifier()
                        .is_none_or(|id| id.to_string() != FINDER);
                if !yours {
                    return None;
                }
                let folder = app.bundleURL().and_then(|url| url.path());
                let folder = folder.map(|path| PathBuf::from(path.to_string()));
                // A browser runs each page in a program of its own, inside the
                // app's folder.
                let bytes = programs
                    .iter()
                    .filter(|(program, path)| {
                        *program == pid
                            || folder
                                .as_ref()
                                .is_some_and(|folder| path.starts_with(folder))
                    })
                    .map(|(program, _)| memory(*program))
                    .sum();
                Some(OpenApp {
                    name: app.localizedName()?.to_string(),
                    bytes,
                    pid,
                })
            });
            apps.collect()
        })
    }

    /// Every program that's running, and its file.
    fn programs() -> Vec<(i32, PathBuf)> {
        let Ok(mut system) = System::new() else {
            return Vec::new();
        };
        system.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
        );
        let programs = system.processes().iter().filter_map(|(pid, program)| {
            let pid = i32::try_from(pid.as_u32()).ok()?;
            Some((pid, program.exe()?.to_path_buf()))
        });
        programs.collect()
    }

    /// The memory that's a program's alone, compressed or not: what Activity
    /// Monitor shows. 0 for another user's.
    fn memory(pid: i32) -> u64 {
        let mut usage = std::mem::MaybeUninit::<libc::rusage_info_v0>::zeroed();
        // SAFETY: the buffer is as large as this flavor needs, and all zeros is
        // a valid value for it, in case nothing is written.
        unsafe {
            let buffer = usage.as_mut_ptr().cast::<libc::rusage_info_t>();
            if libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V0, buffer) != 0 {
                return 0;
            }
            usage.assume_init().ri_phys_footprint
        }
    }

    /// The app, unless it has closed and something else has its number now.
    fn find(app: &OpenApp) -> Option<Retained<NSRunningApplication>> {
        NSRunningApplication::runningApplicationWithProcessIdentifier(app.pid)
            .filter(|found| !found.isTerminated())
            .filter(|found| {
                found
                    .localizedName()
                    .is_some_and(|name| name.to_string() == app.name)
            })
    }

    pub fn ask_to_quit(app: &OpenApp) {
        autoreleasepool(|_| {
            if let Some(found) = find(app)
                && !found.terminate()
            {
                tracing::warn!("{} can't be asked to quit", app.name);
            }
        });
    }

    pub fn is_open(app: &OpenApp) -> bool {
        autoreleasepool(|_| find(app).is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_app_that_has_closed_is_not_waited_for() {
        let gone = [OpenApp::example("Gone", 1)];
        let cancel = CancellationToken::new();
        ask_to_quit(&gone);
        let open = wait(&gone, PATIENCE, &cancel, |_| {}).await.unwrap();
        assert_eq!(open, "");
        cancel.cancel();
        assert!(wait(&gone, PATIENCE, &cancel, |_| {}).await.is_err());
    }

    #[test]
    fn anvil_and_finder_are_not_among_the_apps_to_close() {
        for app in list() {
            assert_ne!(app.pid.unsigned_abs(), std::process::id());
            assert_ne!(app.name, "Finder");
        }
    }
}

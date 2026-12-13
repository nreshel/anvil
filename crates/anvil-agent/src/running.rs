//! Tool servers that stay up between messages.
//!
//! Starting a server takes a while: a second or more, and up to a minute
//! and a half the first time `npx` or `uvx` downloads it. So when a run
//! ends, its servers wait here, and the next run that starts the same server
//! (the same settings, keys and folder) takes it back.
//!
//! One that waits [`IDLE`] unused is closed. So are a plugin's when you
//! change it ([`RunningServers::close_plugin`]), and the ones in a folder
//! that's about to go ([`RunningServers::close_in`]): Windows won't delete a
//! folder a program is working in.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use anvil_mcp::{Connection, Server};
use tokio::task::JoinSet;

/// How long a server waits unused before it's closed. Each one is a program
/// taking memory, which the model could use.
pub const IDLE: Duration = Duration::from_secs(15 * 60);
/// How often the waiting servers are looked at, at most.
const SWEEP: Duration = Duration::from_secs(60);

/// The tool servers waiting for the next run. A clone is another handle on
/// the same ones. Dropped, the ones still waiting are stopped.
#[derive(Clone, Default)]
pub struct RunningServers(Arc<Mutex<Waiting>>);

#[derive(Default)]
struct Waiting {
    servers: Vec<Idle>,
    /// How long one may wait. None: [`IDLE`].
    idle: Option<Duration>,
    /// A task closes the ones that waited too long.
    sweeping: bool,
    /// Anvil is closing: what runs give back is closed, not kept.
    shut: bool,
}

struct Idle {
    plugin: String,
    connection: Connection,
    folder: PathBuf,
    server: Server,
    since: Instant,
}

impl RunningServers {
    pub fn new() -> Self {
        Self::default()
    }

    /// With servers closed after `idle` unused, instead of [`IDLE`].
    pub fn with_idle(idle: Duration) -> Self {
        let servers = Self::default();
        servers.lock().idle = Some(idle);
        servers
    }

    /// How many are waiting.
    pub fn len(&self) -> usize {
        self.lock().servers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The server started with `connection` in `folder`, if it's waiting.
    pub(crate) fn take(&self, connection: &Connection, folder: &Path) -> Option<Server> {
        let mut waiting = self.lock();
        let index = waiting
            .servers
            .iter()
            .position(|idle| &idle.connection == connection && idle.folder == folder)?;
        Some(waiting.servers.swap_remove(index).server)
    }

    /// Keeps `server` of `plugin`, started with `connection` in `folder`,
    /// for the next run. Inside the runtime only.
    pub(crate) fn keep(
        &self,
        plugin: &str,
        connection: Connection,
        folder: PathBuf,
        server: Server,
    ) {
        let mut waiting = self.lock();
        // Two runs side by side started one each, and one is enough.
        let twice = waiting
            .servers
            .iter()
            .any(|idle| idle.connection == connection && idle.folder == folder);
        if waiting.shut || twice {
            drop(waiting);
            tokio::spawn(server.close());
            return;
        }
        waiting.servers.push(Idle {
            plugin: plugin.to_string(),
            connection,
            folder,
            server,
            since: Instant::now(),
        });
        if !waiting.sweeping {
            waiting.sweeping = true;
            tokio::spawn(sweep(Arc::downgrade(&self.0)));
        }
    }

    /// Closes the waiting servers of `plugin`: you changed, blocked or
    /// removed it, or switched it off.
    pub async fn close_plugin(&self, plugin: &str) {
        self.close_where(|idle| idle.plugin == plugin).await;
    }

    /// Closes the waiting servers that work in `folder`, or in a folder in
    /// it, before it's deleted.
    pub async fn close_in(&self, folder: &Path) {
        self.close_where(|idle| idle.folder.starts_with(folder))
            .await;
    }

    /// Closes them all, and from now on the ones runs give back: Anvil is
    /// closing.
    pub async fn shut_down(&self) {
        self.lock().shut = true;
        self.close_where(|_| true).await;
    }

    async fn close_where(&self, which: impl Fn(&Idle) -> bool) {
        let gone = {
            let mut waiting = self.lock();
            let (gone, kept) = std::mem::take(&mut waiting.servers)
                .into_iter()
                .partition(|idle| which(idle));
            waiting.servers = kept;
            gone
        };
        close(gone).await;
    }

    fn lock(&self) -> MutexGuard<'_, Waiting> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Closes the ones that waited too long, every so often, until none wait.
async fn sweep(waiting: Weak<Mutex<Waiting>>) {
    loop {
        let every = {
            let Some(waiting) = waiting.upgrade() else {
                return;
            };
            let waiting = waiting.lock().unwrap_or_else(PoisonError::into_inner);
            waiting.idle.unwrap_or(IDLE).min(SWEEP)
        };
        tokio::time::sleep(every).await;
        let Some(waiting) = waiting.upgrade() else {
            return;
        };
        let (old, done) = {
            let mut waiting = waiting.lock().unwrap_or_else(PoisonError::into_inner);
            let idle = waiting.idle.unwrap_or(IDLE);
            let (old, kept): (Vec<_>, _) = std::mem::take(&mut waiting.servers)
                .into_iter()
                .partition(|one| one.since.elapsed() >= idle);
            waiting.servers = kept;
            let done = waiting.servers.is_empty();
            if done {
                waiting.sweeping = false;
            }
            (old, done)
        };
        close(old).await;
        if done {
            return;
        }
    }
}

/// Closes these, side by side.
async fn close(servers: Vec<Idle>) {
    let mut closing = JoinSet::new();
    for idle in servers {
        closing.spawn(idle.server.close());
    }
    while closing.join_next().await.is_some() {}
}

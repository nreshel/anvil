//! The phone's side: pairs with a computer, then asks it things.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::pairing::{Computer, Link};
use crate::protocol::{
    About, Answer, Changes, ChatSummary, ChatView, Choices, Message, PairRequest, Paired, Refusal,
    Sent, VERSION,
};
use crate::{RemoteError, attachments, tls};

/// How long to wait for a computer to answer at one address before trying
/// the next.
const CONNECT: Duration = Duration::from_secs(4);
/// How long the computer keeps a request for a chat's news open.
const LONG_POLL: Duration = Duration::from_secs(40);
const REQUEST: Duration = Duration::from_secs(20);
/// Applying closes what runs in the sandbox and writes the files first.
const APPLY: Duration = Duration::from_secs(40);
/// Photos and files take a while to go up, more so from outside over
/// Tailscale: a few minutes for the most a message takes.
const UPLOAD: Duration = Duration::from_secs(5 * 60);
/// The most addresses kept for a computer: each one that doesn't answer
/// costs `CONNECT`.
const MOST_HOSTS: usize = 8;

pub struct Client {
    /// Its addresses grow as it tells of new ones (`about`).
    computer: Mutex<Computer>,
    http: reqwest::Client,
    /// The address that answered last: tried first.
    good: AtomicUsize,
}

fn http(fingerprint: &str) -> Result<reqwest::Client, RemoteError> {
    let tls = tls::pinned(fingerprint).map_err(|error| RemoteError::Other(error.to_string()))?;
    reqwest::Client::builder()
        .use_preconfigured_tls(tls)
        .connect_timeout(CONNECT)
        .user_agent("Anvil phone")
        // Your own network: no proxy in the way.
        .no_proxy()
        .build()
        .map_err(|error| RemoteError::Other(error.to_string()))
}

impl Client {
    pub fn new(computer: Computer) -> Result<Self, RemoteError> {
        Ok(Self {
            http: http(&computer.fingerprint)?,
            computer: Mutex::new(computer),
            good: AtomicUsize::new(0),
        })
    }

    /// The computer as it's known now: keep it, with the addresses it
    /// learned, the one that answered last first.
    pub fn computer(&self) -> Computer {
        let mut computer = self.locked().clone();
        let good = self.good.load(Ordering::Relaxed);
        if good < computer.hosts.len() {
            computer.hosts[..=good].rotate_right(1);
        }
        computer
    }

    fn locked(&self) -> std::sync::MutexGuard<'_, Computer> {
        self.computer.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds addresses the computer can be reached at, after those it has:
    /// what it said itself (`about`), or what the phone found on the
    /// network. The certificate is still checked at each one.
    pub fn learn(&self, hosts: &[String]) {
        let mut computer = self.locked();
        for host in hosts {
            let host = host.trim();
            if host.is_empty() || computer.hosts.iter().any(|known| known == host) {
                continue;
            }
            if computer.hosts.len() >= MOST_HOSTS {
                // Make room, but keep the one that answers, and those just
                // told of while an older one can go.
                let good = self.good.load(Ordering::Relaxed);
                let last = computer.hosts.len() - 1;
                let drop = (0..=last)
                    .rev()
                    .find(|at| *at != good && !hosts.contains(&computer.hosts[*at]))
                    .unwrap_or(if good == last { last - 1 } else { last });
                computer.hosts.remove(drop);
                if good > drop {
                    self.good.store(good - 1, Ordering::Relaxed);
                }
            }
            computer.hosts.push(host.to_string());
        }
    }

    /// Pairs with the computer whose QR code says `link`: `phone` is what it
    /// will call this phone.
    pub async fn pair(link: &str, phone: &str) -> Result<Computer, RemoteError> {
        let link = Link::parse(link)?;
        let computer = Computer {
            name: link.computer.clone(),
            hosts: link.hosts.clone(),
            port: link.port,
            fingerprint: link.fingerprint.clone(),
            key: String::new(),
        };
        let client = Self::new(computer.clone())?;
        let request = PairRequest {
            code: link.code,
            phone: phone.trim().to_string(),
        };
        let paired: Paired = client
            .call(reqwest::Method::POST, "/v1/pair", Some(&request), REQUEST)
            .await?;
        let mut computer = client.computer();
        computer.key = paired.key;
        computer.name = paired.computer;
        Ok(computer)
    }

    pub async fn about(&self) -> Result<About, RemoteError> {
        let about: About = self.get("/v1/about").await?;
        if about.protocol != VERSION {
            return Err(RemoteError::Refused(format!(
                "{} has another version of Anvil: update both to the newest.",
                self.locked().name
            )));
        }
        self.learn(&about.hosts);
        Ok(about)
    }

    pub async fn chats(&self) -> Result<Vec<ChatSummary>, RemoteError> {
        self.get("/v1/chats").await
    }

    /// Starts a chat, or the next turn of one.
    pub async fn send(&self, message: &Message) -> Result<Sent, RemoteError> {
        let mut timeout = REQUEST;
        if !message.attachments.is_empty() {
            attachments::check(&message.attachments).map_err(RemoteError::Refused)?;
            // An older Anvil would leave them out, and answer as if you had
            // sent only words. Asked each time: it's the computer's Anvil now
            // that counts.
            let about = self.about().await?;
            if !about.attachments {
                return Err(RemoteError::Refused(format!(
                    "Anvil on {} is too old to take photos and files: update it there, or send \
                     this without them.",
                    about.computer
                )));
            }
            timeout = UPLOAD;
        }
        self.call(reqwest::Method::POST, "/v1/chats", Some(message), timeout)
            .await
    }

    /// The chat, from turn `have` less one on (the last you have may have
    /// grown). With `revision`, the computer waits for something new first,
    /// up to half a minute.
    pub async fn view(
        &self,
        chat: u64,
        have: usize,
        revision: Option<u64>,
    ) -> Result<ChatView, RemoteError> {
        let mut path = format!("/v1/chats/{chat}?have={have}");
        if let Some(revision) = revision {
            path.push_str(&format!("&wait={revision}"));
        }
        self.call::<(), _>(reqwest::Method::GET, &path, None, LONG_POLL)
            .await
    }

    pub async fn answer(&self, chat: u64, answer: &Answer) -> Result<(), RemoteError> {
        let path = format!("/v1/chats/{chat}/answer");
        let _: serde_json::Value = self
            .call(reqwest::Method::POST, &path, Some(answer), REQUEST)
            .await?;
        Ok(())
    }

    pub async fn stop(&self, chat: u64) -> Result<(), RemoteError> {
        let path = format!("/v1/chats/{chat}/stop");
        let _: serde_json::Value = self
            .call::<(), _>(reqwest::Method::POST, &path, None, REQUEST)
            .await?;
        Ok(())
    }

    /// What the chat changed, to review.
    pub async fn changes(&self, chat: u64) -> Result<Changes, RemoteError> {
        self.get(&format!("/v1/chats/{chat}/changes")).await
    }

    /// Applies the chat's changes to its project, as Apply in the window:
    /// the parts `choices` keep, or, with None, what the window keeps. With
    /// choices the answer comes once it's done, or says why it isn't.
    pub async fn apply(&self, chat: u64, choices: Option<&Choices>) -> Result<(), RemoteError> {
        let path = format!("/v1/chats/{chat}/apply");
        let _: serde_json::Value = self
            .call(reqwest::Method::POST, &path, choices, APPLY)
            .await?;
        Ok(())
    }

    /// Throws the chat's changes away.
    pub async fn discard(&self, chat: u64) -> Result<(), RemoteError> {
        let path = format!("/v1/chats/{chat}/discard");
        let _: serde_json::Value = self
            .call::<(), _>(reqwest::Method::POST, &path, None, REQUEST)
            .await?;
        Ok(())
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, RemoteError> {
        self.call::<(), _>(reqwest::Method::GET, path, None, REQUEST)
            .await
    }

    /// Tries the address that answered last, then the others.
    pub(crate) async fn call<B: Serialize, T: DeserializeOwned>(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&B>,
        timeout: Duration,
    ) -> Result<T, RemoteError> {
        let computer = self.locked().clone();
        let hosts = &computer.hosts;
        let first = self
            .good
            .load(Ordering::Relaxed)
            .min(hosts.len().saturating_sub(1));
        let order = (0..hosts.len()).map(|n| (first + n) % hosts.len());
        let mut pinned_wrong = false;
        for index in order {
            let host = &hosts[index];
            let host = if host.contains(':') && !host.starts_with('[') {
                format!("[{host}]")
            } else {
                host.clone()
            };
            let url = format!("https://{host}:{}{path}", computer.port);
            let mut request = self
                .http
                .request(method.clone(), url)
                .timeout(timeout)
                .header("X-Anvil-Remote", VERSION.to_string());
            if !computer.key.is_empty() {
                request = request.bearer_auth(&computer.key);
            }
            if let Some(body) = body {
                request = request.json(body);
            }
            let response = match request.send().await {
                Ok(response) => response,
                Err(error) if error.is_connect() => {
                    pinned_wrong |= format!("{error:?}").contains("isn't the computer you paired");
                    tracing::debug!(%error, host, "not at this address");
                    continue;
                }
                Err(error) => return Err(RemoteError::Other(error.to_string())),
            };
            self.good.store(index, Ordering::Relaxed);
            let status = response.status();
            let text = response
                .text()
                .await
                .map_err(|error| RemoteError::Other(error.to_string()))?;
            if status.is_success() {
                return serde_json::from_str(&text).map_err(|error| {
                    RemoteError::Other(format!("The computer's answer didn't make sense: {error}"))
                });
            }
            let said = serde_json::from_str::<Refusal>(&text)
                .map(|refusal| refusal.error)
                .unwrap_or(text);
            return Err(match status.as_u16() {
                401 => RemoteError::NotPaired(computer.name.clone()),
                _ => RemoteError::Refused(said),
            });
        }
        Err(if pinned_wrong {
            RemoteError::NotThatComputer(computer.name.clone())
        } else {
            RemoteError::Unreachable(computer.name.clone())
        })
    }
}

//! The phone's side: pairs with a computer, then asks it things.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::pairing::{Computer, Link};
use crate::protocol::{
    About, Answer, ChatSummary, ChatView, Message, PairRequest, Paired, Refusal, Sent, VERSION,
};
use crate::{RemoteError, tls};

/// How long to wait for a computer to answer at one address before trying
/// the next.
const CONNECT: Duration = Duration::from_secs(4);
/// How long the computer keeps a request for a chat's news open.
const LONG_POLL: Duration = Duration::from_secs(40);
const REQUEST: Duration = Duration::from_secs(20);

pub struct Client {
    computer: Computer,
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
            computer,
            good: AtomicUsize::new(0),
        })
    }

    pub fn computer(&self) -> &Computer {
        &self.computer
    }

    /// Pairs with the computer whose QR code says `link`: `phone` is what it
    /// will call this phone.
    pub async fn pair(link: &str, phone: &str) -> Result<Computer, RemoteError> {
        let link = Link::parse(link)?;
        let mut computer = Computer {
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
        computer.key = paired.key;
        computer.name = paired.computer;
        // Where it answered first next time.
        let good = client.good.load(Ordering::Relaxed);
        computer.hosts.swap(0, good);
        Ok(computer)
    }

    pub async fn about(&self) -> Result<About, RemoteError> {
        let about: About = self.get("/v1/about").await?;
        if about.protocol != VERSION {
            return Err(RemoteError::Refused(format!(
                "{} has another version of Anvil: update both to the newest.",
                self.computer.name
            )));
        }
        Ok(about)
    }

    pub async fn chats(&self) -> Result<Vec<ChatSummary>, RemoteError> {
        self.get("/v1/chats").await
    }

    /// Starts a chat, or the next turn of one.
    pub async fn send(&self, message: &Message) -> Result<Sent, RemoteError> {
        self.call(reqwest::Method::POST, "/v1/chats", Some(message), REQUEST)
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

    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, RemoteError> {
        self.call::<(), _>(reqwest::Method::GET, path, None, REQUEST)
            .await
    }

    /// Tries the address that answered last, then the others.
    async fn call<B: Serialize, T: DeserializeOwned>(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&B>,
        timeout: Duration,
    ) -> Result<T, RemoteError> {
        let hosts = &self.computer.hosts;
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
            let url = format!("https://{host}:{}{path}", self.computer.port);
            let mut request = self
                .http
                .request(method.clone(), url)
                .timeout(timeout)
                .header("X-Anvil-Remote", VERSION.to_string());
            if !self.computer.key.is_empty() {
                request = request.bearer_auth(&self.computer.key);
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
                401 => RemoteError::NotPaired(self.computer.name.clone()),
                _ => RemoteError::Refused(said),
            });
        }
        Err(if pinned_wrong {
            RemoteError::NotThatComputer(self.computer.name.clone())
        } else {
            RemoteError::Unreachable(self.computer.name.clone())
        })
    }
}

//! The computer's side: HTTPS on your network for the phones you paired.
//!
//! It knows nothing about chats. Each request becomes a [`Call`] for the
//! desktop app (the [`Desk`]), which answers from its own tasks: what the
//! phone sees is what the window shows, and an approval is answered once,
//! from either.

use std::convert::Infallible;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::runtime::Handle;
use tokio::sync::{Notify, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::pairing::Link;
use crate::protocol::{
    About, Answer, Changes, ChatSummary, ChatView, Choices, Message, PairRequest, Paired, Refusal,
    Sent,
};
use crate::{RemoteError, attachments, tailnet, tls};

/// A pairing code is good for this long.
const CODE_LIFE: Duration = Duration::from_secs(10 * 60);
/// The most a phone may send at once.
const LARGEST_BODY: usize = 1 << 20;
/// And with a message, which may bring photos and files: a third longer than
/// they are, as base64.
const LARGEST_MESSAGE: usize = LARGEST_BODY + attachments::MOST_BYTES / 3 * 4;
/// How long the computer holds a request for a chat's news.
const LONG_POLL: Duration = Duration::from_secs(25);
/// How long the desktop app may take to answer one call.
const DESK_TIME: Duration = Duration::from_secs(30);

/// The desktop app's answer to one request.
pub type Reply<T> = oneshot::Sender<T>;

/// A request from a phone, for the desktop app to answer on its own thread.
#[derive(Debug)]
pub enum Call {
    About(Reply<About>),
    Chats(Reply<Vec<ChatSummary>>),
    Send(Message, Reply<Result<Sent, String>>),
    /// The chat from turn `have` less one on; None if there's no such chat.
    View {
        chat: u64,
        have: usize,
        reply: Reply<Option<ChatView>>,
    },
    Answer {
        chat: u64,
        answer: Answer,
        reply: Reply<Result<(), String>>,
    },
    Stop {
        chat: u64,
        reply: Reply<Result<(), String>>,
    },
    /// What the chat changed. The reply may be sent from another thread:
    /// reading a sandbox takes a moment.
    Changes {
        chat: u64,
        reply: Reply<Result<Changes, String>>,
    },
    /// Apply the chat's changes to its project, as the window's Apply does:
    /// the parts the phone kept, or, if it doesn't say, those the window
    /// does. The reply may be sent from another thread, once it's done.
    Apply {
        chat: u64,
        choices: Option<Choices>,
        reply: Reply<Result<(), String>>,
    },
    /// Throw the chat's changes away. The phone asked you already.
    Discard {
        chat: u64,
        reply: Reply<Result<(), String>>,
    },
}

/// The desktop app's end: the phones' requests, and a way to say a chat
/// changed, which wakes the phones waiting for news.
pub struct Desk {
    calls: mpsc::UnboundedReceiver<Call>,
    changed: Arc<Notify>,
}

impl Desk {
    /// The next request, if one came.
    pub fn take(&mut self) -> Option<Call> {
        self.calls.try_recv().ok()
    }

    /// Something in a chat changed.
    pub fn changed(&self) {
        self.changed.notify_waiters();
    }
}

/// A phone you paired.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Phone {
    pub name: String,
    /// Seconds since 1970.
    pub paired: u64,
    /// Its key's sha-256: the key itself is only on the phone.
    key: String,
}

struct Shared {
    dir: PathBuf,
    computer: Mutex<String>,
    fingerprint: String,
    phones: Mutex<Vec<Phone>>,
    /// The code in the QR code on screen, and when it was made.
    code: Mutex<Option<(String, Instant)>>,
    desk: mpsc::UnboundedSender<Call>,
    /// Wakes the desktop app to answer.
    wake: Box<dyn Fn() + Send + Sync>,
    changed: Arc<Notify>,
    /// Its name on Tailscale, once Tailscale said (`follow_tailnet`).
    tailnet: Mutex<Option<String>>,
}

/// Anvil, listening for your phones. It stops when dropped.
pub struct Server {
    shared: Arc<Shared>,
    port: u16,
    stop: CancellationToken,
    /// Answers for `local_name` on the local network; None if it can't.
    announcer: Option<mdns_sd::ServiceDaemon>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.cancel();
        if let Some(announcer) = self.announcer.take() {
            let _ = announcer.shutdown();
        }
    }
}

/// How phones find Anvil on the local network (DNS-SD).
const SERVICE: &str = "_anvil._tcp.local.";

/// The name this computer answers to on the local network, whatever address
/// it has now: from its certificate, so it's this Anvil's alone. A phone
/// still checks the certificate itself, so a name taken by another device
/// gets nothing.
pub fn local_name(fingerprint: &str) -> String {
    let short = fingerprint.get(..8).unwrap_or(fingerprint);
    format!("anvil-{short}.local")
}

/// Where a phone can reach this computer: its addresses, then its names on
/// Tailscale and on the local network, for when those change.
fn hosts(shared: &Shared) -> Vec<String> {
    let mut hosts = addresses();
    hosts.truncate(6);
    hosts.extend(lock(&shared.tailnet).clone());
    hosts.push(local_name(&shared.fingerprint));
    hosts
}

/// How often to look whether Tailscale is there, and what it calls this
/// computer.
const TAILNET_EVERY: Duration = Duration::from_secs(60);

/// Keeps `Shared::tailnet` right: Tailscale may start after Anvil, stop, or
/// give the computer another name.
async fn follow_tailnet(shared: Arc<Shared>, stop: CancellationToken) {
    loop {
        let ip = addresses()
            .iter()
            .filter_map(|address| address.parse().ok())
            .find(|ip| tailnet::is_tailnet(*ip));
        match ip {
            None => *lock(&shared.tailnet) = None,
            Some(ip) => {
                // No answer this time: the name it had is likely still good.
                if let Some(name) = tailnet::name(ip, tailnet::RESOLVER).await {
                    *lock(&shared.tailnet) = Some(name);
                }
            }
        }
        tokio::select! {
            () = stop.cancelled() => return,
            () = tokio::time::sleep(TAILNET_EVERY) => {}
        }
    }
}

/// Answers for `local_name` on the local network, with the addresses this
/// computer has at the time, and offers Anvil there. Nothing breaks
/// without it: the phone then has the addresses it was given.
fn announce(computer: &str, port: u16, fingerprint: &str) -> Option<mdns_sd::ServiceDaemon> {
    let announced = || -> Result<mdns_sd::ServiceDaemon, mdns_sd::Error> {
        let daemon = mdns_sd::ServiceDaemon::new()?;
        let host = format!("{}.", local_name(fingerprint));
        let ips = addresses().join(",");
        let properties = [("fp", fingerprint)];
        let service =
            mdns_sd::ServiceInfo::new(SERVICE, computer, &host, ips, port, &properties[..])?
                .enable_addr_auto();
        daemon.register(service)?;
        Ok(daemon)
    };
    match announced() {
        Ok(daemon) => Some(daemon),
        Err(error) => {
            tracing::warn!(%error, "Anvil can't answer for its name on the local network");
            None
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn other(error: impl std::fmt::Display) -> RemoteError {
    RemoteError::Other(error.to_string())
}

impl Server {
    /// Listens on `port` (0: any free one), with the certificate and phones
    /// kept in `dir`. `wake` gets the desktop app to look at its [`Desk`].
    pub fn start(
        dir: &Path,
        port: u16,
        computer: &str,
        wake: impl Fn() + Send + Sync + 'static,
        runtime: &Handle,
    ) -> Result<(Self, Desk), RemoteError> {
        std::fs::create_dir_all(dir).map_err(other)?;
        let (certificate, key) = identity(dir)?;
        let fingerprint = tls::fingerprint(&certificate);
        let config = rustls::ServerConfig::builder_with_provider(tls::provider())
            .with_safe_default_protocol_versions()
            .map_err(other)?
            .with_no_client_auth()
            .with_single_cert(vec![certificate], key)
            .map_err(other)?;
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let listener = std::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)))
            .map_err(|error| {
                RemoteError::Other(format!("Anvil can't listen on port {port}: {error}"))
            })?;
        listener.set_nonblocking(true).map_err(other)?;
        let port = listener.local_addr().map_err(other)?.port();
        let (to_desk, calls) = mpsc::unbounded_channel();
        let changed = Arc::new(Notify::new());
        let shared = Arc::new(Shared {
            dir: dir.to_owned(),
            computer: Mutex::new(computer.to_string()),
            fingerprint,
            phones: Mutex::new(read_phones(dir)),
            code: Mutex::new(None),
            desk: to_desk,
            wake: Box::new(wake),
            changed: Arc::clone(&changed),
            tailnet: Mutex::new(None),
        });
        let stop = CancellationToken::new();
        let listener = {
            let _inside = runtime.enter();
            tokio::net::TcpListener::from_std(listener).map_err(other)?
        };
        runtime.spawn(accept(
            listener,
            acceptor,
            Arc::clone(&shared),
            stop.clone(),
        ));
        runtime.spawn(follow_tailnet(Arc::clone(&shared), stop.clone()));
        let announcer = announce(computer, port, &shared.fingerprint);
        Ok((
            Self {
                shared,
                port,
                stop,
                announcer,
            },
            Desk { calls, changed },
        ))
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn fingerprint(&self) -> &str {
        &self.shared.fingerprint
    }

    pub fn set_computer(&self, name: &str) {
        *lock(&self.shared.computer) = name.to_string();
    }

    /// A new link for the QR code, good once for ten minutes. The last one
    /// stops working.
    pub fn pairing(&self) -> Result<Link, RemoteError> {
        let code = tls::random(16).map_err(other)?;
        *lock(&self.shared.code) = Some((code.clone(), Instant::now()));
        if addresses().is_empty() {
            return Err(RemoteError::Other(
                "This computer isn't on a network: connect it to Wi-Fi or Tailscale.".into(),
            ));
        }
        let hosts = hosts(&self.shared);
        Ok(Link {
            computer: lock(&self.shared.computer).clone(),
            hosts,
            port: self.port,
            fingerprint: self.shared.fingerprint.clone(),
            code,
        })
    }

    /// The QR code on screen was closed: its code pairs nothing now.
    pub fn end_pairing(&self) {
        *lock(&self.shared.code) = None;
    }

    pub fn phones(&self) -> Vec<Phone> {
        lock(&self.shared.phones).clone()
    }

    /// Unpairs the phone: its key works no more.
    pub fn forget(&self, phone: &Phone) -> Result<(), RemoteError> {
        let mut phones = lock(&self.shared.phones);
        phones.retain(|kept| kept.key != phone.key);
        write_phones(&self.shared.dir, &phones)
    }
}

/// This computer's addresses a phone can reach: its own network's, then
/// Tailscale's.
fn addresses() -> Vec<String> {
    let Ok(interfaces) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let mut found: Vec<(u8, String)> = interfaces
        .into_iter()
        .filter_map(|interface| match interface.ip() {
            std::net::IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_link_local() => {
                let rank = if ip.is_private() {
                    0
                } else if tailnet::is_tailnet(ip) {
                    1
                } else {
                    2
                };
                Some((rank, ip.to_string()))
            }
            _ => None,
        })
        .collect();
    found.sort();
    found.dedup();
    found.into_iter().map(|(_, ip)| ip).collect()
}

/// The certificate and its key: made once, then kept.
fn identity(dir: &Path) -> Result<(CertificateDer<'static>, PrivateKeyDer<'static>), RemoteError> {
    let (certificate, key) = (dir.join("certificate.der"), dir.join("key.der"));
    if let (Ok(cert), Ok(secret)) = (std::fs::read(&certificate), std::fs::read(&key)) {
        return Ok((
            CertificateDer::from(cert),
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(secret)),
        ));
    }
    let made =
        rcgen::generate_simple_self_signed(vec!["anvil.local".to_string()]).map_err(other)?;
    let cert = made.cert.der().to_vec();
    let secret = made.signing_key.serialize_der();
    write_private(&key, &secret)?;
    std::fs::write(&certificate, &cert).map_err(other)?;
    Ok((
        CertificateDer::from(cert),
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(secret)),
    ))
}

/// Writes a file only you can read.
fn write_private(path: &Path, bytes: &[u8]) -> Result<(), RemoteError> {
    std::fs::write(path, bytes).map_err(other)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(other)?;
    }
    Ok(())
}

fn read_phones(dir: &Path) -> Vec<Phone> {
    std::fs::read_to_string(dir.join("phones.json"))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn write_phones(dir: &Path, phones: &[Phone]) -> Result<(), RemoteError> {
    let text = serde_json::to_string_pretty(phones).map_err(other)?;
    write_private(&dir.join("phones.json"), text.as_bytes())
}

fn hashed(key: &str) -> String {
    tls::hex(&Sha256::digest(key.as_bytes()))
}

async fn accept(
    listener: tokio::net::TcpListener,
    acceptor: tokio_rustls::TlsAcceptor,
    shared: Arc<Shared>,
    stop: CancellationToken,
) {
    loop {
        let (stream, from) = tokio::select! {
            () = stop.cancelled() => return,
            accepted = listener.accept() => match accepted {
                Ok(accepted) => accepted,
                Err(error) => {
                    tracing::debug!(%error, "a phone's connection failed");
                    continue;
                }
            },
        };
        let (acceptor, shared, stop) = (acceptor.clone(), Arc::clone(&shared), stop.clone());
        tokio::spawn(async move {
            let handshake = tokio::time::timeout(Duration::from_secs(10), acceptor.accept(stream));
            let Ok(Ok(stream)) = handshake.await else {
                tracing::debug!(%from, "a TLS handshake failed");
                return;
            };
            let service = hyper::service::service_fn(move |request| {
                let shared = Arc::clone(&shared);
                async move { Ok::<_, Infallible>(handle(&shared, request).await) }
            });
            let connection = hyper::server::conn::http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(Duration::from_secs(30))
                .serve_connection(TokioIo::new(stream), service);
            tokio::select! {
                () = stop.cancelled() => {}
                served = connection => if let Err(error) = served {
                    tracing::debug!(%error, %from, "a phone's connection ended");
                },
            }
        });
    }
}

type Answered = Response<Full<Bytes>>;

fn json(status: StatusCode, value: &impl Serialize) -> Answered {
    let body = serde_json::to_vec(value).unwrap_or_default();
    let mut response = Response::new(Full::new(Bytes::from(body)));
    *response.status_mut() = status;
    response.headers_mut().insert(
        hyper::header::CONTENT_TYPE,
        hyper::header::HeaderValue::from_static("application/json"),
    );
    response
}

fn refuse(status: StatusCode, error: impl Into<String>) -> Answered {
    json(
        status,
        &Refusal {
            error: error.into(),
        },
    )
}

async fn body<T: DeserializeOwned>(request: Request<Incoming>) -> Result<T, Answered> {
    body_within(request, LARGEST_BODY).await
}

async fn body_within<T: DeserializeOwned>(
    request: Request<Incoming>,
    most: usize,
) -> Result<T, Answered> {
    maybe_body(request, most)
        .await?
        .ok_or_else(|| refuse(StatusCode::BAD_REQUEST, "Not understood: it's empty."))
}

/// What the request carries; None if that's nothing.
async fn maybe_body<T: DeserializeOwned>(
    request: Request<Incoming>,
    most: usize,
) -> Result<Option<T>, Answered> {
    let bytes = Limited::new(request.into_body(), most)
        .collect()
        .await
        .map_err(|_| refuse(StatusCode::PAYLOAD_TOO_LARGE, "That's too much at once."))?
        .to_bytes();
    if bytes.is_empty() {
        return Ok(None);
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|error| refuse(StatusCode::BAD_REQUEST, format!("Not understood: {error}")))
}

/// Asks the desktop app, and waits for its answer.
async fn ask<T>(shared: &Shared, call: impl FnOnce(Reply<T>) -> Call) -> Result<T, Answered> {
    let (reply, answer) = oneshot::channel();
    let gone = || {
        refuse(
            StatusCode::SERVICE_UNAVAILABLE,
            "Anvil on the computer didn't answer: it may be busy or closing.",
        )
    };
    shared.desk.send(call(reply)).map_err(|_| gone())?;
    (shared.wake)();
    match tokio::time::timeout(DESK_TIME, answer).await {
        Ok(Ok(value)) => Ok(value),
        _ => Err(gone()),
    }
}

fn query(request: &Request<Incoming>, name: &str) -> Option<String> {
    request.uri().query()?.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (key == name).then(|| value.to_string())
    })
}

async fn handle(shared: &Shared, request: Request<Incoming>) -> Answered {
    match route(shared, request).await {
        Ok(answered) | Err(answered) => answered,
    }
}

async fn route(shared: &Shared, request: Request<Incoming>) -> Result<Answered, Answered> {
    let path = request.uri().path().trim_end_matches('/').to_string();
    let parts: Vec<&str> = path.split('/').skip(1).collect();
    if request.method() == Method::POST && parts == ["v1", "pair"] {
        return pair(shared, body(request).await?);
    }
    signed_in(shared, &request)?;
    let chat = |text: &str| {
        text.parse::<u64>()
            .map_err(|_| refuse(StatusCode::NOT_FOUND, "There's no such chat."))
    };
    let refused = |error: String| refuse(StatusCode::CONFLICT, error);
    match (request.method().clone(), parts.as_slice()) {
        (Method::GET, ["v1", "about"]) => {
            let mut about = ask(shared, Call::About).await?;
            about.hosts = hosts(shared);
            ok(&about)
        }
        (Method::GET, ["v1", "chats"]) => ok(&ask(shared, Call::Chats).await?),
        (Method::POST, ["v1", "chats"]) => {
            let message: Message = body_within(request, LARGEST_MESSAGE).await?;
            attachments::check(&message.attachments)
                .map_err(|error| refuse(StatusCode::PAYLOAD_TOO_LARGE, error))?;
            let sent = ask(shared, |reply| Call::Send(message, reply)).await?;
            ok(&sent.map_err(refused)?)
        }
        (Method::GET, ["v1", "chats", id]) => {
            let chat = chat(id)?;
            let have = query(&request, "have")
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            let wait = query(&request, "wait").and_then(|n| n.parse::<u64>().ok());
            ok(&view(shared, chat, have, wait).await?)
        }
        (Method::POST, ["v1", "chats", id, "answer"]) => {
            let chat = chat(id)?;
            let answer: Answer = body(request).await?;
            let answered = ask(shared, |reply| Call::Answer {
                chat,
                answer,
                reply,
            })
            .await?;
            answered.map_err(refused)?;
            ok(&serde_json::json!({}))
        }
        (Method::POST, ["v1", "chats", id, "stop"]) => {
            let chat = chat(id)?;
            ask(shared, |reply| Call::Stop { chat, reply })
                .await?
                .map_err(refused)?;
            ok(&serde_json::json!({}))
        }
        (Method::GET, ["v1", "chats", id, "changes"]) => {
            let chat = chat(id)?;
            let changes = ask(shared, |reply| Call::Changes { chat, reply }).await?;
            ok(&changes.map_err(refused)?)
        }
        (Method::POST, ["v1", "chats", id, "apply"]) => {
            let chat = chat(id)?;
            let choices: Option<Choices> = maybe_body(request, LARGEST_BODY).await?;
            ask(shared, |reply| Call::Apply {
                chat,
                choices,
                reply,
            })
            .await?
            .map_err(refused)?;
            ok(&serde_json::json!({}))
        }
        (Method::POST, ["v1", "chats", id, "discard"]) => {
            let chat = chat(id)?;
            ask(shared, |reply| Call::Discard { chat, reply })
                .await?
                .map_err(refused)?;
            ok(&serde_json::json!({}))
        }
        _ => Err(refuse(StatusCode::NOT_FOUND, "Not something Anvil does.")),
    }
}

fn ok(value: &impl Serialize) -> Result<Answered, Answered> {
    Ok(json(StatusCode::OK, value))
}

/// The chat, once it differs from revision `wait` (or half a minute on).
async fn view(
    shared: &Shared,
    chat: u64,
    have: usize,
    wait: Option<u64>,
) -> Result<ChatView, Answered> {
    let until = Instant::now() + LONG_POLL;
    loop {
        // Listening before asking: a change in between isn't missed.
        let changed = shared.changed.notified();
        tokio::pin!(changed);
        changed.as_mut().enable();
        let view = ask(shared, |reply| Call::View { chat, have, reply })
            .await?
            .ok_or_else(|| refuse(StatusCode::NOT_FOUND, "That chat isn't there any more."))?;
        if wait != Some(view.revision) || Instant::now() >= until {
            return Ok(view);
        }
        // Some changes (an answer given in the window) say nothing: look
        // again each second all the same.
        tokio::select! {
            () = changed => {}
            () = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
    }
}

fn signed_in(shared: &Shared, request: &Request<Incoming>) -> Result<(), Answered> {
    let key = request
        .headers()
        .get(hyper::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or_default();
    let known = !key.is_empty()
        && lock(&shared.phones)
            .iter()
            .any(|phone| phone.key == hashed(key));
    if known {
        Ok(())
    } else {
        Err(refuse(
            StatusCode::UNAUTHORIZED,
            "This phone isn't paired with this computer.",
        ))
    }
}

fn pair(shared: &Shared, request: PairRequest) -> Result<Answered, Answered> {
    {
        let mut code = lock(&shared.code);
        let good = code
            .as_ref()
            .is_some_and(|(kept, made)| *kept == request.code && made.elapsed() < CODE_LIFE);
        if !good {
            return Err(refuse(
                StatusCode::UNAUTHORIZED,
                "That QR code isn't good any more: show a new one on the computer.",
            ));
        }
        // Once only.
        *code = None;
    }
    let key = tls::random(32)
        .map_err(|error| refuse(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    let name = match request.phone.trim() {
        "" => "A phone".to_string(),
        name => name.chars().take(60).collect(),
    };
    let paired = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let mut phones = lock(&shared.phones);
    phones.push(Phone {
        name,
        paired,
        key: hashed(&key),
    });
    write_phones(&shared.dir, &phones)
        .map_err(|error| refuse(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    drop(phones);
    let computer = lock(&shared.computer).clone();
    Ok(json(StatusCode::OK, &Paired { key, computer }))
}

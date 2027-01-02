//! Signing in to a tool server through your browser (OAuth), and staying
//! signed in.
//!
//! The server says who does its sign-ins. Anvil introduces itself there,
//! opens the page in your browser, and listens on this computer for the
//! browser to come back with a code, which it trades for a token. Anvil never
//! sees your password. rmcp knows the protocol; this is what's around it.
//!
//! On a phone the app shows the page, and iOS hands it the address the page
//! ends at: [`on_a_phone`].
//!
//! What's kept is a text: the token, what renews it, and the server it's
//! for. Where it's kept is up to whoever uses this crate ([`Keep`]). It's
//! never sent to another address than the one you signed in to.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use reqwest::Url;
use rmcp::transport::auth::{
    AuthClient, AuthError, AuthorizationManager, AuthorizationMetadata, CredentialRefreshGuard,
    CredentialStore, OAuthClientConfig, StoredCredentials,
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;

use crate::McpError;
use crate::known::{Known, known};
use crate::server::{cause, safe};

/// How long you have to finish in the browser.
const PATIENCE: Duration = Duration::from_secs(10 * 60);
/// Where the browser comes back to for an [`App`] of your own: services want
/// that address beforehand, so it can't be any free port.
const OWN_PORT: u16 = 47_813;
/// The same, as you give it to the service.
pub const COME_BACK: &str = "http://localhost:47813/callback";

/// Where a phone's page ends, for a service Anvil introduced itself to. Only
/// the app that opened the page is told.
const PHONE: &str = "dev.anvil.anvil:/signed-in";

/// Where one sign-in is kept: a text that's as secret as a password.
pub trait Keep: Send + Sync {
    fn load(&self) -> Option<String>;
    fn save(&self, text: &str) -> Result<(), String>;
    fn clear(&self);
}

pub type Keeper = Arc<dyn Keep>;

/// Keeps it only as long as this is around.
#[derive(Default)]
pub struct InMemory(Mutex<Option<String>>);

impl Keep for InMemory {
    fn load(&self) -> Option<String> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn save(&self, text: &str) -> Result<(), String> {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(text.into());
        Ok(())
    }

    fn clear(&self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

/// Anvil, as you registered it yourself with a service that doesn't let apps
/// introduce themselves.
#[derive(Clone, PartialEq, Eq)]
pub struct App {
    pub id: String,
    pub secret: Option<String>,
}

/// What's kept, as JSON.
#[derive(Serialize, Deserialize)]
struct Kept {
    /// The address you signed in to, and the only one it's for.
    server: String,
    /// What Anvil proves with that it's the app that signed in. rmcp forgets
    /// this one, and without it some services don't renew.
    secret: Option<String>,
    /// The app is one you registered yourself.
    own: bool,
    credentials: StoredCredentials,
}

fn kept(keeper: &Keeper, server: &str) -> Option<Kept> {
    let kept: Kept = serde_json::from_str(&keeper.load()?).ok()?;
    (kept.server == server).then_some(kept)
}

/// rmcp's way to our keeper.
struct Tokens {
    keeper: Keeper,
    server: String,
    secret: Option<String>,
    own: bool,
}

/// One renewal at a time: many services accept what renews a token only once,
/// and two tasks may use the same server.
static RENEWING: std::sync::LazyLock<Arc<tokio::sync::Mutex<()>>> =
    std::sync::LazyLock::new(Arc::default);

#[async_trait]
impl CredentialStore for Tokens {
    async fn load(&self) -> Result<Option<StoredCredentials>, AuthError> {
        let (keeper, server) = (self.keeper.clone(), self.server.clone());
        // The system's key store may take a moment.
        let kept = tokio::task::spawn_blocking(move || kept(&keeper, &server)).await;
        let kept = kept.map_err(|error| AuthError::CredentialStoreError(error.to_string()))?;
        Ok(kept.map(|kept| kept.credentials))
    }

    async fn save(&self, credentials: StoredCredentials) -> Result<(), AuthError> {
        let kept = Kept {
            server: self.server.clone(),
            secret: self.secret.clone(),
            own: self.own,
            credentials,
        };
        let failed = |why: String| AuthError::CredentialStoreError(why);
        let text = serde_json::to_string(&kept).map_err(|error| failed(error.to_string()))?;
        let keeper = self.keeper.clone();
        let saved = tokio::task::spawn_blocking(move || keeper.save(&text)).await;
        saved
            .map_err(|error| failed(error.to_string()))?
            .map_err(failed)
    }

    async fn clear(&self) -> Result<(), AuthError> {
        self.keeper.clear();
        Ok(())
    }

    async fn acquire_refresh_guard(&self) -> Result<Option<CredentialRefreshGuard>, AuthError> {
        let guard = RENEWING.clone().lock_owned().await;
        Ok(Some(CredentialRefreshGuard::new(guard)))
    }
}

/// `client`, sending your sign-in to `url` along and renewing it when it runs
/// out. None: you aren't signed in there.
pub(crate) async fn client(
    url: &str,
    client: reqwest::Client,
    keeper: &Keeper,
) -> Result<Option<AuthClient<reqwest::Client>>, McpError> {
    let Some(kept) = kept(keeper, url) else {
        return Ok(None);
    };
    let (mut manager, discovered) = look(url).await?;
    if !discovered {
        // Without this, what renews your token would go to a guessed address.
        let why = "its sign-in service can't be found right now";
        return Err(McpError::Lost(why.into()));
    }
    manager.set_credential_store(Tokens {
        keeper: keeper.clone(),
        server: url.to_string(),
        secret: kept.secret.clone(),
        own: kept.own,
    });
    // False: the service behind it isn't the one you signed in to any more.
    if !manager.initialize_from_store().await.map_err(lost)? {
        return Ok(None);
    }
    if let Some(secret) = kept.secret {
        let app = OAuthClientConfig::new(kept.credentials.client_id, COME_BACK);
        let app = app.with_client_secret(secret);
        manager.configure_client(app).map_err(lost)?;
    }
    // Renews it now if it ran out. Some servers list their tools to anyone, so
    // you'd only hear that your sign-in ended when a tool is used.
    manager.get_access_token().await.map_err(lost)?;
    Ok(Some(AuthClient::new(client, manager)))
}

/// Asks the server at `url` who does its sign-ins. For one we know, that has
/// to be who we know. False: it didn't say, and
/// the addresses are a guess.
async fn look(url: &str) -> Result<(AuthorizationManager, bool), McpError> {
    let mut manager = AuthorizationManager::new(safe(url)?).await.map_err(lost)?;
    let found = manager.resolve_metadata().await.map_err(lost)?;
    let AuthorizationMetadata {
        authorization_endpoint,
        token_endpoint,
        registration_endpoint,
        ..
    } = &found.metadata;
    // One of them opens in your browser, the others get secrets.
    for address in [authorization_endpoint, token_endpoint]
        .into_iter()
        .chain(registration_endpoint)
    {
        safe(address)?;
    }
    let discovered = found.source.is_discovered();
    if known(url).is_some_and(|known| !known.is_done_by(found.metadata.issuer.as_deref())) {
        let why = "it names another sign-in service than the one Anvil knows";
        return Err(McpError::NotSignedIn(why.into()));
    }
    manager.set_metadata(found.metadata);
    Ok((manager, discovered))
}

/// Signs in to the server at `url`, and keeps that in `keeper`.
///
/// `browser` is given the page to open. Returns once you're done there; drop
/// it to stop waiting. `app`: see [`App`], for a server that said
/// [`McpError::NeedsApp`]. It's remembered for the next time. Without one,
/// Anvil's own registration is used where this build has it.
pub async fn sign_in(
    url: &str,
    app: Option<App>,
    keeper: &Keeper,
    browser: impl FnOnce(&str),
) -> Result<(), McpError> {
    let found = Found::at(url, app, keeper).await?;
    let door = Door::open(if found.app.is_some() { OWN_PORT } else { 0 }).await?;
    let come_back = format!("http://localhost:{}/callback", door.port);
    let asking = found.ask(url, &come_back, keeper).await?;
    browser(asking.page.as_str());

    let waited = tokio::time::timeout(PATIENCE, door.wait(&asking.state)).await;
    let (visitor, answer) = waited.map_err(|_| {
        let minutes = PATIENCE.as_secs() / 60;
        McpError::NotSignedIn(format!(
            "it wasn't finished in the browser within {minutes} minutes"
        ))
    })?;
    let done = asking.settle(&answer).await;
    // Only now does the browser hear how it went.
    say(visitor, done.is_ok()).await;
    done
}

/// Starts signing in to the server at `url` on a phone, to keep that in
/// `keeper`: the app shows the page and gives back where it ends. A service
/// that has to know Anvil needs its registration in this build.
pub async fn on_a_phone(url: &str, keeper: &Keeper) -> Result<OnAPhone, McpError> {
    let found = Found::at(url, None, keeper).await?;
    let come_back = match &found.app {
        Some(app) => own_address(&app.id),
        None => PHONE.to_string(),
    };
    let asking = found.ask(url, &come_back, keeper).await?;
    Ok(OnAPhone { asking, come_back })
}

/// The address Google gives an iPhone app: its client ID, back to front.
fn own_address(id: &str) -> String {
    let parts: Vec<&str> = id.rsplit('.').collect();
    format!("{}:/oauth2redirect", parts.join("."))
}

/// A sign-in on a phone, while you're at the page.
pub struct OnAPhone {
    asking: Asking,
    come_back: String,
}

impl OnAPhone {
    /// The page to show.
    pub fn page(&self) -> &str {
        self.asking.page.as_str()
    }

    /// What the address the page ends at starts with, without the colon.
    pub fn scheme(&self) -> &str {
        let scheme = self.come_back.split_once(':');
        scheme.map_or(self.come_back.as_str(), |(scheme, _)| scheme)
    }

    /// The page ended at `answer`: keeps the sign-in, if you said yes.
    pub async fn finish(&self, answer: &str) -> Result<(), McpError> {
        let odd = || McpError::NotSignedIn("the page ended somewhere else".into());
        let answer = Url::parse(answer).map_err(|_| odd())?;
        let ours = Url::parse(&self.come_back).map_err(|_| odd())?;
        let same = answer.scheme() == ours.scheme() && answer.path() == ours.path();
        let state = value(&answer, "state");
        if !same || self.asking.state.is_empty() || state.as_ref() != Some(&self.asking.state) {
            return Err(odd());
        }
        self.asking.settle(&answer).await
    }
}

/// Who does a server's sign-ins, and who Anvil is there.
struct Found {
    manager: AuthorizationManager,
    known: Option<Known>,
    /// None: it has to introduce itself.
    app: Option<App>,
    /// `app` is one you registered yourself.
    own: bool,
}

impl Found {
    async fn at(url: &str, app: Option<App>, keeper: &Keeper) -> Result<Self, McpError> {
        let app = app.or_else(|| {
            let kept = kept(keeper, url).filter(|kept| kept.own)?;
            Some(App {
                id: kept.credentials.client_id,
                secret: kept.secret,
            })
        });
        let (manager, discovered) = look(url).await?;
        if !discovered {
            return Err(McpError::NoSignIn);
        }
        let own = app.is_some();
        let known = known(url);
        Ok(Self {
            manager,
            known,
            app: app.or_else(|| known?.app()),
            own,
        })
    }

    /// The page to sign in at, which ends at `come_back`.
    async fn ask(self, url: &str, come_back: &str, keeper: &Keeper) -> Result<Asking, McpError> {
        let Self {
            mut manager,
            known,
            app,
            own,
        } = self;
        let scopes = match known {
            Some(known) => known.scopes.iter().map(|scope| scope.to_string()).collect(),
            None => manager.select_initial_scopes(&[]).await,
        };
        let scopes: Vec<&str> = scopes.iter().map(String::as_str).collect();
        let secret = match app {
            Some(app) => {
                let mut config = OAuthClientConfig::new(app.id, come_back);
                if let Some(secret) = &app.secret {
                    config = config.with_client_secret(secret);
                }
                manager.configure_client(config).map_err(not_signed_in)?;
                app.secret
            }
            None => match manager.register_client("Anvil", come_back, &scopes).await {
                Ok(config) => config.client_secret,
                Err(AuthError::RegistrationFailed(why)) => {
                    tracing::info!(%why, "a tool server doesn't let Anvil introduce itself");
                    return Err(McpError::NeedsApp);
                }
                Err(error) => return Err(not_signed_in(error)),
            },
        };
        manager.set_credential_store(Tokens {
            keeper: keeper.clone(),
            server: url.to_string(),
            secret,
            own,
        });
        let page = manager.get_authorization_url(&scopes).await;
        let mut page = safe(&page.map_err(not_signed_in)?)?;
        let state = value(&page, "state").unwrap_or_default();
        if page.host_str() == Some("accounts.google.com") {
            // Google's own way to ask for something that renews the token.
            page.query_pairs_mut()
                .append_pair("access_type", "offline")
                .append_pair("prompt", "consent");
        }
        Ok(Asking {
            manager,
            page,
            state,
        })
    }
}

/// A sign-in that waits for what you say at `page`.
struct Asking {
    manager: AuthorizationManager,
    page: Url,
    /// A secret only the page and Anvil know: the answer brings it back.
    state: String,
}

impl Asking {
    /// Trades the code in the page's answer for what's kept.
    async fn settle(&self, answer: &Url) -> Result<(), McpError> {
        let Some(code) = value(answer, "code") else {
            return Err(refused(answer));
        };
        let issuer = value(answer, "iss");
        let traded = self
            .manager
            .exchange_code_for_token_with_issuer(&code, &self.state, issuer.as_deref())
            .await;
        traded.map(|_| ()).map_err(not_signed_in)
    }
}

/// What the service said in place of a code.
fn refused(answer: &Url) -> McpError {
    let error = value(answer, "error").unwrap_or_default();
    let why = match value(answer, "error_description") {
        Some(words) if !words.trim().is_empty() => words,
        _ if error == "access_denied" => "you or the service said no".into(),
        _ if error.is_empty() => "the browser came back without an answer".into(),
        _ => error,
    };
    let why = crate::start_of(why.trim().trim_end_matches('.'), 300).0;
    McpError::NotSignedIn(why.into())
}

fn value(url: &Url, name: &str) -> Option<String> {
    let mut pairs = url.query_pairs();
    pairs
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

fn not_signed_in(error: AuthError) -> McpError {
    McpError::NotSignedIn(cause(&error))
}

fn lost(error: AuthError) -> McpError {
    match error {
        AuthError::AuthorizationRequired => McpError::SignIn,
        error => McpError::Lost(cause(&error)),
    }
}

/// Where the browser comes back to: a port only this computer can reach.
struct Door {
    port: u16,
    /// `localhost` may mean either: 127.0.0.1, and ::1 where there is one.
    four: TcpListener,
    six: Option<TcpListener>,
}

impl Door {
    /// `port` 0: any that's free.
    async fn open(port: u16) -> Result<Self, McpError> {
        let failed = |error: std::io::Error| {
            McpError::NotSignedIn(format!(
                "Anvil can't hear back from the browser on port {port}: {error}"
            ))
        };
        let four = TcpListener::bind(("127.0.0.1", port))
            .await
            .map_err(failed)?;
        let port = four.local_addr().map_err(failed)?.port();
        let six = TcpListener::bind(("::1", port)).await.ok();
        Ok(Self { port, four, six })
    }

    /// Waits for the browser to come back from *this* sign-in: `state` is a
    /// secret only the two know. Anything else that knocks is sent away.
    async fn wait(&self, state: &str) -> (TcpStream, Url) {
        // Side by side: browsers open connections they may never use.
        let mut visitors = JoinSet::new();
        loop {
            let six = async {
                match &self.six {
                    Some(six) => six.accept().await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                Ok((visitor, _)) = self.four.accept() => {
                    visitors.spawn(hear(visitor));
                }
                Ok((visitor, _)) = six => {
                    visitors.spawn(hear(visitor));
                }
                Some(heard) = visitors.join_next() => {
                    let Ok(Some((mut visitor, asked))) = heard else {
                        continue;
                    };
                    let ours = asked.path() == "/callback"
                        && !state.is_empty()
                        && value(&asked, "state").as_deref() == Some(state);
                    if ours {
                        return (visitor, asked);
                    }
                    let _ = visitor
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                }
                // A port that stopped working mustn't keep a processor busy.
                else => tokio::time::sleep(Duration::from_millis(200)).await,
            }
        }
    }
}

/// The address a browser asks for. None: it asked for nothing.
async fn hear(mut visitor: TcpStream) -> Option<(TcpStream, Url)> {
    let mut head = Vec::new();
    let read = async {
        let mut piece = [0; 2048];
        while !head.windows(4).any(|end| end == b"\r\n\r\n") && head.len() < 32 * 1024 {
            match visitor.read(&mut piece).await {
                Ok(read @ 1..) => head.extend_from_slice(&piece[..read]),
                _ => break,
            }
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(20), read).await;
    let head = String::from_utf8_lossy(&head);
    let target = head.lines().next()?.strip_prefix("GET ")?;
    let target = target.split(' ').next()?;
    let url = Url::parse("http://localhost").ok()?.join(target).ok()?;
    Some((visitor, url))
}

async fn say(mut visitor: TcpStream, done: bool) {
    let (title, text) = if done {
        (
            "You're signed in",
            "Anvil can use this service now. You can close this page.",
        )
    } else {
        (
            "That didn't work",
            "Anvil says why. You can close this page.",
        )
    };
    let page = format!(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><title>{title}</title>\
         <style>body{{font:17px system-ui;margin:20vh auto;max-width:26em;padding:0 1em;\
         color-scheme:light dark}}</style><h1>{title}</h1><p>{text}</p></html>"
    );
    // The address has the code in it: not to be kept or passed on.
    let answer = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{page}",
        page.len()
    );
    let wrote = async {
        visitor.write_all(answer.as_bytes()).await?;
        visitor.shutdown().await
    };
    let _ = tokio::time::timeout(Duration::from_secs(5), wrote).await;
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;

    use tokio::sync::oneshot;
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::testing::{Accounts, FakeServer, browse, two_tools};
    use crate::{Connection, Limits, Server};

    fn server(accounts: &Accounts) -> (FakeServer, String) {
        let fake = FakeServer::new(two_tools(), |_, _| Ok("Done.".into())).behind(accounts);
        let address = fake.start().unwrap();
        (fake, address)
    }

    async fn connect(address: &str, keeper: Option<&Keeper>) -> Result<Server, McpError> {
        connect_with(address, BTreeMap::new(), keeper).await
    }

    async fn connect_with(
        address: &str,
        headers: BTreeMap<String, String>,
        keeper: Option<&Keeper>,
    ) -> Result<Server, McpError> {
        let connection = Connection::Http {
            url: address.to_string(),
            headers,
        };
        let (limits, cancel) = (Limits::default(), CancellationToken::new());
        Server::connect(&connection, Path::new("."), limits, keeper, &cancel).await
    }

    async fn call(server: &Server) -> Result<String, McpError> {
        let cancel = CancellationToken::new();
        server.call("get_time", Default::default(), &cancel).await
    }

    /// Signs in, with a browser that does what `browser` says. What it saw.
    async fn sign_in_with<F: Future<Output = String> + Send + 'static>(
        address: &str,
        app: Option<App>,
        keeper: &Keeper,
        browser: impl FnOnce(String) -> F,
    ) -> (Result<(), McpError>, String) {
        let (seen, saw) = oneshot::channel();
        let done = sign_in(address, app, keeper, |page| {
            let browsing = browser(page.to_string());
            tokio::spawn(async move { seen.send(browsing.await) });
        })
        .await;
        (done, saw.await.unwrap_or_default())
    }

    async fn yes(page: String) -> String {
        browse(&page).await.unwrap()
    }

    /// Held by a test that signs in with an app Anvil is given: the browser
    /// comes back to one fixed port then.
    static OWN_DOOR: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    fn keeper() -> Keeper {
        Arc::new(InMemory::default())
    }

    #[tokio::test]
    async fn you_sign_in_once_and_stay_signed_in() {
        let accounts = Accounts::default();
        let (fake, address) = server(&accounts);
        let keeper = keeper();
        assert_eq!(connect(&address, None).await.err(), Some(McpError::SignIn));
        let refused = connect(&address, Some(&keeper)).await.err();
        assert_eq!(refused, Some(McpError::SignIn));

        let (done, page) = sign_in_with(&address, None, &keeper, yes).await;
        assert_eq!(done, Ok(()));
        assert!(page.contains("You're signed in"), "{page}");
        // Twice: the second time from what was kept.
        for _ in 0..2 {
            let server = connect(&address, Some(&keeper)).await.unwrap();
            assert_eq!(server.tools().len(), 2);
            assert_eq!(call(&server).await.unwrap(), "Done.");
            server.close().await;
        }
        assert_eq!(accounts.given(), (1, 0));
        assert!(fake.asked().iter().any(|one| one.method == "tools/call"));
    }

    #[tokio::test]
    async fn a_token_that_runs_out_is_renewed() {
        // So short that it's renewed for every request.
        let accounts = Accounts::default().lasting(1);
        let (_fake, address) = server(&accounts);
        let keeper = keeper();
        sign_in_with(&address, None, &keeper, yes).await.0.unwrap();
        tokio::time::sleep(Duration::from_millis(1100)).await;
        let first = keeper.load().unwrap();
        let server = connect(&address, Some(&keeper)).await.unwrap();
        assert!(accounts.given().1 > 0);
        // What renews it works once, so the new one has to be kept.
        assert_ne!(keeper.load().unwrap(), first);

        // Ended by the service while the server runs, and before the next.
        accounts.end_all();
        assert_eq!(call(&server).await, Err(McpError::SignIn));
        let refused = connect(&address, Some(&keeper)).await.err();
        assert_eq!(refused, Some(McpError::SignIn));
    }

    #[tokio::test]
    async fn two_at_once_dont_spoil_each_others_sign_in() {
        let accounts = Accounts::default();
        let (_fake, address) = server(&accounts);
        let keeper = keeper();
        sign_in_with(&address, None, &keeper, yes).await.0.unwrap();
        // Each asks to renew it at the same moment.
        let renew = async |keeper: Keeper| {
            let own = reqwest::Client::new();
            let client = client(&address, own, &keeper).await.unwrap().unwrap();
            let manager = client.auth_manager.lock().await;
            manager.refresh_token().await.map(|_| ())
        };
        let (one, two, three) = tokio::join!(
            renew(keeper.clone()),
            renew(keeper.clone()),
            renew(keeper.clone())
        );
        one.unwrap();
        two.unwrap();
        three.unwrap();
        assert_eq!(accounts.given(), (4, 3));
    }

    #[tokio::test]
    async fn it_only_goes_to_the_server_you_signed_in_to() {
        let accounts = Accounts::default();
        let (_fake, address) = server(&accounts);
        let keeper = keeper();
        sign_in_with(&address, None, &keeper, yes).await.0.unwrap();
        // The plugin says another address now.
        let other = FakeServer::new(two_tools(), |_, _| Ok(String::new()));
        let elsewhere = other.start().unwrap();
        connect(&elsewhere, Some(&keeper)).await.unwrap();
        let brought_one = |fake: &FakeServer| {
            let asked = fake.asked().into_iter().flat_map(|one| one.headers);
            let mut lines = asked.map(|line| line.to_lowercase());
            lines.any(|line| line.starts_with("authorization"))
        };
        assert!(!brought_one(&other));
        // A key in its settings goes before the sign-in.
        let key = BTreeMap::from([("Authorization".to_string(), "Bearer mine".to_string())]);
        let refused = connect_with(&address, key, Some(&keeper)).await.err();
        assert_eq!(refused, Some(McpError::SignIn));
    }

    #[tokio::test]
    async fn an_app_of_your_own_and_its_secret_are_remembered() {
        let _alone = OWN_DOOR.lock().await;
        let accounts = Accounts::default().only("my-app", "my-secret").lasting(1);
        let (_fake, address) = server(&accounts);
        let keeper = keeper();
        let (done, _) = sign_in_with(&address, None, &keeper, yes).await;
        assert_eq!(done, Err(McpError::NeedsApp));
        let app = App {
            id: "my-app".into(),
            secret: Some("my-secret".into()),
        };
        let browser = |page: String| async {
            assert!(page.contains("47813%2Fcallback"), "{page}");
            yes(page).await
        };
        let (done, _) = sign_in_with(&address, Some(app), &keeper, browser).await;
        assert_eq!(done, Ok(()));
        // Renewing takes the secret, and so does signing in again.
        tokio::time::sleep(Duration::from_millis(1100)).await;
        connect(&address, Some(&keeper)).await.unwrap();
        assert!(accounts.given().1 > 0);
        let (done, _) = sign_in_with(&address, None, &keeper, yes).await;
        assert_eq!(done, Ok(()));
    }

    #[tokio::test]
    async fn a_server_that_knows_anvil_just_asks_you_to_sign_in() {
        let _alone = OWN_DOOR.lock().await;
        let accounts = Accounts::default().only("anvil", "secret").lasting(1);
        let (fake, address) = server(&accounts);
        let app = App {
            id: "anvil".into(),
            secret: Some("secret".into()),
        };
        let issuer = address.trim_end_matches("/mcp");
        crate::known::testing::add(&address, issuer, "calendar.events", Some(app));
        let keeper = keeper();
        // It isn't even asked before you sign in: it may not say it wants that.
        let refused = connect(&address, Some(&keeper)).await.err();
        assert_eq!(refused, Some(McpError::SignIn));
        assert_eq!(connect(&address, None).await.err(), Some(McpError::SignIn));
        assert!(fake.asked().is_empty());

        let browser = |page: String| async move {
            // Only what Anvil needs, not all the server lists.
            let scope = value(&Url::parse(&page).unwrap(), "scope");
            assert_eq!(scope.as_deref(), Some("calendar.events"));
            yes(page.clone()).await
        };
        let (done, _) = sign_in_with(&address, None, &keeper, browser).await;
        assert_eq!(done, Ok(()));
        // Not yours: a build with another ID uses that the next time.
        assert!(!kept(&keeper, &address).unwrap().own);
        tokio::time::sleep(Duration::from_millis(1100)).await;
        connect(&address, Some(&keeper)).await.unwrap();
        assert!(accounts.given().1 > 0);
        accounts.end_all();
        tokio::time::sleep(Duration::from_millis(1100)).await;
        let ended = connect(&address, Some(&keeper)).await.err();
        assert_eq!(ended, Some(McpError::SignIn));
    }

    /// Another server that names the same sign-in service, or a known one
    /// that names another, doesn't get to use Anvil's name.
    #[tokio::test]
    async fn anvils_own_id_is_only_for_the_server_it_was_made_for() {
        let accounts = Accounts::default().only("anvil", "secret");
        let app = App {
            id: "anvil".into(),
            secret: Some("secret".into()),
        };
        let (_fake, address) = server(&accounts);
        let issuer = address.trim_end_matches("/mcp");
        let theirs = format!("{address}/v1");
        crate::known::testing::add(&theirs, issuer, "x", Some(app.clone()));
        let (done, _) = sign_in_with(&address, None, &keeper(), yes).await;
        assert_eq!(done, Err(McpError::NeedsApp));

        let (_other, address) = server(&accounts);
        crate::known::testing::add(&address, "https://accounts.example", "x", Some(app));
        let (done, _) = sign_in_with(&address, None, &keeper(), yes).await;
        assert!(
            matches!(&done, Err(McpError::NotSignedIn(why)) if why.contains("another sign-in")),
            "{done:?}"
        );
    }

    /// As far as it goes without a client ID: finds Google, and has none.
    #[tokio::test]
    #[ignore = "uses the network"]
    async fn googles_calendar_is_what_we_know_of_it() {
        let _alone = OWN_DOOR.lock().await;
        let address = "https://calendarmcp.googleapis.com/mcp/v1";
        let (manager, discovered) = look(address).await.unwrap();
        assert!(discovered);
        let offered = manager.select_initial_scopes(&[]).await;
        for scope in known(address).unwrap().scopes {
            assert!(offered.iter().any(|offered| offered == scope), "{scope}");
        }
        let app = App {
            id: "made-up.apps.googleusercontent.com".into(),
            secret: None,
        };
        let (page, saw) = oneshot::channel();
        let keeper = keeper();
        let signing_in = sign_in(address, Some(app), &keeper, |address| {
            let _ = page.send(address.to_string());
        });
        tokio::select! {
            done = signing_in => panic!("{done:?}"),
            page = saw => {
                let page = page.unwrap();
                assert!(page.starts_with("https://accounts.google.com/"), "{page}");
                assert!(page.contains("access_type=offline"), "{page}");
            }
        }
    }

    #[tokio::test]
    async fn on_a_phone_the_app_hears_where_the_page_ends() {
        // Google's iPhone apps have no secret.
        let accounts = Accounts::default().only("12-ab.apps.example.com", "");
        let accounts = accounts.lasting(1);
        let (fake, address) = server(&accounts);
        let app = App {
            id: "12-ab.apps.example.com".into(),
            secret: None,
        };
        let issuer = address.trim_end_matches("/mcp");
        crate::known::testing::add(&address, issuer, "calendar.events", Some(app));
        let keeper = keeper();
        let asking = on_a_phone(&address, &keeper).await.unwrap();
        assert_eq!(asking.scheme(), "com.example.apps.12-ab");
        let answer = ends_at(asking.page()).await;
        assert!(
            answer.starts_with("com.example.apps.12-ab:/oauth2redirect?code="),
            "{answer}"
        );
        // Another app's link, another sign-in's answer, something else.
        for other in [
            answer.replace("com.example", "com.other"),
            answer.replace("state=", "state=x"),
            answer.replace("/oauth2redirect", "/elsewhere"),
            "nothing".into(),
        ] {
            let done = asking.finish(&other).await;
            assert!(matches!(done, Err(McpError::NotSignedIn(_))), "{other}");
            assert!(keeper.load().is_none());
        }
        asking.finish(&answer).await.unwrap();
        // Once: the code is used up.
        assert!(asking.finish(&answer).await.is_err());

        // It stays signed in, without a secret to renew it with.
        tokio::time::sleep(Duration::from_millis(1100)).await;
        let running = connect(&address, Some(&keeper)).await.unwrap();
        assert!(accounts.given().1 > 0);
        assert_eq!(running.tools().len(), 2);
        assert!(!fake.asked().is_empty());
    }

    #[tokio::test]
    async fn on_a_phone_anvil_introduces_itself_too() {
        let accounts = Accounts::default();
        let (_fake, address) = server(&accounts);
        let keeper = keeper();
        let asking = on_a_phone(&address, &keeper).await.unwrap();
        assert_eq!(asking.scheme(), "dev.anvil.anvil");
        let answer = ends_at(asking.page()).await;
        asking.finish(&answer).await.unwrap();
        connect(&address, Some(&keeper)).await.unwrap();

        // You said no.
        accounts.says_no("Not today.");
        let asking = on_a_phone(&address, &keeper).await.unwrap();
        let answer = ends_at(asking.page()).await;
        let why = McpError::NotSignedIn("Not today".into());
        assert_eq!(asking.finish(&answer).await, Err(why));
        // One that has to know Anvil, and doesn't.
        let (_fake, address) = server(&Accounts::default().only("other", "x"));
        let refused = on_a_phone(&address, &keeper).await.err();
        assert_eq!(refused, Some(McpError::NeedsApp));
    }

    /// Says yes at `page`. Where that sends a browser.
    async fn ends_at(page: &str) -> String {
        let stay = reqwest::redirect::Policy::none();
        let client = reqwest::Client::builder().redirect(stay).build().unwrap();
        let answer = client.get(page).send().await.unwrap();
        let to = answer.headers().get("location").expect("it sends you back");
        to.to_str().unwrap().to_string()
    }

    #[tokio::test]
    async fn a_no_is_told_and_nothing_is_kept() {
        let accounts = Accounts::default();
        accounts.says_no("Your company doesn't allow it.");
        let (_fake, address) = server(&accounts);
        let keeper = keeper();
        let (done, page) = sign_in_with(&address, None, &keeper, yes).await;
        let why = McpError::NotSignedIn("Your company doesn't allow it".into());
        assert_eq!(done, Err(why));
        assert!(page.contains("That didn't work"), "{page}");
        assert!(keeper.load().is_none());

        // One that doesn't ask anybody to sign in.
        let open = FakeServer::new(two_tools(), |_, _| Ok(String::new()));
        let (done, _) = sign_in_with(&open.start().unwrap(), None, &keeper, yes).await;
        assert_eq!(done, Err(McpError::NoSignIn));
        let (done, _) = sign_in_with("http://a.example/mcp", None, &keeper, yes).await;
        assert!(matches!(done, Err(McpError::Address(_))), "{done:?}");
    }

    /// Any page you have open can knock on that port.
    #[tokio::test]
    async fn only_this_sign_ins_own_answer_counts() {
        let accounts = Accounts::default();
        let (_fake, address) = server(&accounts);
        let keeper = keeper();
        let browser = |page: String| async move {
            let url = Url::parse(&page).unwrap();
            let back = value(&url, "redirect_uri").unwrap();
            let port = Url::parse(&back).unwrap().port().unwrap();
            // Connections that ask for nothing: one goes, one stays.
            drop(TcpStream::connect(("127.0.0.1", port)).await.unwrap());
            let _idle = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            for wrong in ["?code=x&state=guess", "?error=access_denied", ""] {
                let answer = reqwest::get(format!("{back}{wrong}")).await.unwrap();
                assert_eq!(answer.status(), 404);
            }
            yes(page).await
        };
        let (done, page) = sign_in_with(&address, None, &keeper, browser).await;
        assert_eq!(done, Ok(()));
        assert!(page.contains("You're signed in"), "{page}");
    }
}

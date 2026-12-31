//! Browser-based installed-app OAuth. The existing GPUI reqwest fork shares its
//! rustls/Tokio stack and supports cancellation without blocking HTTP threads.
use crate::{
    account::{Account, Auth, Security, ServerConfig},
    Error, Result,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use url::Url;
use zeroize::{Zeroize, Zeroizing};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    Google,
    Microsoft,
}

impl Provider {
    fn config(self) -> Config {
        let (auth, token, scope) = match self {
            Self::Google => (
                "https://accounts.google.com/o/oauth2/v2/auth",
                "https://oauth2.googleapis.com/token",
                format!("openid email profile {GOOGLE_CALENDAR_SCOPES}"),
            ),
            Self::Microsoft => (
                "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
                "https://login.microsoftonline.com/common/oauth2/v2.0/token",
                "https://outlook.office.com/IMAP.AccessAsUser.All https://outlook.office.com/SMTP.Send offline_access openid email profile".into(),
            ),
        };
        let (id, secret) = match (MOBILE.get(), self) {
            // iOS and Android clients are public: the platform's own ID and never the desktop secret.
            (Some(mobile), Self::Google) => (mobile.google.clone(), String::new()),
            (Some(mobile), Self::Microsoft) => (mobile.microsoft.clone(), String::new()),
            (None, Self::Google) => (
                env("LAGOM_GOOGLE_CLIENT_ID", option_env!("LAGOM_GOOGLE_CLIENT_ID")),
                env("LAGOM_GOOGLE_CLIENT_SECRET", option_env!("LAGOM_GOOGLE_CLIENT_SECRET")),
            ),
            (None, Self::Microsoft) => (env("LAGOM_MICROSOFT_CLIENT_ID", option_env!("LAGOM_MICROSOFT_CLIENT_ID")), String::new()),
        };
        Config {
            id,
            secret: Zeroizing::new(secret),
            auth: auth.into(),
            token: token.into(),
            scope,
        }
    }
    pub(crate) fn imap_host(self) -> &'static str {
        match self {
            Self::Google => "imap.gmail.com",
            Self::Microsoft => "outlook.office365.com",
        }
    }
    pub(crate) fn servers(self, email: &str) -> (ServerConfig, ServerConfig) {
        let smtp = match self {
            Self::Google => "smtp.gmail.com",
            Self::Microsoft => "smtp.office365.com",
        };
        (
            ServerConfig {
                host: self.imap_host().into(),
                port: 993,
                security: Security::Tls,
                username: email.into(),
            },
            ServerConfig {
                host: smtp.into(),
                port: 587,
                security: Security::StartTls,
                username: email.into(),
            },
        )
    }
}
fn env(name: &str, built: Option<&str>) -> String {
    std::env::var(name).unwrap_or_else(|_| built.unwrap_or_default().into())
}
pub fn available(provider: Provider) -> bool {
    !provider.config().id.trim().is_empty()
}

struct Mobile {
    app_id: String,
    google: String,
    microsoft: String,
}
static MOBILE: OnceLock<Mobile> = OnceLock::new();
/// The app's bundle or application ID and its platform client IDs, set once at start.
/// Token refresh reads them too, so set them before any sync.
pub fn configure_mobile(app_id: String, google: String, microsoft: String) {
    let _ = MOBILE.set(Mobile { app_id, google, microsoft });
}
/// The redirect each provider registers for a mobile client: Google's reversed client ID,
/// Microsoft's `msauth.<app id>://auth`.
fn mobile_redirect(provider: Provider, client_id: &str, app_id: &str) -> Result<String> {
    let redirect = match provider {
        Provider::Google => {
            let name = client_id
                .strip_suffix(".apps.googleusercontent.com")
                .ok_or(Error::Invalid("invalid Google client ID"))?;
            format!("com.googleusercontent.apps.{name}:/oauth2redirect")
        }
        Provider::Microsoft => format!("msauth.{app_id}://auth"),
    };
    Url::parse(&redirect).map_err(|_| Error::Invalid("invalid sign-in redirect"))?;
    Ok(redirect)
}

pub const GOOGLE_CALENDAR_SCOPES: &str = "https://www.googleapis.com/auth/calendar.events https://www.googleapis.com/auth/calendar.calendarlist.readonly https://www.googleapis.com/auth/tasks";

/// Restricted at Google, so no new sign-in asks for it: Gmail uses an app password. Accounts that
/// signed in with Google for mail before keep it.
const GOOGLE_MAIL_SCOPE: &str = "https://mail.google.com/";

pub fn has_scope(scopes: &str, scope: &str) -> bool { scopes.split_whitespace().any(|s| s == scope) }

pub const GOOGLE_TASKS_SCOPE: &str = "https://www.googleapis.com/auth/tasks";

pub fn tasks_allowed(scopes: &str) -> bool { has_scope(scopes, GOOGLE_TASKS_SCOPE) }

pub fn calendar_allowed(scopes: &str) -> bool {
    has_scope(scopes, "https://www.googleapis.com/auth/calendar")
        || has_scope(scopes, "https://www.googleapis.com/auth/calendar.readonly")
        || (has_scope(scopes, "https://www.googleapis.com/auth/calendar.calendarlist.readonly")
            && (has_scope(scopes, "https://www.googleapis.com/auth/calendar.events")
                || has_scope(scopes, "https://www.googleapis.com/auth/calendar.events.readonly")))
}

pub fn calendar_writable(scopes: &str) -> bool {
    has_scope(scopes, "https://www.googleapis.com/auth/calendar")
        || has_scope(scopes, "https://www.googleapis.com/auth/calendar.events")
}

struct Config {
    id: String,
    secret: Zeroizing<String>,
    auth: String,
    token: String,
    scope: String,
}
pub struct SignedIn {
    pub email: String,
    pub display_name: String,
    pub account: Account,
    pub scopes: String,
    pub refresh_token: Zeroizing<String>,
    pub access_token: Zeroizing<String>,
    pub expires_in: u64,
}

fn random() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}
fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// Cancels when dropped; the listener and HTTP request are owned by this future.
/// The callback runs on the caller's executor; desktop callers forward the URL to the UI thread.
pub async fn sign_in(provider: Provider, open_url: impl FnOnce(&str)) -> Result<SignedIn> {
    mail_sign_in(provider)?;
    sign_in_with(provider, provider.config(), None, open_url).await
}
/// Whether a new account can sign in to its mail with this provider.
pub fn mail_sign_in(provider: Provider) -> Result<()> {
    if provider == Provider::Google { return Err(Error::Invalid("Gmail needs an app password")); }
    Ok(())
}
/// Replaces credentials only after the provider confirms the existing account's email.
pub async fn reauthenticate(account: &Account, scopes: &str, calendar_consent: bool, open_url: impl FnOnce(&str)) -> Result<SignedIn> {
    let provider = match account.auth {
        Auth::OAuth(provider) => provider,
        Auth::Password if calendar_consent && account.google_hosted_password() => Provider::Google,
        _ => return Err(Error::Invalid("not an OAuth account")),
    };
    let mut config = provider.config();
    if provider == Provider::Google { config.scope = keep_held_scopes(&google_scope(&config, account), scopes); }
    sign_in_with(provider, config, Some(account), open_url).await
}
/// Calendar and Tasks, and mail only for an account whose mail already signs in with Google.
fn google_scope(config: &Config, account: &Account) -> String {
    match account.auth {
        Auth::OAuth(_) => format!("{GOOGLE_MAIL_SCOPE} {}", config.scope),
        Auth::Password => config.scope.clone(),
    }
}
/// Keeps scopes from an older grant, except Calendar ones: the request already names the narrow
/// Calendar scopes, so an older full `auth/calendar` grant is replaced instead of asked for again.
fn keep_held_scopes(requested: &str, held: &str) -> String {
    let mut scope = requested.to_string();
    for s in held.split_whitespace() {
        if !s.starts_with("https://www.googleapis.com/auth/calendar") && !has_scope(&scope, s) { scope.push_str(&format!(" {s}")); }
    }
    scope
}
async fn sign_in_with(
    provider: Provider,
    config: Config,
    existing: Option<&Account>,
    open_url: impl FnOnce(&str),
) -> Result<SignedIn> {
    if config.id.trim().is_empty() {
        return Err(Error::Invalid("sign-in provider is not configured"));
    }
    tokio::time::timeout(Duration::from_secs(300), async {
        let (listener, v6) = listen(provider).await?;
        let host = match provider {
            Provider::Google => "127.0.0.1",
            Provider::Microsoft => "localhost",
        };
        let redirect = format!("http://{host}:{}/", listener.local_addr()?.port());
        let state = random();
        let verifier = Zeroizing::new(random());
        open_url(&authorize_url(provider, &config, &redirect, &state, &verifier, existing.map(|a| a.email.as_str()))?);
        let code = callback(&listener, v6.as_ref(), &state).await?;
        redeem(provider, &config, existing, &redirect, &code, &verifier).await
    })
    .await
    .map_err(|_| Error::Network("sign-in timed out"))?
}

fn authorize_url(provider: Provider, config: &Config, redirect: &str, state: &str, verifier: &str, hint: Option<&str>) -> Result<String> {
    let mut url = Url::parse(&config.auth).map_err(|_| Error::Invalid("invalid authorization endpoint"))?;
    url.query_pairs_mut().extend_pairs([
        ("client_id", config.id.as_str()),
        ("redirect_uri", redirect),
        ("response_type", "code"),
        ("scope", config.scope.as_str()),
        ("state", state),
        ("code_challenge", &challenge(verifier)),
        ("code_challenge_method", "S256"),
    ]);
    if provider == Provider::Google {
        url.query_pairs_mut()
            .extend_pairs([("access_type", "offline"), ("prompt", "consent")]);
    }
    if let Some(email) = hint { url.query_pairs_mut().append_pair("login_hint", email); }
    Ok(url.into())
}
async fn redeem(provider: Provider, config: &Config, existing: Option<&Account>, redirect: &str, code: &str, verifier: &str) -> Result<SignedIn> {
    let mut token = exchange(
        config,
        &[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect),
            ("code_verifier", verifier),
        ],
    )
    .await?;
    // Missing scope means the requested scope set was granted (OAuth 2.0 section 5.1).
    if token.scope.is_none() { token.scope = Some(config.scope.clone()); }
    complete_sign_in(provider, existing, &mut token).await
}

/// A mobile sign-in between opening the system browser and its redirect back to the app.
pub struct Pending {
    provider: Provider,
    config: Config,
    redirect: String,
    state: String,
    verifier: Zeroizing<String>,
    existing: Option<Account>,
}
impl Pending {
    /// The account that signs in again or adds Calendar; `None` for a new sign-in.
    pub fn account(&self) -> Option<&Account> { self.existing.as_ref() }
    /// The URL scheme the system browser session hands back to the app.
    pub fn scheme(&self) -> String {
        self.redirect.split(':').next().unwrap_or_default().to_ascii_lowercase()
    }
    /// True only for this sign-in's own redirect. Any app can open our scheme; only our state may end the wait.
    pub fn accepts(&self, callback: &str) -> bool {
        !matches!(self.code(callback), Err(Error::Invalid("invalid sign-in callback" | "sign-in state mismatch")))
    }
    fn code(&self, callback: &str) -> Result<Zeroizing<String>> {
        let invalid = Error::Invalid("invalid sign-in callback");
        let (Ok(url), Ok(ours)) = (Url::parse(callback), Url::parse(&self.redirect)) else { return Err(invalid) };
        let mut base = url.clone();
        base.set_query(None);
        base.set_fragment(None);
        // Providers may add one trailing slash to a redirect without a path.
        if base.as_str().strip_suffix('/').unwrap_or(base.as_str()) != ours.as_str() {
            return Err(invalid);
        }
        response_code(&url, &self.state)
    }
}
fn mobile_config(provider: Provider) -> Result<(Config, String)> {
    let mobile = MOBILE.get().ok_or(Error::Invalid("sign-in provider is not configured"))?;
    let config = provider.config();
    if config.id.trim().is_empty() {
        return Err(Error::Invalid("sign-in provider is not configured"));
    }
    let redirect = mobile_redirect(provider, &config.id, &mobile.app_id)?;
    Ok((config, redirect))
}
/// Whether `begin` can start: the mobile UI hides the provider's button otherwise.
pub fn mobile_available(provider: Provider) -> bool {
    mobile_config(provider).is_ok()
}
/// The authorization URL for the system browser, and the state to keep until its redirect arrives.
pub fn begin(provider: Provider) -> Result<(String, Pending)> {
    mail_sign_in(provider)?;
    let (config, redirect) = mobile_config(provider)?;
    begin_with(provider, config, redirect, None)
}
/// As desktop's calendar consent: the same Google account signs in for Calendar and Tasks.
/// The pending flow keeps the selected account through the redirect.
pub fn begin_calendar_access(account: &Account) -> Result<(String, Pending)> {
    if !account.google() { return Err(Error::Invalid("Google calendar requires a Google account")); }
    let (mut config, redirect) = mobile_config(Provider::Google)?;
    config.scope = google_scope(&config, account);
    begin_with(Provider::Google, config, redirect, Some(account.clone()))
}
/// As desktop's "Sign in again": the account's own provider replaces its refused token.
pub fn begin_again(account: &Account) -> Result<(String, Pending)> {
    let Auth::OAuth(provider) = account.auth else { return Err(Error::Invalid("not an OAuth account")) };
    if provider == Provider::Google { return begin_calendar_access(account); }
    let (config, redirect) = mobile_config(provider)?;
    begin_with(provider, config, redirect, Some(account.clone()))
}
fn begin_with(provider: Provider, config: Config, redirect: String, existing: Option<Account>) -> Result<(String, Pending)> {
    let pending = Pending { provider, config, redirect, state: random(), verifier: Zeroizing::new(random()), existing };
    let url = authorize_url(provider, &pending.config, &pending.redirect, &pending.state, &pending.verifier, pending.existing.as_ref().map(|a| a.email.as_str()))?;
    Ok((url, pending))
}
/// Exchanges the single-use code. The store commits the credential after checking the target.
pub async fn finish(pending: Pending, callback: &str) -> Result<SignedIn> {
    let code = pending.code(callback)?;
    redeem(pending.provider, &pending.config, pending.existing.as_ref(), &pending.redirect, &code, &pending.verifier).await
}

async fn complete_sign_in(provider: Provider, existing: Option<&Account>, token: &mut Token) -> Result<SignedIn> {
    let (email, display_name, subject) = claims(
        token
            .id_token
            .as_deref()
            .ok_or(Error::Invalid("ID token missing"))?,
    )?;
    let mut account = if let Some(account) = existing {
        account.with_provider_identity(provider, &email, &subject)?
    } else {
        let (imap, smtp) = provider.servers(&email);
        let mut account = Account::new(email.clone(), imap, smtp)?;
        account.auth = Auth::OAuth(provider);
        account.display_name = display_name.clone();
        account
    };
    account.provider_subject = Some(subject);
    account.validate()?;
    if provider == Provider::Google {
        let scopes = token.scope.as_deref().unwrap_or_default();
        if account.auth == Auth::Password {
            if !calendar_allowed(scopes) && !tasks_allowed(scopes) { return Err(Error::CalendarConsent); }
        } else if token.scope.is_some() && !has_scope(scopes, GOOGLE_MAIL_SCOPE) {
            return Err(Error::Invalid("Mail access is required; saved credentials were not replaced"));
        }
    }
    let refresh = token
        .refresh_token
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or(Error::ReauthRequired)?;
    Ok(SignedIn {
        refresh_token: Zeroizing::new(refresh.to_owned()),
        access_token: Zeroizing::new(std::mem::take(&mut token.access_token)),
        expires_in: token.expires_in,
        email,
        display_name,
        account,
        scopes: token.scope.clone().unwrap_or_default(),
    })
}

fn parse_callback(target: &str, state: &str) -> Result<Zeroizing<String>> {
    if !target.starts_with("/?") {
        return Err(Error::Invalid("invalid sign-in callback"));
    }
    let url = Url::parse(&format!("http://localhost{target}"))
        .map_err(|_| Error::Invalid("invalid sign-in callback"))?;
    response_code(&url, state)
}
fn response_code(url: &Url, state: &str) -> Result<Zeroizing<String>> {
    let pairs: Vec<_> = url.query_pairs().collect();
    let one = |key: &str| {
        let mut values = pairs
            .iter()
            .filter(|(k, _)| k == key)
            .map(|(_, v)| v.as_ref());
        let value = values.next();
        if values.next().is_some() {
            None
        } else {
            value
        }
    };
    if one("state") != Some(state) {
        return Err(Error::Invalid("sign-in state mismatch"));
    }
    if let Some(error) = one("error") {
        return Err(if error == "access_denied" {
            Error::Cancelled
        } else {
            Error::Network("authorization failed")
        });
    }
    one("code")
        .filter(|s| !s.is_empty())
        .map(|s| Zeroizing::new(s.into()))
        .ok_or(Error::Invalid("authorization code missing"))
}
/// Microsoft's `localhost` redirect may reach `[::1]` first, so hold that port too, or another
/// local process could take it. A port already taken there gets a fresh pair; IPv6 off: IPv4 only.
async fn listen(provider: Provider) -> Result<(TcpListener, Option<TcpListener>)> {
    for _ in 0..8 {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        if provider == Provider::Google { return Ok((listener, None)); }
        match TcpListener::bind(("::1", listener.local_addr()?.port())).await {
            Ok(v6) => return Ok((listener, Some(v6))),
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => continue,
            Err(_) => return Ok((listener, None)),
        }
    }
    Err(Error::Network("no free sign-in port"))
}
async fn callback(listener: &TcpListener, v6: Option<&TcpListener>, state: &str) -> Result<Zeroizing<String>> {
    loop {
        let (mut stream, _) = match v6 {
            Some(v6) => tokio::select! { accepted = listener.accept() => accepted, accepted = v6.accept() => accepted },
            None => listener.accept().await,
        }?;
        let request = tokio::time::timeout(Duration::from_secs(3), async {
            let mut bytes = Zeroizing::new(Vec::new());
            while bytes.len() < 8192 && !bytes.ends_with(b"\r\n\r\n") {
                let byte = stream.read_u8().await?;
                bytes.push(byte);
            }
            Ok::<_, std::io::Error>(bytes)
        })
        .await;
        let Ok(Ok(request)) = request else { continue };
        let line = std::str::from_utf8(&request)
            .ok()
            .and_then(|r| r.lines().next())
            .unwrap_or("");
        let parts: Vec<_> = line.split_whitespace().collect();
        if parts.len() != 3 || parts[0] != "GET" || !parts[2].starts_with("HTTP/1.") {
            continue;
        }
        // Browsers may request a favicon before/after the redirect; it is not an OAuth response.
        if !parts[1].starts_with("/?") {
            continue;
        }
        let result = parse_callback(parts[1], state);
        // Any local process can reach the port; only our state may end the wait.
        let ours = !matches!(result, Err(Error::Invalid("invalid sign-in callback" | "sign-in state mismatch")));
        let body =
            "<!doctype html><title>lagom</title><p>You can close this tab and return to lagom.</p>";
        let status = if result.is_ok() {
            "200 OK"
        } else {
            "400 Bad Request"
        };
        let reply = format!("HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nContent-Security-Policy: default-src 'none'\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        let _ =
            tokio::time::timeout(Duration::from_secs(3), stream.write_all(reply.as_bytes())).await;
        if ours { return result; }
    }
}

#[derive(Deserialize)]
struct Claims {
    sub: String,
    email_verified: Option<bool>,
    email: Option<String>,
    preferred_username: Option<String>,
    name: Option<String>,
}
fn id_token_claims(jwt: &str) -> Result<Claims> {
    let parts: Vec<_> = jwt.split('.').collect();
    if parts.len() != 3 {
        return Err(Error::Invalid("invalid ID token"));
    }
    // No signature check: this ID token came directly from the token endpoint over verified TLS.
    let payload = Zeroizing::new(
        URL_SAFE_NO_PAD
            .decode(parts[1])
            .map_err(|_| Error::Invalid("invalid ID token"))?,
    );
    let claims: Claims =
        serde_json::from_slice(&payload).map_err(|_| Error::Invalid("invalid ID token claims"))?;
    if claims.sub.is_empty() { return Err(Error::Invalid("invalid ID token claims")); }
    Ok(claims)
}
fn claims(jwt: &str) -> Result<(String, String, String)> {
    let claims = id_token_claims(jwt)?;
    if claims.email_verified == Some(false) {
        return Err(Error::Invalid("Email address has not been verified"));
    }
    let email = claims
        .email
        .or(claims.preferred_username)
        .ok_or(Error::Invalid("email missing from ID token"))?;
    if email.parse::<lettre::Address>().is_err()
        || email.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(Error::Invalid("invalid ID token email"));
    }
    let name = claims.name.unwrap_or_else(|| email.clone());
    if name.chars().any(char::is_control) {
        return Err(Error::Invalid("invalid ID token name"));
    }
    Ok((email, name, claims.sub))
}

pub(crate) fn http(timeout: Duration) -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .use_rustls_tls()
        .connect_timeout(Duration::from_secs(10))
        .timeout(timeout)
        // Never forward credentials to a redirect target.
        .redirect_policy(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| Error::Network("HTTP client failed"))
}
pub(crate) async fn body(response: reqwest::Response) -> Result<Zeroizing<Vec<u8>>> {
    body_limit(response, 256 * 1024).await
}
pub(crate) async fn body_limit(mut response: reqwest::Response, limit: usize) -> Result<Zeroizing<Vec<u8>>> {
    let mut bytes = Zeroizing::new(Vec::new());
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| Error::Network("HTTP response failed"))?
    {
        if bytes.len() + chunk.len() > limit {
            return Err(Error::Network("HTTP response too large"));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}
#[derive(Deserialize)]
struct Token {
    access_token: String,
    expires_in: u64,
    token_type: String,
    refresh_token: Option<String>,
    id_token: Option<String>,
    scope: Option<String>,
}
impl Drop for Token {
    fn drop(&mut self) {
        self.access_token.zeroize();
        self.refresh_token.zeroize();
        self.id_token.zeroize();
    }
}
async fn exchange(config: &Config, fields: &[(&str, &str)]) -> Result<Token> {
    let form = {
        let mut form = url::form_urlencoded::Serializer::new(String::new());
        form.extend_pairs(fields.iter().copied()).append_pair("client_id", &config.id);
        if !config.secret.is_empty() { form.append_pair("client_secret", &config.secret); }
        Zeroizing::new(form.finish())
    };
    let response = http(Duration::from_secs(30))?
        .post(&config.token)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(form.to_string())
        .send()
        .await
        .map_err(|_| Error::Network("token endpoint unavailable"))?;
    let status = response.status();
    let bytes = body(response).await?;
    if !status.is_success() {
        #[derive(Deserialize)]
        struct Failure {
            error: String,
        }
        return Err(match serde_json::from_slice::<Failure>(&bytes) {
            Ok(f) if f.error == "invalid_grant" => Error::ReauthRequired,
            _ => Error::Network("token request rejected"),
        });
    }
    let token: Token =
        serde_json::from_slice(&bytes).map_err(|_| Error::Network("invalid token response"))?;
    if token.access_token.is_empty()
        || token.access_token.chars().any(char::is_control)
        || !token.token_type.eq_ignore_ascii_case("Bearer")
        || token.expires_in == 0
    {
        return Err(Error::Network("invalid access token"));
    }
    Ok(token)
}
struct Cached {
    token: Zeroizing<String>,
    expires: Instant,
    /// Straight from a sign-in, not yet from a refresh.
    signed_in: bool,
}
impl Cached {
    fn from_token(token: &mut Token) -> Self {
        Self {
            token: Zeroizing::new(std::mem::take(&mut token.access_token)),
            expires: Instant::now()
                + Duration::from_secs(token.expires_in.min(86400).saturating_sub(30)),
            signed_in: false,
        }
    }
}
impl SignedIn {
    pub(crate) fn cache_access(&mut self, account: &Account) {
        let cached = Cached {
            token: std::mem::take(&mut self.access_token),
            expires: Instant::now() + Duration::from_secs(self.expires_in.min(86400).saturating_sub(30)),
            signed_in: true,
        };
        caches().lock().unwrap_or_else(|e| e.into_inner()).insert(account.secret_key().into(),
            Arc::new(tokio::sync::Mutex::new(Some(cached))));
    }
}
type TokenCache = Arc<tokio::sync::Mutex<Option<Cached>>>;
fn caches() -> &'static Mutex<HashMap<String, TokenCache>> {
    static CACHE: OnceLock<Mutex<HashMap<String, TokenCache>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}
fn cache(id: &str) -> TokenCache {
    caches()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(id.into())
        .or_default()
        .clone()
}
/// The token of a sign-in that no request has refused yet, or one being refreshed right now.
pub(crate) fn newly_signed_in(id: &str) -> bool {
    cache(id).try_lock().map_or(true, |c| c.as_ref().is_some_and(|c| c.signed_in && c.expires > Instant::now()))
}
pub(crate) fn forget(id: &str) {
    caches()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(id);
}
thread_local! { static REFRESH_STORE: std::cell::RefCell<Option<std::path::PathBuf>> = const { std::cell::RefCell::new(None) }; }
/// Selects the database for token rotations on this worker thread.
pub fn configure_refresh_store(path: &std::path::Path) {
    REFRESH_STORE.with_borrow_mut(|store| *store = Some(path.to_owned()));
}
/// The token for Google Calendar and Tasks.
pub(crate) async fn google_token(account: &Account, rejected: Option<&str>) -> Result<Zeroizing<String>> {
    let login = account.google_login();
    match access_token(&login, rejected).await {
        // Its mail does not need this secret, so a lost one only asks for a new grant.
        Err(Error::Secret) if account.google_hosted_password() && login.password_missing() => Err(Error::ReauthRequired),
        result => result,
    }
}
/// `rejected` is the token refused by the server. Concurrent IMAP/SMTP retries share one refresh.
pub(crate) async fn access_token(account: &Account, rejected: Option<&str>) -> Result<Zeroizing<String>> {
    let Auth::OAuth(provider) = account.auth else {
        return Err(Error::Invalid("not an OAuth account"));
    };
    access_token_with(account, rejected, &provider.config()).await
}
async fn access_token_with(
    account: &Account,
    rejected: Option<&str>,
    config: &Config,
) -> Result<Zeroizing<String>> {
    if config.id.trim().is_empty() {
        return Err(Error::Invalid("sign-in provider is not configured"));
    }
    let cache = cache(account.secret_key());
    let mut cached = cache.lock().await;
    if let Some(c) = cached
        .as_ref()
        .filter(|c| c.expires > Instant::now() && rejected != Some(c.token.as_str()))
    {
        return Ok(c.token.clone());
    }
    *cached = None;
    let old = account.password()?;
    let mut fields = vec![("grant_type", "refresh_token"), ("refresh_token", old.as_str())];
    // Google refreshes keep the grant; mail must not narrow a calendar-enabled token.
    if account.auth != Auth::OAuth(Provider::Google) { fields.push(("scope", config.scope.as_str())); }
    let mut token = exchange(config, &fields).await?;
    if let (Some(subject), Some(jwt)) = (&account.provider_subject, &token.id_token) {
        if id_token_claims(jwt)?.sub != *subject { return Err(Error::ReauthRequired); }
    }
    if let Some(refresh) = token.refresh_token.as_deref().filter(|s| !s.is_empty()) {
        REFRESH_STORE.with_borrow(|store| match store {
            Some(path) => crate::store::Store::persist_rotated_token(path, account, &old, refresh),
            None => account.set_password(refresh),
        })?;
    }
    let c = Cached::from_token(&mut token);
    let result = c.token.clone();
    *cached = Some(c);
    Ok(result)
}

#[cfg(test)]
mod tests;

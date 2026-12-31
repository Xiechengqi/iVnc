//! Browser sessions are independent of HTTP Basic's browser credential cache.
//! Only token digests are retained, in memory; a restart ends every session.

mod password;

use super::access::{normalize_ip, AccessConfig, AccessPolicy, TrustedProxies, ValidationError};
use super::{http_server::HttpPeerAddr, SharedState};
use crate::config::{HttpConfig, DEFAULT_BASIC_AUTH_PASSWORD};
use axum::{
    body::Body,
    extract::{Extension, State},
    http::{header, HeaderMap, HeaderValue, Method, Request, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use base64::Engine;
use password::{Password, PasswordFile};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    future::Future,
    net::IpAddr,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use tokio::sync::{watch, OwnedSemaphorePermit, Semaphore};

const SESSION_LIMIT: usize = 64;
const LOGIN_WINDOW: Duration = Duration::from_secs(15 * 60);
const LOGIN_FAILURE_LIMIT: usize = 8;
const LOGIN_SOURCE_LIMIT: usize = 4096;

type TokenDigest = [u8; 32];
pub(crate) fn digest(text: &str) -> TokenDigest {
    Sha256::digest(text.as_bytes()).into()
}
pub(crate) fn equal_digest(a: &TokenDigest, b: &TokenDigest) -> bool {
    use argon2::password_hash::Output;
    matches!((Output::new(a), Output::new(b)), (Ok(a), Ok(b)) if a == b)
}
fn equal_secret(a: &str, b: &str) -> bool {
    equal_digest(&digest(a), &digest(b))
}

struct Session {
    created: Instant,
    used: Instant,
    csrf: String,
    source: LoginSource,
}

#[derive(Clone, Copy)]
enum LoginSource {
    Password,
    IpWhitelist(IpAddr),
}
struct Attempts {
    since: Instant,
    remaining: Arc<Semaphore>,
}
struct Inner {
    password: Password,
    password_change_required: bool,
    revision: u64,
    sessions: HashMap<TokenDigest, Session>,
    attempts: HashMap<IpAddr, Attempts>,
    access: AccessPolicy,
}

pub struct AuthStore {
    enabled: bool,
    cookie_name: String,
    idle: Duration,
    maximum: Duration,
    inner: Mutex<Inner>,
    password_file: Option<PasswordFile>,
    basic_jobs: Arc<Semaphore>,
    login_jobs: Arc<Semaphore>,
    password_writer: Arc<tokio::sync::Mutex<()>>,
    changes: watch::Sender<u64>,
    trusted_proxies: TrustedProxies,
    access_path: PathBuf,
    access_writer: Mutex<()>,
}

enum AccessEdit {
    Replace(AccessPolicy, Option<String>),
    AddCurrent(IpAddr),
}

#[derive(Debug)]
enum AccessWriteError {
    Stale,
    Invalid(ValidationError),
    Storage(String),
}

fn access_etag(config: &AccessConfig) -> String {
    let bytes = serde_json::to_vec(config).expect("IP access settings serialize to JSON");
    format!("\"{:x}\"", Sha256::digest(bytes))
}

#[derive(Clone)]
enum Identity {
    Disabled,
    Basic(u64),
    Session(TokenDigest, u64),
}

/// Attached once by the HTTP middleware and carried into long-lived sockets.
#[derive(Clone)]
pub struct AuthContext {
    store: Arc<AuthStore>,
    identity: Identity,
}

/// Set by the accepted transport, never by untrusted Forwarded headers.
#[derive(Clone, Copy, Default)]
pub struct TransportSecurity(pub bool);

impl AuthStore {
    pub fn new(config: &HttpConfig) -> Self {
        #[cfg(not(test))]
        let home = crate::paths::ivnc_home();
        // Unrelated unit tests construct SharedState with synthetic credentials.
        // Never let them reset a real password file.
        #[cfg(test)]
        let home = std::env::temp_dir().join(format!("ivnc-auth-unit-{}", uuid::Uuid::new_v4()));
        Self::with_home(config, home, crate::remote::worker::is_worker())
    }

    pub(super) fn with_home(config: &HttpConfig, home: PathBuf, worker: bool) -> Self {
        let access_path = home.join("access.json");
        let access = AccessPolicy::load(&access_path);
        let password_file = (config.basic_auth_enabled && !worker)
            .then(|| PasswordFile::new(home.join("password.json"), config));
        let mut password = Password::Cached(password::fast(&config.basic_auth_password));
        if let Some(file) = &password_file {
            password = file.load(password);
        }
        // Older versions allowed saving the default. IP sessions never check a password.
        let password_change_required = password_file.is_some()
            && match &password {
                Password::Cached(_) => config.basic_auth_password == DEFAULT_BASIC_AUTH_PASSWORD,
                Password::Saved { hash, .. } => {
                    crate::remote::store::verify_password(hash, DEFAULT_BASIC_AUTH_PASSWORD)
                }
                Password::Locked => false,
            };
        Self {
            enabled: config.basic_auth_enabled,
            cookie_name: format!("ivnc_session_{}", config.port),
            idle: Duration::from_secs(config.auth_session_idle_seconds),
            maximum: Duration::from_secs(config.auth_session_max_seconds),
            inner: Mutex::new(Inner {
                password,
                password_change_required,
                revision: 0,
                sessions: HashMap::new(),
                attempts: HashMap::new(),
                access,
            }),
            password_file,
            basic_jobs: Arc::new(Semaphore::new(2)),
            login_jobs: Arc::new(Semaphore::new(1)),
            password_writer: Arc::default(),
            changes: watch::channel(0).0,
            trusted_proxies: TrustedProxies::new(&config.trusted_proxy_cidrs),
            access_path,
            access_writer: Mutex::new(()),
        }
    }

    fn password_change_required(&self) -> bool {
        self.inner.lock().unwrap().password_change_required
    }

    fn client_ip(&self, peer: HttpPeerAddr, headers: &HeaderMap) -> Option<IpAddr> {
        self.trusted_proxies.client_ip(peer.0.ip(), headers)
    }

    fn disabled(self: &Arc<Self>) -> AuthContext {
        AuthContext {
            store: self.clone(),
            identity: Identity::Disabled,
        }
    }

    fn session_valid(&self, session: &Session) -> bool {
        session.used.elapsed() < self.idle && session.created.elapsed() < self.maximum
    }

    fn cookie_name(&self, headers: &HeaderMap) -> String {
        // Host carries the published port, unlike config.port inside Docker.
        // Cookies do not have port isolation, so give each visible origin a name.
        headers
            .get(header::HOST)
            .and_then(|v| v.to_str().ok())
            .map(|host| {
                let hash = format!("{:x}", Sha256::digest(host.to_ascii_lowercase().as_bytes()));
                format!("ivnc_session_{}", &hash[..16])
            })
            .unwrap_or_else(|| self.cookie_name.clone())
    }

    fn cookie_token<'a>(&self, headers: &'a HeaderMap) -> Option<&'a str> {
        let cookie_name = self.cookie_name(headers);
        let mut found = None;
        for value in headers.get_all(header::COOKIE) {
            for pair in value.to_str().unwrap_or("").split(';') {
                if let Some((name, value)) = pair.trim().split_once('=') {
                    if name == cookie_name {
                        // Ambiguous cookies must not select whichever happens to come first.
                        if found.is_some() {
                            return Some("");
                        }
                        found = Some(value);
                    }
                }
            }
        }
        found
    }

    async fn authenticate(
        self: &Arc<Self>,
        headers: &HeaderMap,
        client_ip: Option<IpAddr>,
    ) -> Option<AuthContext> {
        if !self.enabled {
            return Some(self.disabled());
        }
        if let Some(token) = self.cookie_token(headers) {
            // An expired or signed-out browser must never fall back to cached Basic credentials.
            if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            let key = digest(token);
            let mut inner = self.inner.lock().unwrap();
            let session = inner.sessions.get_mut(&key)?;
            if !self.session_valid(session) {
                inner.sessions.remove(&key);
                return None;
            }
            if let LoginSource::IpWhitelist(bound_ip) = session.source {
                if client_ip.map(normalize_ip) != Some(bound_ip) {
                    return None;
                }
            }
            session.used = Instant::now();
            return Some(AuthContext {
                store: self.clone(),
                identity: Identity::Session(key, inner.revision),
            });
        }
        let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
        let (scheme, encoded) = value.split_once(' ')?;
        if !scheme.eq_ignore_ascii_case("basic") || encoded.len() > 8192 {
            return None;
        }
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .ok()?;
        let colon = decoded.iter().position(|&b| b == b':')?;
        let password = std::str::from_utf8(&decoded[colon + 1..]).ok()?;
        let revision = self.check_password(password, None).await.ok()?.revision;
        Some(AuthContext {
            store: self.clone(),
            identity: Identity::Basic(revision),
        })
    }

    // Return the guard so login cannot issue a session for a superseded password.
    async fn check_password(
        &self,
        password: &str,
        login_ip: Option<IpAddr>,
    ) -> Result<MutexGuard<'_, Inner>, StatusCode> {
        let mut login_job = None;
        if let Some(ip) = login_ip {
            let attempt = self.reserve_login(ip)?;
            if matches!(self.inner.lock().unwrap().password, Password::Saved { .. }) {
                login_job = Some(self.login_jobs.clone().acquire_owned().await.unwrap());
            }
            // Dropping a queued request returns its attempt. Charge only once it runs.
            attempt.forget();
        }
        let candidate = password::fast(password);
        // A previous check may have populated the cache while we waited.
        let (hash, revision) = {
            let inner = self.inner.lock().unwrap();
            match &inner.password {
                Password::Cached(expected) if *expected == candidate => return Ok(inner),
                Password::Saved { hash, failed_basic }
                    if login_ip.is_some() || *failed_basic != Some(candidate) =>
                {
                    (hash.clone(), inner.revision)
                }
                _ => return Err(StatusCode::UNAUTHORIZED),
            }
        };
        let permit = match login_job {
            Some(job) => job,
            None => self
                .basic_jobs
                .clone()
                .try_acquire_owned()
                .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?,
        };
        let password = password.to_owned();
        // Publish the result before waking the next queued login.
        let (_permit, valid) = tokio::task::spawn_blocking(move || {
            (
                permit,
                crate::remote::store::verify_password(&hash, &password),
            )
        })
        .await
        .map_err(|_| StatusCode::UNAUTHORIZED)?;
        let mut inner = self.inner.lock().unwrap();
        if revision != inner.revision {
            return Err(StatusCode::UNAUTHORIZED);
        }
        if !valid {
            if let (None, Password::Saved { failed_basic, .. }) = (login_ip, &mut inner.password) {
                *failed_basic = Some(candidate);
            }
            return Err(StatusCode::UNAUTHORIZED);
        }
        inner.password = Password::Cached(candidate);
        Ok(inner)
    }

    fn reserve_login(&self, ip: IpAddr) -> Result<OwnedSemaphorePermit, StatusCode> {
        let mut inner = self.inner.lock().unwrap();
        inner.attempts.retain(|_, a| {
            a.since.elapsed() < LOGIN_WINDOW
                && a.remaining.available_permits() < LOGIN_FAILURE_LIMIT
        });
        if !inner.attempts.contains_key(&ip) && inner.attempts.len() >= LOGIN_SOURCE_LIMIT {
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        let attempt = inner.attempts.entry(ip).or_insert_with(|| Attempts {
            since: Instant::now(),
            remaining: Arc::new(Semaphore::new(LOGIN_FAILURE_LIMIT)),
        });
        attempt
            .remaining
            .clone()
            .try_acquire_owned()
            .map_err(|_| StatusCode::TOO_MANY_REQUESTS)
    }

    async fn login(
        self: &Arc<Self>,
        ip: IpAddr,
        password: &str,
    ) -> Result<(String, AuthContext), StatusCode> {
        let mut inner = self.check_password(password, Some(ip)).await?;
        inner.attempts.remove(&ip);
        Ok(self.create_session(&mut inner, LoginSource::Password))
    }

    fn create_session(
        self: &Arc<Self>,
        inner: &mut Inner,
        source: LoginSource,
    ) -> (String, AuthContext) {
        inner.sessions.retain(|_, s| self.session_valid(s));
        if inner.sessions.len() >= SESSION_LIMIT {
            if let Some(oldest) = inner
                .sessions
                .iter()
                .min_by_key(|(_, s)| s.used)
                .map(|(k, _)| *k)
            {
                inner.sessions.remove(&oldest);
            }
            self.changes.send_modify(|v| *v = v.wrapping_add(1));
        }
        let token = crate::remote::token();
        let key = digest(&token);
        inner.sessions.insert(
            key,
            Session {
                created: Instant::now(),
                used: Instant::now(),
                csrf: crate::remote::token(),
                source,
            },
        );
        (
            token,
            AuthContext {
                store: self.clone(),
                identity: Identity::Session(key, inner.revision),
            },
        )
    }

    fn ip_login(self: &Arc<Self>, ip: Option<IpAddr>) -> Result<(String, AuthContext), StatusCode> {
        let mut inner = self.inner.lock().unwrap();
        if !self.enabled || !inner.access.matches(ip) {
            return Err(StatusCode::FORBIDDEN);
        }
        Ok(self.create_session(
            &mut inner,
            LoginSource::IpWhitelist(normalize_ip(ip.unwrap())),
        ))
    }

    fn access_status(&self, peer: HttpPeerAddr, headers: &HeaderMap) -> serde_json::Value {
        let client_ip = self.client_ip(peer, headers);
        let inner = self.inner.lock().unwrap();
        json!({
            "enabled": inner.access.config.enabled,
            "ip_allowlist": inner.access.config.ip_allowlist,
            "authentication_enabled": self.enabled,
            "client_ip": client_ip,
            "peer_ip": normalize_ip(peer.0.ip()),
            "matches": inner.access.matches(client_ip),
            "covered": client_ip.is_some_and(|ip| inner.access.covers(ip)),
            "etag": access_etag(&inner.access.config),
        })
    }

    fn update_access(&self, edit: AccessEdit) -> Result<bool, AccessWriteError> {
        // Read, modify and commit under the same writer lock, including full-form saves.
        let _writer = self.access_writer.lock().unwrap();
        let policy = {
            let inner = self.inner.lock().unwrap();
            match edit {
                AccessEdit::AddCurrent(ip) => {
                    if inner.access.covers(ip) {
                        return Ok(false);
                    }
                    let mut config = inner.access.config.clone();
                    config.ip_allowlist.push(normalize_ip(ip).to_string());
                    AccessPolicy::parse(config).map_err(AccessWriteError::Invalid)?
                }
                AccessEdit::Replace(policy, expected) => {
                    if let Some(expected) = expected {
                        let current = access_etag(&inner.access.config);
                        if expected != "*" && !expected.split(',').any(|tag| tag.trim() == current)
                        {
                            return Err(AccessWriteError::Stale);
                        }
                    }
                    policy
                }
            }
        };
        policy
            .save(&self.access_path)
            .map_err(AccessWriteError::Storage)?;
        let mut inner = self.inner.lock().unwrap();
        inner.sessions.retain(|_, session| match session.source {
            LoginSource::Password => true,
            LoginSource::IpWhitelist(ip) => policy.matches(Some(ip)),
        });
        inner.access = policy;
        self.changes.send_modify(|v| *v = v.wrapping_add(1));
        Ok(true)
    }

    fn logout(&self, headers: &HeaderMap) {
        if let Some(token) = self.cookie_token(headers) {
            self.inner.lock().unwrap().sessions.remove(&digest(token));
        }
        self.changes.send_modify(|v| *v = v.wrapping_add(1));
    }

    fn set_cookie(&self, token: &str, secure: bool, headers: &HeaderMap) -> HeaderValue {
        HeaderValue::from_str(&format!(
            "{}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={}{}",
            self.cookie_name(headers),
            self.maximum.as_secs(),
            if secure { "; Secure" } else { "" }
        ))
        .unwrap()
    }

    /// iVnc's management session is never an upstream application's credential.
    pub fn strip_cookie(&self, headers: &mut HeaderMap) {
        let retained = headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(';'))
            .map(str::trim)
            .filter(|p| {
                p.split_once('=')
                    .is_some_and(|(name, _)| !name.starts_with("ivnc_session_"))
            })
            .collect::<Vec<_>>()
            .join("; ");
        headers.remove(header::COOKIE);
        if !retained.is_empty() {
            if let Ok(value) = retained.parse() {
                headers.insert(header::COOKIE, value);
            }
        }
    }

    pub fn is_own_cookie(&self, value: &HeaderValue) -> bool {
        value
            .to_str()
            .ok()
            .and_then(|v| v.split_once('='))
            .is_some_and(|(name, _)| name.trim().starts_with("ivnc_session_"))
    }
}

impl AuthContext {
    pub(super) async fn change_password(&self, password: String) -> Result<bool, String> {
        let auth = self.store.clone();
        let writer = auth.password_writer.clone().lock_owned().await;
        // A concurrent first change may have revoked this request while it waited.
        if self.remaining().is_none() {
            return Ok(false);
        }
        tokio::task::spawn_blocking(move || {
            // Keep persistence and revocation together even if the request is dropped.
            let _writer = writer;
            auth.password_file
                .as_ref()
                .ok_or("Password changes disabled")?
                .save(&password)?;
            let mut inner = auth.inner.lock().unwrap();
            inner.password = Password::Cached(password::fast(&password));
            inner.password_change_required = false;
            inner.revision = inner.revision.wrapping_add(1);
            inner.sessions.clear();
            auth.changes.send_modify(|v| *v = v.wrapping_add(1));
            Ok(true)
        })
        .await
        .map_err(|e| e.to_string())?
    }

    fn method(&self) -> Option<&'static str> {
        let Identity::Session(key, _) = self.identity else {
            return None;
        };
        self.store
            .inner
            .lock()
            .unwrap()
            .sessions
            .get(&key)
            .map(|session| match session.source {
                LoginSource::Password => "password",
                LoginSource::IpWhitelist(_) => "ip_whitelist",
            })
    }

    pub fn csrf(&self) -> Option<String> {
        let Identity::Session(key, _) = self.identity else {
            return None;
        };
        self.store
            .inner
            .lock()
            .unwrap()
            .sessions
            .get(&key)
            .filter(|s| self.store.session_valid(s))
            .map(|s| s.csrf.clone())
    }

    pub fn is_session(&self) -> bool {
        matches!(self.identity, Identity::Session(..))
    }

    fn remaining(&self) -> Option<Duration> {
        let inner = self.store.inner.lock().unwrap();
        match self.identity {
            Identity::Disabled => Some(Duration::MAX),
            Identity::Basic(revision) if revision == inner.revision => Some(Duration::MAX),
            Identity::Session(key, revision) if revision == inner.revision => {
                inner.sessions.get(&key).and_then(|s| {
                    let remaining = self
                        .store
                        .idle
                        .saturating_sub(s.used.elapsed())
                        .min(self.store.maximum.saturating_sub(s.created.elapsed()));
                    (!remaining.is_zero()).then_some(remaining)
                })
            }
            _ => None,
        }
    }

    pub async fn cancelled(&self) {
        let mut changes = self.store.changes.subscribe();
        loop {
            let Some(remaining) = self.remaining() else {
                return;
            };
            tokio::select! {
                _ = changes.changed() => {},
                _ = tokio::time::sleep(remaining.min(Duration::from_secs(3600))) => {},
            }
        }
    }

    pub async fn run<F: Future>(&self, future: F) -> Option<F::Output> {
        tokio::select! { biased; _ = self.cancelled() => None, value = future => Some(value) }
    }
}

/// Full origin comparison (including scheme/default port); no forwarded-header trust.
pub fn same_origin(headers: &HeaderMap, secure: bool, required: bool) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return !required;
    };
    let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let expected = reqwest::Url::parse(&format!(
        "{}://{host}",
        if secure { "https" } else { "http" }
    ));
    let actual = origin
        .to_str()
        .ok()
        .and_then(|v| reqwest::Url::parse(v).ok());
    matches!((expected, actual), (Ok(a), Some(b)) if a.origin() == b.origin() && b.username().is_empty() && b.password().is_none() && b.path() == "/" && b.query().is_none() && b.fragment().is_none())
}

fn csrf_matches(context: &AuthContext, headers: &HeaderMap) -> bool {
    match (
        context.csrf(),
        headers.get("x-ivnc-csrf").and_then(|v| v.to_str().ok()),
    ) {
        (Some(expected), Some(actual)) => equal_secret(actual, &expected),
        _ => false,
    }
}

pub(super) fn no_store(mut response: Response) -> Response {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, max-age=0"),
    );
    response
}

fn failure(status: StatusCode, code: &str) -> Response {
    no_store((status, Json(json!({"error":code}))).into_response())
}

fn public_path(path: &str) -> bool {
    matches!(
        path,
        "/health"
            | "/version"
            | "/manifest.json"
            | "/sw.js"
            | "/auth/login"
            | "/auth/auto-login"
            | "/auth/session"
            | "/auth/logout"
            | "/login.html"
            | "/login.js"
            | "/auth-client.js"
            | "/lib/i18n.js"
            | "/lib/password.js"
    ) || matches!(
        super::embedded_assets::hashed_asset(path),
        Some("login" | "auth-client")
    ) || path.starts_with("/icons/")
        || path.starts_with("/assets/")
}

fn browser_request(headers: &HeaderMap) -> bool {
    headers.contains_key("sec-fetch-mode")
        || headers.contains_key(header::ORIGIN)
        || headers.contains_key(header::COOKIE)
        // Fetch Metadata is absent on ordinary, untrusted HTTP IP origins.
        // A same-origin GET may also omit Origin, including after expiry.
        || headers
            .get(header::USER_AGENT)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("Mozilla/"))
        || headers
            .get(header::ACCEPT)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains("text/html"))
}

fn navigation(req: &Request<Body>) -> bool {
    matches!(*req.method(), Method::GET | Method::HEAD)
        && !req.headers().contains_key(header::UPGRADE)
        && (req
            .headers()
            .get("sec-fetch-mode")
            .is_some_and(|v| v == "navigate")
            || req
                .headers()
                .get(header::ACCEPT)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.contains("text/html")))
}

fn redirect_to_login(uri: &axum::http::Uri) -> Response {
    let mut url = reqwest::Url::parse("http://localhost/auth/login").unwrap();
    url.query_pairs_mut().append_pair("next", &uri.to_string());
    no_store(
        axum::response::Redirect::to(&format!("{}?{}", url.path(), url.query().unwrap()))
            .into_response(),
    )
}

pub async fn middleware(
    State(state): State<Arc<SharedState>>,
    mut req: Request<Body>,
    next: Next,
) -> Response {
    let path = req.uri().path();
    if public_path(path) {
        return next.run(req).await;
    }
    let required = state.auth.password_change_required();
    if path == "/mcp" {
        if !state.config.agent.enabled || crate::remote::worker::is_worker() {
            return StatusCode::NOT_FOUND.into_response();
        }
        if required {
            return failure(StatusCode::FORBIDDEN, "password_change_required");
        }
        if req.headers().contains_key(header::ORIGIN) {
            return failure(StatusCode::FORBIDDEN, "origin_invalid");
        }
        let header = req.headers_mut().remove(header::AUTHORIZATION);
        let access = tokio::task::spawn_blocking(move || {
            let Some(store) = state.app_memory_store(false)? else {
                return Ok(None);
            };
            let key = header
                .as_ref()
                .and_then(|h| h.to_str().ok())
                .and_then(|value| value.split_once(' '))
                .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("Bearer"))
                .map(|(_, key)| key);
            store.authenticate_assistant(key)
        })
        .await;
        let access = match access {
            Ok(Ok(Some(access))) => access,
            Ok(Ok(None)) => return StatusCode::NOT_FOUND.into_response(),
            _ => {
                return (
                    StatusCode::UNAUTHORIZED,
                    [(header::WWW_AUTHENTICATE, "Bearer")],
                )
                    .into_response()
            }
        };
        req.extensions_mut().insert(access);
        return no_store(next.run(req).await);
    }
    if path.starts_with("/remote/v1/apps/") {
        if required {
            return failure(StatusCode::FORBIDDEN, "password_change_required");
        }
        return next.run(req).await;
    }
    let secure = req
        .extensions()
        .get::<TransportSecurity>()
        .copied()
        .unwrap_or_default()
        .0;
    let client_ip = req
        .extensions()
        .get::<HttpPeerAddr>()
        .and_then(|peer| state.auth.client_ip(*peer, req.headers()));
    if let Some(context) = state.auth.authenticate(req.headers(), client_ip).await {
        if required && path != "/api/change-password" {
            if !path.starts_with("/api/") && navigation(&req) {
                return redirect_to_login(req.uri());
            }
            return failure(StatusCode::FORBIDDEN, "password_change_required");
        }
        let websocket = req
            .headers()
            .get(header::UPGRADE)
            .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"websocket"));
        let unsafe_method = !matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS);
        if context.is_session() && (websocket || unsafe_method) {
            if !same_origin(req.headers(), secure, true) {
                return failure(StatusCode::FORBIDDEN, "origin_invalid");
            }
            // Miao has its own CSRF protocol, validated by its upstream server.
            let miao = super::http_server::is_miao_request(req.uri().path(), req.headers());
            if unsafe_method && !miao && !csrf_matches(&context, req.headers()) {
                return failure(StatusCode::FORBIDDEN, "csrf_invalid");
            }
        } else if (state.config.http.basic_auth_enabled
            || matches!(
                req.uri().path(),
                "/api/shutdown" | "/api/settings/access" | "/api/settings/access/current-ip"
            ))
            && (websocket || unsafe_method)
            && !same_origin(req.headers(), secure, false)
        {
            return failure(StatusCode::FORBIDDEN, "origin_invalid");
        }
        let read = matches!(*req.method(), Method::GET | Method::HEAD);
        req.extensions_mut().insert(context);
        let response = next.run(req).await;
        if read
            && response
                .extensions()
                .get::<super::embedded_assets::StaticAsset>()
                .is_some()
        {
            return response;
        }
        return no_store(response);
    }
    if navigation(&req) {
        return redirect_to_login(req.uri());
    }
    let mut response = failure(StatusCode::UNAUTHORIZED, "authentication_required");
    response
        .headers_mut()
        .insert("x-ivnc-auth", HeaderValue::from_static("required"));
    if !browser_request(req.headers()) {
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static("Basic realm=\"ivnc\""),
        );
    }
    response
}

pub async fn login_page(headers: HeaderMap) -> Response {
    let mut response = if super::embedded_assets::has_embedded_assets()
        && std::env::var("IVNC_WEB_ROOT").is_err()
    {
        super::embedded_assets::get_embedded_file("login.html", &headers).await
    } else {
        let root = std::env::var("IVNC_WEB_ROOT").unwrap_or_else(|_| "web/ivnc".into());
        match tokio::fs::read(std::path::Path::new(&root).join("login.html")).await {
            Ok(html) => {
                ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], html).into_response()
            }
            Err(_) => StatusCode::NOT_FOUND.into_response(),
        }
    };
    response.headers_mut().insert("content-security-policy", HeaderValue::from_static("default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; img-src 'self'; connect-src 'self'; base-uri 'self'; frame-ancestors 'self'; form-action 'self'"));
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    );
    no_store(response)
}

#[derive(Deserialize)]
pub struct Login {
    password: String,
}

fn login_response(context: AuthContext, cookie: Option<(String, bool, &HeaderMap)>) -> Response {
    let auth = &context.store;
    let mut response = no_store(
        Json(json!({
            "ok": true, "csrf": context.csrf(),
            "password_change_required": auth.password_change_required(),
        }))
        .into_response(),
    );
    if let Some((token, secure, headers)) = cookie {
        auth.logout(headers);
        response
            .headers_mut()
            .insert(header::SET_COOKIE, auth.set_cookie(&token, secure, headers));
    }
    response
}

pub(crate) async fn login(
    State(state): State<Arc<SharedState>>,
    Extension(transport): Extension<TransportSecurity>,
    Extension(peer): Extension<HttpPeerAddr>,
    headers: HeaderMap,
    Json(body): Json<Login>,
) -> Response {
    if !same_origin(&headers, transport.0, true) {
        return failure(StatusCode::FORBIDDEN, "origin_invalid");
    }
    if !state.config.http.basic_auth_enabled {
        return login_response(state.auth.disabled(), None);
    }
    if body.password.len() > 4096 {
        return failure(StatusCode::BAD_REQUEST, "credentials_too_long");
    }
    match state
        .auth
        .login(
            state.auth.client_ip(peer, &headers).unwrap_or(peer.0.ip()),
            &body.password,
        )
        .await
    {
        Ok((token, context)) => login_response(context, Some((token, transport.0, &headers))),
        Err(status) => {
            tokio::time::sleep(Duration::from_millis(300)).await;
            let mut response = failure(
                status,
                if status == StatusCode::TOO_MANY_REQUESTS {
                    "login_rate_limited"
                } else {
                    "invalid_credentials"
                },
            );
            if status == StatusCode::TOO_MANY_REQUESTS {
                response
                    .headers_mut()
                    .insert(header::RETRY_AFTER, HeaderValue::from_static("900"));
            }
            response
        }
    }
}

pub(crate) async fn status(
    State(state): State<Arc<SharedState>>,
    Extension(peer): Extension<HttpPeerAddr>,
    headers: HeaderMap,
) -> Response {
    let client_ip = state.auth.client_ip(peer, &headers);
    let context = state.auth.authenticate(&headers, client_ip).await;
    let auto_login_available =
        state.auth.enabled && state.auth.inner.lock().unwrap().access.matches(client_ip);
    no_store(Json(json!({"enabled":state.config.http.basic_auth_enabled,"authenticated":context.is_some(),
        "kind":context.as_ref().map(|c| match c.identity { Identity::Disabled=>"disabled", Identity::Basic(_)=>"basic", Identity::Session(..)=>"session" }),
        "method":context.as_ref().and_then(AuthContext::method),
        "password_change_required":context.is_some() && state.auth.password_change_required(),
        "auto_login_available":auto_login_available,
        "auto_login_suppressed":state.auth.cookie_token(&headers) == Some("signed-out"),
        "csrf":context.as_ref().and_then(AuthContext::csrf)})).into_response())
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AutoLogin {
    manual: bool,
}

pub(crate) async fn auto_login(
    State(state): State<Arc<SharedState>>,
    Extension(transport): Extension<TransportSecurity>,
    Extension(peer): Extension<HttpPeerAddr>,
    headers: HeaderMap,
    Json(body): Json<AutoLogin>,
) -> Response {
    if !same_origin(&headers, transport.0, true) {
        return failure(StatusCode::FORBIDDEN, "origin_invalid");
    }
    match state.auth.cookie_token(&headers) {
        Some("") => return failure(StatusCode::BAD_REQUEST, "invalid_session_cookie"),
        Some("signed-out") if !body.manual => {
            return failure(StatusCode::CONFLICT, "auto_login_suppressed");
        }
        _ => {}
    }
    let ip = state.auth.client_ip(peer, &headers);
    if let Some(context) = state
        .auth
        .authenticate(&headers, ip)
        .await
        .filter(AuthContext::is_session)
    {
        return login_response(context, None);
    }
    match state.auth.ip_login(ip) {
        Ok((token, context)) => login_response(context, Some((token, transport.0, &headers))),
        Err(status) => failure(status, "auto_login_unavailable"),
    }
}

pub(crate) async fn access_get(
    State(state): State<Arc<SharedState>>,
    Extension(peer): Extension<HttpPeerAddr>,
    headers: HeaderMap,
) -> Response {
    no_store(Json(state.auth.access_status(peer, &headers)).into_response())
}

pub(crate) async fn access_put(
    State(state): State<Arc<SharedState>>,
    Extension(peer): Extension<HttpPeerAddr>,
    headers: HeaderMap,
    Json(config): Json<AccessConfig>,
) -> Response {
    let policy = match AccessPolicy::parse(config) {
        Ok(policy) => policy,
        Err(error) => return no_store((StatusCode::BAD_REQUEST, Json(error)).into_response()),
    };
    let expected = headers
        .get(header::IF_MATCH)
        .map(|v| v.to_str().unwrap_or("").to_owned());
    write_access(
        &state,
        peer,
        &headers,
        AccessEdit::Replace(policy, expected),
    )
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AddCurrentIp {}

pub(crate) async fn access_add_current(
    State(state): State<Arc<SharedState>>,
    Extension(peer): Extension<HttpPeerAddr>,
    headers: HeaderMap,
    Json(_): Json<AddCurrentIp>,
) -> Response {
    let Some(ip) = state.auth.client_ip(peer, &headers) else {
        return failure(StatusCode::BAD_REQUEST, "access_source_unknown");
    };
    write_access(&state, peer, &headers, AccessEdit::AddCurrent(ip)).await
}

async fn write_access(
    state: &SharedState,
    peer: HttpPeerAddr,
    headers: &HeaderMap,
    edit: AccessEdit,
) -> Response {
    let auth = state.auth.clone();
    match tokio::task::spawn_blocking(move || auth.update_access(edit)).await {
        Ok(Ok(changed)) => {
            if changed {
                log::info!("IP login policy updated through web settings");
            }
            let mut status = state.auth.access_status(peer, headers);
            status["changed"] = json!(changed);
            no_store(Json(status).into_response())
        }
        Ok(Err(AccessWriteError::Stale)) => {
            let mut status = state.auth.access_status(peer, headers);
            status["error"] = json!("access_changed");
            no_store((StatusCode::PRECONDITION_FAILED, Json(status)).into_response())
        }
        Ok(Err(AccessWriteError::Invalid(error))) => {
            no_store((StatusCode::BAD_REQUEST, Json(error)).into_response())
        }
        Ok(Err(AccessWriteError::Storage(error))) => {
            log::warn!("Cannot save IP login policy: {error}");
            failure(StatusCode::INTERNAL_SERVER_ERROR, "access_save_failed")
        }
        Err(_) => failure(StatusCode::INTERNAL_SERVER_ERROR, "access_save_failed"),
    }
}

pub(crate) async fn logout(
    State(state): State<Arc<SharedState>>,
    Extension(transport): Extension<TransportSecurity>,
    Extension(peer): Extension<HttpPeerAddr>,
    headers: HeaderMap,
) -> Response {
    if !same_origin(&headers, transport.0, true) {
        return failure(StatusCode::FORBIDDEN, "origin_invalid");
    }
    if let Some(context) = state
        .auth
        .authenticate(&headers, state.auth.client_ip(peer, &headers))
        .await
    {
        if context.is_session() && !csrf_matches(&context, &headers) {
            return failure(StatusCode::FORBIDDEN, "csrf_invalid");
        }
    }
    state.auth.logout(&headers);
    let mut response = no_store(Json(json!({"ok":true})).into_response());
    // Retain a signed-out marker so cached Basic credentials cannot undo logout.
    response.headers_mut().insert(
        header::SET_COOKIE,
        state.auth.set_cookie("signed-out", transport.0, &headers),
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    fn store() -> Arc<AuthStore> {
        test_store(&HttpConfig::default())
    }
    fn test_store(config: &HttpConfig) -> Arc<AuthStore> {
        Arc::new(AuthStore::new(config))
    }
    fn open(home: &tempfile::TempDir) -> Arc<AuthStore> {
        Arc::new(AuthStore::with_home(
            &HttpConfig::default(),
            home.path().into(),
            false,
        ))
    }
    fn save_web_secret(home: &tempfile::TempDir) {
        open(home)
            .password_file
            .as_ref()
            .unwrap()
            .save("web-secret")
            .unwrap();
    }
    fn basic() -> HeaderMap {
        basic_with(DEFAULT_BASIC_AUTH_PASSWORD)
    }
    fn basic_with(password: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(
            header::AUTHORIZATION,
            format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(format!(":{password}"))
            )
            .parse()
            .unwrap(),
        );
        h
    }

    #[tokio::test]
    async fn password_survives_restart_and_basic_uses_the_cached_digest() {
        let home = tempfile::tempdir().unwrap();
        let s = open(&home);
        let ip = "127.0.0.1".parse().unwrap();
        let (_, session) = s.login(ip, "mypasswd").await.unwrap();
        assert!(session.change_password("web-secret".into()).await.unwrap());
        assert!(session.remaining().is_none());

        let path = home.path().join("password.json");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let record = fs::read_to_string(path).unwrap();
        assert!(!record.contains("mypasswd") && !record.contains("web-secret"));
        assert_eq!(record.matches("$argon2id$").count(), 2);

        let s = open(&home);
        let new = basic_with("web-secret");
        assert!(s.authenticate(&basic(), None).await.is_none());
        assert!(s.authenticate(&new, None).await.is_some());
        let _busy = s.basic_jobs.try_acquire_many(2).unwrap();
        for _ in 0..200 {
            assert!(s.authenticate(&new, None).await.is_some());
            assert!(s.authenticate(&basic(), None).await.is_none());
        }
        assert!(s.login(ip, "web-secret").await.is_ok());
        assert!(open(&home).login(ip, "web-secret").await.is_ok());
    }

    #[tokio::test]
    async fn first_login_waits_only_for_web_capacity_and_cancellation_costs_no_attempts() {
        let home = tempfile::tempdir().unwrap();
        save_web_secret(&home);
        let s = open(&home);
        let ip = "127.0.0.1".parse().unwrap();
        let headers = basic_with("web-secret");
        let _basic = s.basic_jobs.try_acquire_many(2).unwrap();
        assert!(s.authenticate(&headers, None).await.is_none());
        let web = s.login_jobs.try_acquire().unwrap();
        for _ in 0..LOGIN_FAILURE_LIMIT {
            let mut cancelled = std::pin::pin!(s.login(ip, "wrong"));
            assert!(futures::poll!(&mut cancelled).is_pending());
        }
        let mut login = std::pin::pin!(s.login(ip, "web-secret"));
        assert!(futures::poll!(&mut login).is_pending());
        drop(web);
        login.await.unwrap();
        assert!(!s.inner.lock().unwrap().attempts.contains_key(&ip));
        assert!(s.authenticate(&headers, None).await.is_some());
    }

    #[tokio::test]
    async fn repeated_bad_basic_password_skips_argon2() {
        let home = tempfile::tempdir().unwrap();
        save_web_secret(&home);
        let s = open(&home);
        assert!(s.authenticate(&basic(), None).await.is_none());
        let _busy = s.basic_jobs.try_acquire_many(2).unwrap();
        for (password, expected) in [
            ("mypasswd", StatusCode::UNAUTHORIZED),
            ("different", StatusCode::TOO_MANY_REQUESTS),
        ] {
            assert_eq!(s.check_password(password, None).await.err(), Some(expected));
        }
        let (_, session) = s
            .login("127.0.0.1".parse().unwrap(), "web-secret")
            .await
            .unwrap();
        assert!(session.change_password("different".into()).await.unwrap());
        assert!(s
            .authenticate(&basic_with("different"), None)
            .await
            .is_some());
    }

    #[tokio::test]
    async fn only_a_configured_password_change_resets_the_override_and_workers_ignore_it() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("password.json");
        let start = |config: &HttpConfig, worker| {
            Arc::new(AuthStore::with_home(config, home.path().into(), worker))
        };
        save_web_secret(&home);
        let mut config: HttpConfig = toml::from_str(r#"basic_auth_user = "admin""#).unwrap();
        let web = basic_with("web-secret");
        let renamed = start(&config, false);
        assert!(!renamed.password_change_required());
        assert!(path.exists());
        assert!(renamed.authenticate(&web, None).await.is_some());
        assert!(renamed.authenticate(&basic(), None).await.is_none());

        assert!(!start(&config, true).password_change_required());
        config.basic_auth_password = "reset-password".into();
        let reset = basic_with("reset-password");
        let worker = start(&config, true);
        let internal = worker.authenticate(&reset, None).await.unwrap();
        assert!(internal.change_password("ignored".into()).await.is_err());
        assert!(path.exists());
        let s = start(&config, false);
        assert!(!path.exists());
        assert!(!s.password_change_required());
        assert!(s.authenticate(&reset, None).await.is_some());
        assert!(s.authenticate(&web, None).await.is_none());
    }

    #[test]
    fn disabled_auth_ignores_the_default_password() {
        let config = HttpConfig {
            basic_auth_enabled: false,
            ..HttpConfig::default()
        };
        assert!(!test_store(&config).password_change_required());
    }

    #[test]
    fn saved_default_requires_a_change_even_with_a_custom_config() {
        let home = tempfile::tempdir().unwrap();
        let config = HttpConfig {
            basic_auth_password: "custom".into(),
            ..HttpConfig::default()
        };
        PasswordFile::new(home.path().join("password.json"), &config)
            .save("mypasswd")
            .unwrap();
        let store = AuthStore::with_home(&config, home.path().into(), false);
        assert!(store.password_change_required());
    }

    #[tokio::test]
    async fn a_failed_password_write_keeps_credentials_and_connections() {
        let home = tempfile::tempdir().unwrap();
        let s = open(&home);
        let basic_context = s.authenticate(&basic(), None).await.unwrap();
        let (token, session) = s
            .login("127.0.0.1".parse().unwrap(), "mypasswd")
            .await
            .unwrap();
        // Force rename to fail even when running as root.
        fs::create_dir(home.path().join("password.json")).unwrap();
        assert!(session.change_password("unsaved".into()).await.is_err());
        assert_eq!(fs::read_dir(home.path()).unwrap().count(), 1);
        assert!(basic_context.remaining().is_some() && session.remaining().is_some());
        assert!(s.authenticate(&cookie(&s, &token), None).await.is_some());
        assert!(s.authenticate(&basic(), None).await.is_some());
        assert!(s.authenticate(&basic_with("unsaved"), None).await.is_none());
    }

    #[tokio::test]
    async fn corrupt_or_unreadable_records_lock_only_password_login_until_removed() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("password.json");
        let ip = "127.0.0.1".parse().unwrap();
        let s = open(&home);
        s.update_access(AccessEdit::Replace(
            AccessPolicy::parse(AccessConfig {
                enabled: true,
                ip_allowlist: vec!["127.0.0.1".into()],
            })
            .unwrap(),
            None,
        ))
        .unwrap();
        save_web_secret(&home);
        let mut damaged: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        damaged["configured"] = damaged["password"].clone();
        for contents in [serde_json::to_string(&damaged).unwrap(), "{".into()] {
            fs::write(&path, contents).unwrap();
            let s = open(&home);
            assert!(s.authenticate(&basic(), None).await.is_none());
            assert!(s.login(ip, "web-secret").await.is_err());
            let (token, _) = s.ip_login(Some(ip)).unwrap();
            assert!(s
                .authenticate(&cookie(&s, &token), Some(ip))
                .await
                .is_some());
        }
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink("missing", &path).unwrap();
        assert!(open(&home).authenticate(&basic(), None).await.is_none());
        fs::remove_file(path).unwrap();
        assert!(open(&home).authenticate(&basic(), None).await.is_some());
    }

    #[tokio::test]
    async fn racing_password_changes_leave_the_same_password_on_disk() {
        let home = tempfile::tempdir().unwrap();
        let s = open(&home);
        let basic = s.authenticate(&basic(), None).await.unwrap();
        let (_, session) = s
            .login("127.0.0.1".parse().unwrap(), "mypasswd")
            .await
            .unwrap();
        let (a, b) = tokio::join!(
            basic.change_password("first".into()),
            session.change_password("second".into())
        );
        assert_ne!(a.unwrap(), b.unwrap());
        let restarted = open(&home);
        let mut matches = 0;
        for password in ["first", "second"] {
            let h = basic_with(password);
            let current = s.authenticate(&h, None).await.is_some();
            assert_eq!(current, restarted.authenticate(&h, None).await.is_some());
            matches += usize::from(current);
        }
        assert_eq!(matches, 1);
    }

    fn cookie(store: &AuthStore, token: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(
            header::COOKIE,
            format!("{}={token}", store.cookie_name).parse().unwrap(),
        );
        h
    }
    #[tokio::test]
    async fn sessions_survive_requests_without_basic_and_do_not_store_raw_tokens() {
        let s = store();
        let (token, c) = s
            .login("127.0.0.1".parse().unwrap(), "mypasswd")
            .await
            .unwrap();
        assert!(s.authenticate(&cookie(&s, &token), None).await.is_some());
        assert!(c.csrf().is_some());
        assert!(s
            .inner
            .lock()
            .unwrap()
            .sessions
            .contains_key(&digest(&token)));
        assert!(s.authenticate(&HeaderMap::new(), None).await.is_none());
    }
    #[tokio::test]
    async fn logout_and_password_changes_revoke_connections_and_block_basic_fallback() {
        let s = store();
        let basic_context = s.authenticate(&basic(), None).await.unwrap();
        let (token, c) = s
            .login("127.0.0.1".parse().unwrap(), "mypasswd")
            .await
            .unwrap();
        s.logout(&cookie(&s, &token));
        tokio::time::timeout(Duration::from_millis(100), c.cancelled())
            .await
            .unwrap();
        let mut h = basic();
        h.insert(
            header::COOKIE,
            format!("{}=signed-out", s.cookie_name).parse().unwrap(),
        );
        assert!(s.authenticate(&h, None).await.is_none());
        assert!(s.authenticate(&basic(), None).await.is_some());
        assert!(basic_context
            .change_password("new-password".into())
            .await
            .unwrap());
        std::fs::remove_dir_all(s.access_path.parent().unwrap()).unwrap();
        tokio::time::timeout(Duration::from_millis(100), basic_context.cancelled())
            .await
            .unwrap();
        assert!(s.authenticate(&basic(), None).await.is_none());
        assert!(s
            .login("127.0.0.1".parse().unwrap(), "new-password")
            .await
            .is_ok());
    }
    #[tokio::test]
    async fn expirations_are_idle_and_absolute_and_sessions_are_bounded() {
        let s = store();
        let ip = "127.0.0.1".parse().unwrap();
        let (old, c) = s.login(ip, "mypasswd").await.unwrap();
        s.inner
            .lock()
            .unwrap()
            .sessions
            .get_mut(&digest(&old))
            .unwrap()
            .used = Instant::now() - s.idle;
        assert!(c.remaining().is_none());
        assert!(s.authenticate(&cookie(&s, &old), None).await.is_none());
        let (old, c) = s.login(ip, "mypasswd").await.unwrap();
        s.inner
            .lock()
            .unwrap()
            .sessions
            .get_mut(&digest(&old))
            .unwrap()
            .created = Instant::now() - s.maximum;
        assert!(c.remaining().is_none());
        for _ in 0..SESSION_LIMIT + 1 {
            s.login(ip, "mypasswd").await.unwrap();
        }
        assert_eq!(s.inner.lock().unwrap().sessions.len(), SESSION_LIMIT);
    }
    #[tokio::test]
    async fn failed_logins_are_source_limited_without_locking_out_other_sources() {
        let s = store();
        let ip = "127.0.0.1".parse().unwrap();
        for _ in 0..LOGIN_FAILURE_LIMIT {
            assert!(matches!(
                s.login(ip, "wrong").await,
                Err(StatusCode::UNAUTHORIZED)
            ));
        }
        assert!(matches!(
            s.login(ip, "mypasswd").await,
            Err(StatusCode::TOO_MANY_REQUESTS)
        ));
        assert!(s
            .login("127.0.0.2".parse().unwrap(), "mypasswd")
            .await
            .is_ok());
    }
    #[tokio::test]
    async fn origin_csrf_cookie_attributes_and_proxy_filtering() {
        let s = store();
        let (token, c) = s
            .login("127.0.0.1".parse().unwrap(), "mypasswd")
            .await
            .unwrap();
        let mut h = cookie(&s, &token);
        h.insert(header::HOST, "example.test:8007".parse().unwrap());
        h.insert(header::ORIGIN, "http://example.test:8007".parse().unwrap());
        assert!(same_origin(&h, false, true));
        assert!(!same_origin(&h, true, true));
        assert!(!csrf_matches(&c, &h));
        h.insert("x-ivnc-csrf", c.csrf().unwrap().parse().unwrap());
        assert!(csrf_matches(&c, &h));
        h.insert(header::ORIGIN, "http://foreign.test:8007".parse().unwrap());
        assert!(!same_origin(&h, false, true));
        assert!(!s
            .set_cookie(&token, false, &h)
            .to_str()
            .unwrap()
            .contains("Secure"));
        assert!(s
            .set_cookie(&token, true, &h)
            .to_str()
            .unwrap()
            .contains("; Secure"));
        h.append(
            header::COOKIE,
            "miao_session=keep; unrelated=keep".parse().unwrap(),
        );
        s.strip_cookie(&mut h);
        assert_eq!(h[header::COOKIE], "miao_session=keep; unrelated=keep");
    }
    #[tokio::test]
    async fn duplicate_cookies_and_new_process_sessions_are_rejected() {
        let s = store();
        let (token, _) = s
            .login("127.0.0.1".parse().unwrap(), "mypasswd")
            .await
            .unwrap();
        let mut h = cookie(&s, &token);
        assert!(store().authenticate(&h, None).await.is_none());
        h.append(header::COOKIE, h[header::COOKIE].clone());
        assert!(s.authenticate(&h, None).await.is_none());
    }

    #[test]
    fn published_ports_have_independent_cookie_names() {
        let s = store();
        let mut a = HeaderMap::new();
        a.insert(header::HOST, "192.0.2.1:18007".parse().unwrap());
        let mut b = a.clone();
        b.insert(header::HOST, "192.0.2.1:28007".parse().unwrap());
        assert_ne!(s.cookie_name(&a), s.cookie_name(&b));
    }

    #[test]
    fn http_browsers_without_fetch_metadata_do_not_receive_basic_challenges() {
        let mut headers = HeaderMap::new();
        headers.insert(header::USER_AGENT, "curl/8.0".parse().unwrap());
        assert!(!browser_request(&headers));
        headers.insert(
            header::USER_AGENT,
            "Mozilla/5.0 (iPhone) AppleWebKit/605.1.15".parse().unwrap(),
        );
        assert!(browser_request(&headers));
        headers.remove(header::USER_AGENT);
        headers.insert(
            header::COOKIE,
            "ivnc_session_test=signed-out".parse().unwrap(),
        );
        assert!(browser_request(&headers));
    }

    #[tokio::test]
    async fn current_ip_additions_merge_under_the_writer_lock_and_preserve_the_switch() {
        let store = store();
        let config = AccessConfig {
            enabled: false,
            ip_allowlist: vec!["192.0.2.0/24".into()],
        };
        let etag = access_etag(&config);
        store
            .update_access(AccessEdit::Replace(
                AccessPolicy::parse(config).unwrap(),
                None,
            ))
            .unwrap();
        let add = |ip: &str| {
            store
                .update_access(AccessEdit::AddCurrent(ip.parse().unwrap()))
                .unwrap()
        };
        assert!(!add("::ffff:192.0.2.42"));
        std::thread::scope(|scope| {
            scope.spawn(|| assert!(add("198.51.100.4")));
            scope.spawn(|| assert!(add("2001:db8::4")));
        });
        assert!(!add("2001:db8::4"));
        assert!(matches!(
            store.update_access(AccessEdit::Replace(AccessPolicy::default(), Some(etag))),
            Err(AccessWriteError::Stale)
        ));
        let saved = AccessPolicy::load(&store.access_path);
        assert!(!saved.config.enabled);
        assert_eq!(saved.config.ip_allowlist.len(), 3);
        assert!(saved.covers("198.51.100.4".parse().unwrap()));
        assert!(saved.covers("2001:db8::4".parse().unwrap()));
        std::fs::remove_dir_all(store.access_path.parent().unwrap()).unwrap();
    }

    #[tokio::test]
    async fn ip_sessions_are_source_bound_and_policy_changes_revoke_only_removed_sources() {
        let s = store();
        let address = "192.168.1.20".parse().unwrap();
        let ip = Some(address);
        assert!(s.ip_login(ip).is_err());
        let enabled = |rule: &str| {
            AccessPolicy::parse(AccessConfig {
                enabled: true,
                ip_allowlist: vec![rule.into()],
            })
            .unwrap()
        };
        s.update_access(AccessEdit::Replace(enabled("192.168.1.0/24"), None))
            .unwrap();
        let (token, context) = s.ip_login(ip).unwrap();
        let headers = cookie(&s, &token);
        assert_eq!(context.method(), Some("ip_whitelist"));
        assert!(context.csrf().is_some());
        assert!(s.authenticate(&headers, ip).await.is_some());
        assert!(s
            .authenticate(&headers, Some("::ffff:192.168.1.20".parse().unwrap()))
            .await
            .is_some());
        assert!(s
            .authenticate(&headers, Some("192.168.1.21".parse().unwrap()))
            .await
            .is_none());
        assert!(s.authenticate(&headers, None).await.is_none());
        assert!(s.authenticate(&headers, ip).await.is_some()); // a foreign source cannot revoke the owner
        let (password, password_context) = s.login(address, "mypasswd").await.unwrap();
        assert_eq!(password_context.method(), Some("password"));
        s.update_access(AccessEdit::Replace(enabled("192.168.0.0/16"), None))
            .unwrap();
        assert!(context.remaining().is_some());
        s.update_access(AccessEdit::Replace(enabled("192.168.2.0/24"), None))
            .unwrap();
        tokio::time::timeout(Duration::from_millis(100), context.cancelled())
            .await
            .unwrap();
        assert!(s.authenticate(&headers, ip).await.is_none());
        assert!(s.authenticate(&cookie(&s, &password), None).await.is_some());
        assert!(password_context.remaining().is_some());
        assert!(s.authenticate(&basic(), None).await.is_some());
        assert!(s.ip_login(ip).is_err());
        s.update_access(AccessEdit::Replace(AccessPolicy::default(), None))
            .unwrap();
        std::fs::remove_dir_all(s.access_path.parent().unwrap()).unwrap();
    }

    #[test]
    fn failed_policy_save_does_not_change_authorization_or_create_a_session() {
        let s = store();
        std::fs::create_dir_all(&s.access_path).unwrap();
        let enabled = AccessPolicy::parse(AccessConfig {
            enabled: true,
            ip_allowlist: vec!["192.168.1.0/24".into()],
        })
        .unwrap();
        assert!(s.update_access(AccessEdit::Replace(enabled, None)).is_err());
        assert!(!s.inner.lock().unwrap().access.config.enabled);
        assert!(s.ip_login(Some("192.168.1.20".parse().unwrap())).is_err());
        assert!(s.inner.lock().unwrap().sessions.is_empty());
        std::fs::remove_dir_all(s.access_path.parent().unwrap()).unwrap();
    }

    #[tokio::test]
    async fn an_open_connection_expires_without_another_http_request() {
        let config = HttpConfig {
            auth_session_idle_seconds: 1,
            auth_session_max_seconds: 2,
            ..HttpConfig::default()
        };
        let s = test_store(&config);
        let (_, context) = s
            .login("127.0.0.1".parse().unwrap(), "mypasswd")
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), context.cancelled())
            .await
            .unwrap();
    }
}

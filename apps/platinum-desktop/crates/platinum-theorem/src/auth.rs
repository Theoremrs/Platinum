//! Cancellable async native Theorem authentication controller (`P3-03`, `P3-AT-07`, `P3-AT-08`).
//!
//! Mirrors `apps/theorem-cli/src/login.rs` (device authorization flow via
//! `POST {origin}/oauth/device/code` + `POST {origin}/oauth/device/token`, with
//! PKCE loopback fallback) without blocking the GPUI UI thread, and isolates every
//! in-flight authentication attempt to its captured `(authority_id, origin, attempt_id)`
//! so switching authorities mid-flow never signs into the wrong server or account.

use platinum_core::ids::{AccountId, EnvironmentId};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Write as _;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Standard Theorem CLI OAuth client identifier (`apps/theorem-cli/src/login.rs`).
pub const THEOREM_OAUTH_CLIENT_ID: &str = "theorem-cli";
/// Default Theorem OAuth scopes requested during device/PKCE sign-in.
pub const THEOREM_OAUTH_SCOPE: &str =
    "graph:read graph:write context:read context:write coordination:read run:read run:write";
/// This app's own client. Only the person's own client answers in their name.
pub const DESKTOP_CLIENT_ID: &str = "theorem-desktop";
/// What this app asks for under its own client.
pub const DESKTOP_SCOPE: &str = "graph:read graph:write context:read context:write \
    coordination:read run:read run:write models:invoke";
/// macOS Keychain service name dedicated to Platinum Desktop Theorem credentials.
pub const PLATINUM_KEYCHAIN_SERVICE: &str = "platinum-desktop-theorem";

/// Device authorization challenge returned by `POST {origin}/oauth/device/code`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceCodeChallenge {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    #[serde(default)]
    pub verification_uri_complete: Option<String>,
    #[serde(default = "default_expires_in")]
    pub expires_in: u64,
    #[serde(default = "default_interval")]
    pub interval: u64,
    /// The client the code was issued to; the server does not send it.
    #[serde(default, skip_serializing)]
    pub client_id: String,
}

/// What it takes to renew a hosted sign-in, kept in the Keychain and nowhere
/// else. Its `Debug` shows no token.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Renewal {
    pub access_token: String,
    /// Spent by the server the first time it is used.
    pub refresh_token: String,
    pub client_id: String,
    /// The server that issued both tokens; neither goes anywhere else.
    #[serde(default)]
    pub origin: String,
    /// Unix seconds at which the access token stops working, when the server said.
    #[serde(default)]
    pub expires_at: Option<u64>,
    /// The server refused to renew it: use it until it runs out, then sign in.
    #[serde(default)]
    pub refused: bool,
}

impl std::fmt::Debug for Renewal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Renewal")
            .field("client_id", &self.client_id)
            .field("expires_at", &self.expires_at)
            .field("refused", &self.refused)
            .finish_non_exhaustive()
    }
}

/// How long before its end a sign-in is renewed.
pub const RENEW_AHEAD: Duration = Duration::from_secs(300);

pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

impl Renewal {
    /// Whether `address` is the server this sign-in came from.
    pub fn issued_by(&self, address: &str) -> bool {
        self.origin == address.trim_end_matches('/')
    }

    /// Whether it should be renewed at `now` without waiting to be refused.
    pub fn due(&self, now: u64) -> bool {
        !self.refused
            && self
                .expires_at
                .is_some_and(|end| end <= now + RENEW_AHEAD.as_secs())
    }

    /// The sign-in a token response carries, when it can be renewed at all.
    fn from_response(
        body: &serde_json::Value,
        client_id: &str,
        origin: &str,
        now: u64,
    ) -> Option<Self> {
        let word = |key: &str| body.get(key).and_then(|v| v.as_str()).map(str::to_string);
        Some(Self {
            access_token: word("access_token")?,
            refresh_token: word("refresh_token")?,
            client_id: client_id.to_string(),
            origin: origin.to_string(),
            expires_at: body
                .get("expires_in")
                .and_then(|v| v.as_u64())
                .map(|secs| now + secs),
            refused: false,
        })
    }
}

fn default_expires_in() -> u64 {
    300
}

fn default_interval() -> u64 {
    2
}

/// Completed Theorem OAuth credential response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthenticatedSession {
    pub environment_id: EnvironmentId,
    pub origin: String,
    pub account_id: AccountId,
    pub tenant: String,
    pub access_token: String,
    pub attempt_id: String,
    /// The client that signed in.
    #[serde(default)]
    pub client_id: String,
    #[serde(skip)]
    pub renewal: Option<Renewal>,
}

/// Lifecycle status of an interactive sign-in flow (safe to surface in Settings/Onboarding).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum AuthFlowState {
    Idle,
    RequestingCode {
        environment_id: EnvironmentId,
        origin: String,
        attempt_id: String,
    },
    AwaitingApproval {
        environment_id: EnvironmentId,
        origin: String,
        attempt_id: String,
        user_code: String,
        verification_uri: String,
    },
    Completed {
        environment_id: EnvironmentId,
        account_id: AccountId,
        tenant: String,
    },
    Cancelled {
        environment_id: EnvironmentId,
    },
    Expired {
        environment_id: EnvironmentId,
    },
    Failed {
        environment_id: EnvironmentId,
        message: String,
    },
}

/// Errors produced by Theorem native authentication and credential storage.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AuthError {
    #[error("sign-in cancelled")]
    Cancelled,
    #[error("sign-in code expired; start a new sign-in attempt")]
    Expired,
    #[error("callback state mismatch (expected `{expected}`, received `{received}`)")]
    CallbackStateMismatch { expected: String, received: String },
    #[error("device flow unsupported by server (HTTP {status})")]
    DeviceFlowUnsupported { status: u16 },
    #[error("authority `{origin}` unreachable: {detail}")]
    Unreachable { origin: String, detail: String },
    #[error("authentication refused by server: {0}")]
    Rejected(String),
    #[error("the server will not renew this sign-in")]
    RenewalRefused,
    #[error("keyring storage error: {0}")]
    Keyring(String),
}

/// Abstract credential store allowing real macOS Keychain in production and
/// fault-injectable in-memory storage in deterministic tests (`P3-03 #2`).
pub trait CredentialStore: Send + Sync {
    fn save_token(&self, account_key: &str, token: &str) -> Result<(), AuthError>;
    fn load_token(&self, account_key: &str) -> Result<Option<String>, AuthError>;
    fn delete_token(&self, account_key: &str) -> Result<(), AuthError>;
}

/// Real macOS Keychain credential store backed by `/usr/bin/security`.
#[derive(Debug, Clone)]
pub struct MacOsKeychainStore {
    service: String,
}

impl Default for MacOsKeychainStore {
    fn default() -> Self {
        Self::new(PLATINUM_KEYCHAIN_SERVICE)
    }
}

impl MacOsKeychainStore {
    pub fn new(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
        }
    }
}

fn security_quote(value: &str) -> Result<String, AuthError> {
    if value.bytes().any(|b| b == 0 || b == b'\n' || b == b'\r') {
        return Err(AuthError::Keyring(
            "keychain identifier contains forbidden control character".to_string(),
        ));
    }
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        if ch == '\\' || ch == '"' {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('"');
    Ok(out)
}

fn hex_encode_bytes(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn format_security_add_command(
    service: &str,
    account_key: &str,
    token: &str,
) -> Result<String, AuthError> {
    let quoted_service = security_quote(service)?;
    let quoted_account = security_quote(account_key)?;
    let hex_token = hex_encode_bytes(token.as_bytes());
    Ok(format!(
        "add-generic-password -U -s {quoted_service} -a {quoted_account} -X \"{hex_token}\"\n"
    ))
}

impl CredentialStore for MacOsKeychainStore {
    fn save_token(&self, account_key: &str, token: &str) -> Result<(), AuthError> {
        let cmd_line = format_security_add_command(&self.service, account_key, token)?;
        let mut child = Command::new("/usr/bin/security")
            .arg("-i")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| AuthError::Keyring(e.to_string()))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(cmd_line.as_bytes())
                .map_err(|e| AuthError::Keyring(e.to_string()))?;
        }
        let out = child
            .wait_with_output()
            .map_err(|e| AuthError::Keyring(e.to_string()))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(AuthError::Keyring(
                String::from_utf8_lossy(&out.stderr).trim().to_string(),
            ))
        }
    }

    fn load_token(&self, account_key: &str) -> Result<Option<String>, AuthError> {
        let out = Command::new("/usr/bin/security")
            .args([
                "find-generic-password",
                "-s",
                &self.service,
                "-a",
                account_key,
                "-w",
            ])
            .output()
            .map_err(|e| AuthError::Keyring(e.to_string()))?;
        if out.status.success() {
            let token = String::from_utf8_lossy(&out.stdout).trim().to_string();
            Ok((!token.is_empty()).then_some(token))
        } else {
            let stderr = String::from_utf8_lossy(&out.stderr);
            if stderr.contains("could not be found") {
                Ok(None)
            } else {
                Err(AuthError::Keyring(stderr.trim().to_string()))
            }
        }
    }

    fn delete_token(&self, account_key: &str) -> Result<(), AuthError> {
        let out = Command::new("/usr/bin/security")
            .args([
                "delete-generic-password",
                "-s",
                &self.service,
                "-a",
                account_key,
            ])
            .output()
            .map_err(|e| AuthError::Keyring(e.to_string()))?;
        if out.status.success() {
            Ok(())
        } else {
            let stderr = String::from_utf8_lossy(&out.stderr);
            if stderr.contains("could not be found") {
                Ok(())
            } else {
                Err(AuthError::Keyring(stderr.trim().to_string()))
            }
        }
    }
}

/// In-memory credential store with optional fault injection for unit/integration tests.
#[derive(Debug, Default, Clone)]
pub struct MemoryCredentialStore {
    tokens: Arc<Mutex<BTreeMap<String, String>>>,
    fail_writes: Arc<AtomicBool>,
}

impl MemoryCredentialStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_fail_writes(&self, fail: bool) {
        self.fail_writes.store(fail, Ordering::SeqCst);
    }
}

impl CredentialStore for MemoryCredentialStore {
    fn save_token(&self, account_key: &str, token: &str) -> Result<(), AuthError> {
        if self.fail_writes.load(Ordering::SeqCst) {
            return Err(AuthError::Keyring("simulated keychain lock".to_string()));
        }
        self.tokens
            .lock()
            .expect("cred store poisoned")
            .insert(account_key.to_string(), token.to_string());
        Ok(())
    }

    fn load_token(&self, account_key: &str) -> Result<Option<String>, AuthError> {
        Ok(self
            .tokens
            .lock()
            .expect("cred store poisoned")
            .get(account_key)
            .cloned())
    }

    fn delete_token(&self, account_key: &str) -> Result<(), AuthError> {
        self.tokens
            .lock()
            .expect("cred store poisoned")
            .remove(account_key);
        Ok(())
    }
}

/// Cancellable handle owned by one authority sign-in attempt.
#[derive(Debug, Clone)]
pub struct AuthCancellationToken {
    cancelled: Arc<AtomicBool>,
}

impl Default for AuthCancellationToken {
    fn default() -> Self {
        Self::new()
    }
}

impl AuthCancellationToken {
    pub fn new() -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

/// Authority-scoped PKCE verifier/challenge pair for browser loopback fallback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PkceChallenge {
    pub state: String,
    pub code_verifier: String,
    pub code_challenge: String,
}

impl PkceChallenge {
    /// Generate a fresh S256 PKCE challenge + opaque state parameter.
    pub fn generate() -> Self {
        let state = uuid::Uuid::new_v4().to_string();
        let verifier = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let digest = Sha256::digest(verifier.as_bytes());
        let challenge = base64_url_no_pad(&digest);
        Self {
            state,
            code_verifier: verifier,
            code_challenge: challenge,
        }
    }

    /// Verify a loopback OAuth callback `state` strictly before exchanging the code.
    pub fn verify_callback_state(&self, received: &str) -> Result<(), AuthError> {
        if received == self.state {
            Ok(())
        } else {
            Err(AuthError::CallbackStateMismatch {
                expected: self.state.clone(),
                received: received.to_string(),
            })
        }
    }
}

fn base64_url_no_pad(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity((bytes.len() * 4).div_ceil(3));
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        }
    }
    out
}

/// Async native Theorem OAuth device-flow client.
#[derive(Clone)]
pub struct TheoremAuthClient {
    http: reqwest::Client,
    credentials: Arc<dyn CredentialStore>,
    /// A renewal token works once: only one request spends one at a time.
    renewing: Arc<tokio::sync::Mutex<()>>,
}

impl TheoremAuthClient {
    pub fn new(credentials: Arc<dyn CredentialStore>) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            http,
            credentials,
            renewing: Arc::default(),
        }
    }

    pub fn with_macos_keychain() -> Self {
        let service = std::env::var("PLATINUM_KEYCHAIN_SERVICE")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| PLATINUM_KEYCHAIN_SERVICE.to_string());
        Self::new(Arc::new(MacOsKeychainStore::new(service)))
    }

    /// Build a deterministic keyring key scoped strictly to `(environment_id, account_id)`.
    pub fn credential_key(env_id: &EnvironmentId, account_id: &AccountId) -> String {
        format!("{}::{}", env_id.as_str(), account_id.as_str())
    }

    pub fn store_session_token(&self, session: &AuthenticatedSession) -> Result<(), AuthError> {
        let key = Self::credential_key(&session.environment_id, &session.account_id);
        match &session.renewal {
            Some(renewal) => self.save_renewal(&session.environment_id, renewal)?,
            None => self.forget_renewal(&session.environment_id)?,
        }
        self.credentials.save_token(&key, &session.access_token)
    }

    fn renewal_key(env_id: &EnvironmentId) -> String {
        format!("{}::renewal", env_id.as_str())
    }

    /// The renewable sign-in of `env_id`, if it has one.
    pub fn renewal(&self, env_id: &EnvironmentId) -> Result<Option<Renewal>, AuthError> {
        let held = self.credentials.load_token(&Self::renewal_key(env_id))?;
        Ok(held.and_then(|held| serde_json::from_str(&held).ok()))
    }

    fn save_renewal(&self, env_id: &EnvironmentId, renewal: &Renewal) -> Result<(), AuthError> {
        let held = serde_json::to_string(renewal).map_err(|e| AuthError::Keyring(e.to_string()))?;
        self.credentials
            .save_token(&Self::renewal_key(env_id), &held)
    }

    pub fn forget_renewal(&self, env_id: &EnvironmentId) -> Result<(), AuthError> {
        self.credentials.delete_token(&Self::renewal_key(env_id))
    }

    /// Replace `stale` with a fresh access token. A second caller holding the
    /// same stale token gets the first one's answer instead of spending the
    /// renewal token again. The new pair is saved before it is handed out.
    ///
    /// Only the server's refusal is [`AuthError::RenewalRefused`]; it is
    /// remembered, so it is never asked twice. Anything else keeps the sign-in.
    pub async fn renew(
        &self,
        origin: &str,
        env_id: &EnvironmentId,
        stale: &str,
    ) -> Result<String, AuthError> {
        let _one_at_a_time = self.renewing.lock().await;
        let Some(mut renewal) = self.renewal(env_id)? else {
            return Err(AuthError::RenewalRefused);
        };
        let base = origin.trim_end_matches('/');
        if !renewal.issued_by(base) {
            return Err(AuthError::RenewalRefused);
        }
        if renewal.access_token != stale {
            return Ok(renewal.access_token);
        }
        if renewal.refused {
            return Err(AuthError::RenewalRefused);
        }
        let unreachable = |detail: String| AuthError::Unreachable {
            origin: base.to_string(),
            detail,
        };
        let resource = self
            .http
            .get(format!("{base}/.well-known/oauth-protected-resource"))
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|e| unreachable(e.to_string()))?
            .json::<serde_json::Value>()
            .await
            .map_err(|e| unreachable(e.to_string()))?["resource"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| unreachable("the server did not say what it protects".into()))?;
        let response = self
            .http
            .post(format!("{base}/oauth/token"))
            .form(&[
                ("grant_type", "refresh_token"),
                ("client_id", renewal.client_id.as_str()),
                ("refresh_token", renewal.refresh_token.as_str()),
                ("resource", resource.as_str()),
            ])
            .send()
            .await
            .map_err(|e| unreachable(e.to_string()))?;
        let status = response.status().as_u16();
        let body: serde_json::Value = response.json().await.unwrap_or_default();
        if refuses_renewal(status, &body) {
            // Another copy of the app may have renewed it first: its pair is
            // the good one, and writing over it would end it.
            if let Some(theirs) = self.renewal(env_id)?
                && theirs.access_token != stale
            {
                return Ok(theirs.access_token);
            }
            renewal.refused = true;
            self.save_renewal(env_id, &renewal)?;
            return Err(AuthError::RenewalRefused);
        }
        let Some(next) = Renewal::from_response(&body, &renewal.client_id, base, unix_now()) else {
            return Err(unreachable(format!("HTTP {status}")));
        };
        self.save_renewal(env_id, &next)?;
        Ok(next.access_token)
    }

    /// Persist a raw bearer token scoped strictly to `(environment_id, account_id)` (`P4-04`, `F09`).
    pub fn save_raw_token(
        &self,
        env_id: &EnvironmentId,
        account_id: &AccountId,
        token: &str,
    ) -> Result<(), AuthError> {
        let key = Self::credential_key(env_id, account_id);
        self.credentials.save_token(&key, token)
    }

    pub fn load_session_token(
        &self,
        env_id: &EnvironmentId,
        account_id: &AccountId,
    ) -> Result<Option<String>, AuthError> {
        let key = Self::credential_key(env_id, account_id);
        self.credentials.load_token(&key)
    }

    pub fn revoke_session_token(
        &self,
        env_id: &EnvironmentId,
        account_id: &AccountId,
    ) -> Result<(), AuthError> {
        let key = Self::credential_key(env_id, account_id);
        self.forget_renewal(env_id)?;
        self.credentials.delete_token(&key)
    }

    /// Step 1: Request a device authorization code from `POST {origin}/oauth/device/code`,
    /// as this app's own client. A service that does not know it yet is asked
    /// again as the CLI's, so nobody is locked out.
    pub async fn start_device_flow(&self, origin: &str) -> Result<DeviceCodeChallenge, AuthError> {
        match self
            .request_code(origin, DESKTOP_CLIENT_ID, DESKTOP_SCOPE)
            .await?
        {
            Some(challenge) => Ok(challenge),
            None => self
                .request_code(origin, THEOREM_OAUTH_CLIENT_ID, THEOREM_OAUTH_SCOPE)
                .await?
                .ok_or_else(|| AuthError::Rejected("sign-in was refused".to_string())),
        }
    }

    /// A code for `client_id`; none when the service does not take that client.
    async fn request_code(
        &self,
        origin: &str,
        client_id: &str,
        scope: &str,
    ) -> Result<Option<DeviceCodeChallenge>, AuthError> {
        let base = origin.trim_end_matches('/');
        let url = format!("{base}/oauth/device/code");
        let resp = self
            .http
            .post(&url)
            .json(&serde_json::json!({ "client_id": client_id, "scope": scope }))
            .send()
            .await
            .map_err(|e| AuthError::Unreachable {
                origin: base.to_string(),
                detail: e.to_string(),
            })?;

        let status = resp.status().as_u16();
        if matches!(status, 404 | 405 | 501) {
            return Err(AuthError::DeviceFlowUnsupported { status });
        }
        if !resp.status().is_success() {
            let body: serde_json::Value = resp.json().await.unwrap_or_default();
            if refuses_client(status, &body) {
                return Ok(None);
            }
            return Err(AuthError::Rejected(format!("HTTP {status}: {body}")));
        }
        let mut challenge = resp
            .json::<DeviceCodeChallenge>()
            .await
            .map_err(|e| AuthError::Rejected(e.to_string()))?;
        challenge.client_id = client_id.to_string();
        Ok(Some(challenge))
    }

    /// Step 2: Poll `POST {origin}/oauth/device/token` off the UI thread until approved,
    /// cancelled, or expired. Captures exact `(environment_id, origin, attempt_id)`.
    pub async fn poll_device_token(
        &self,
        environment_id: EnvironmentId,
        origin: &str,
        attempt_id: String,
        challenge: &DeviceCodeChallenge,
        cancel: &AuthCancellationToken,
    ) -> Result<AuthenticatedSession, AuthError> {
        let base = origin.trim_end_matches('/');
        let url = format!("{base}/oauth/device/token");
        let deadline = Instant::now() + Duration::from_secs(challenge.expires_in.max(1));
        let mut poll_interval = Duration::from_millis((challenge.interval.max(1) * 1000).min(5000));
        // Allow sub-second polling in tests when server advertises `interval == 0`.
        if challenge.interval == 0 {
            poll_interval = Duration::from_millis(25);
        }

        loop {
            if cancel.is_cancelled() {
                return Err(AuthError::Cancelled);
            }
            if Instant::now() >= deadline {
                return Err(AuthError::Expired);
            }

            let resp = self
                .http
                .post(&url)
                .json(&serde_json::json!({
                    "grant_type": "urn:ietf:params:oauth:grant-type:device_code",
                    "device_code": challenge.device_code,
                    "client_id": challenge.client_id,
                }))
                .send()
                .await
                .map_err(|e| AuthError::Unreachable {
                    origin: base.to_string(),
                    detail: e.to_string(),
                })?;

            if cancel.is_cancelled() {
                return Err(AuthError::Cancelled);
            }

            let status = resp.status();
            let body: serde_json::Value = resp
                .json()
                .await
                .unwrap_or_else(|_| serde_json::json!({ "error": "invalid_response" }));

            if status.is_success()
                && let Some(token) = body.get("access_token").and_then(|v| v.as_str())
            {
                let tenant = body
                    .get("tenant")
                    .or_else(|| body.get("tenant_slug"))
                    .or_else(|| body.get("tenant_id"))
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| {
                        AuthError::Rejected("token response missing tenant identity".to_string())
                    })?
                    .to_string();
                let principal = body
                    .get("principal_id")
                    .or_else(|| body.get("account_id"))
                    .and_then(|v| v.as_str())
                    .unwrap_or(&tenant)
                    .to_string();
                let session = AuthenticatedSession {
                    environment_id,
                    origin: base.to_string(),
                    account_id: AccountId::new(principal),
                    tenant,
                    access_token: token.to_string(),
                    attempt_id,
                    client_id: challenge.client_id.clone(),
                    renewal: Renewal::from_response(&body, &challenge.client_id, base, unix_now()),
                };
                self.store_session_token(&session)?;
                return Ok(session);
            }

            match body.get("error").and_then(|v| v.as_str()) {
                Some("authorization_pending") => {
                    tokio::time::sleep(poll_interval).await;
                }
                Some("slow_down") => {
                    poll_interval += Duration::from_secs(1);
                    tokio::time::sleep(poll_interval).await;
                }
                Some("expired_token") => return Err(AuthError::Expired),
                Some("access_denied") => return Err(AuthError::Cancelled),
                Some(other) => {
                    let desc = body
                        .get("error_description")
                        .and_then(|v| v.as_str())
                        .unwrap_or(other);
                    return Err(AuthError::Rejected(desc.to_string()));
                }
                None => {
                    return Err(AuthError::Rejected(format!("HTTP {}", status.as_u16())));
                }
            }
        }
    }
}

/// The service does not take this client with this scope.
fn refuses_client(status: u16, body: &serde_json::Value) -> bool {
    matches!(status, 400 | 401)
        && matches!(
            body["error"].as_str(),
            Some("invalid_request" | "invalid_scope" | "invalid_client")
        )
}

/// A refusal asks the person to sign in; a server in trouble does not.
fn refuses_renewal(status: u16, body: &serde_json::Value) -> bool {
    matches!(status, 400 | 401)
        && matches!(
            body["error"].as_str(),
            Some("invalid_grant" | "invalid_client")
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_callback_state_mismatch_is_refused() {
        let pkce = PkceChallenge::generate();
        assert!(!pkce.code_challenge.is_empty());
        assert!(pkce.verify_callback_state(&pkce.state).is_ok());
        let err = pkce
            .verify_callback_state("wrong-state")
            .expect_err("mismatch rejected");
        assert!(matches!(err, AuthError::CallbackStateMismatch { .. }));
    }

    #[test]
    fn credential_store_isolates_authorities_and_surfaces_keyring_failure() {
        let mem = Arc::new(MemoryCredentialStore::new());
        let client = TheoremAuthClient::new(mem.clone());

        let env_a = EnvironmentId::new("env-a");
        let env_b = EnvironmentId::new("env-b");
        let acct = AccountId::new("travis");

        let s_a = AuthenticatedSession {
            environment_id: env_a.clone(),
            origin: "https://a.example".to_string(),
            account_id: acct.clone(),
            tenant: "tenant-a".to_string(),
            access_token: "tok-a".to_string(),
            attempt_id: "att-1".to_string(),
            client_id: DESKTOP_CLIENT_ID.to_string(),
            renewal: None,
        };
        client.store_session_token(&s_a).expect("store a");
        assert_eq!(
            client.load_session_token(&env_a, &acct).expect("load a"),
            Some("tok-a".to_string())
        );
        assert_eq!(
            client.load_session_token(&env_b, &acct).expect("load b"),
            None
        );

        mem.set_fail_writes(true);
        let err = client
            .store_session_token(&s_a)
            .expect_err("keyring write error surfaced");
        assert!(matches!(err, AuthError::Keyring(_)));
    }

    #[test]
    fn security_stdin_command_hex_encodes_token_and_rejects_control_chars() {
        let cmd = format_security_add_command(
            PLATINUM_KEYCHAIN_SERVICE,
            "env-a::travis",
            "-tok \"quote\"",
        )
        .expect("valid command");
        assert!(cmd.starts_with(
            "add-generic-password -U -s \"platinum-desktop-theorem\" -a \"env-a::travis\" -X \"2d746f6b202271756f746522\"\n"
        ));
        assert!(!cmd.contains("-tok"));

        let err = format_security_add_command("svc\ninject", "acct", "tok")
            .expect_err("newline must be rejected");
        assert!(matches!(err, AuthError::Keyring(_)));
    }
}

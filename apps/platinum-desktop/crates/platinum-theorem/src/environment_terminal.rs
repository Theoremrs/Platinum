//! The native performer of the shared terminal workbench's terminal effects
//! (SPEC-PLATINUM-UNIFIED-WORKSPACE-1.0 D10, PUW-043/045/046).
//!
//! The shared `theorem-workbench-core` model and `theorem-workbench-process` pane
//! decide what to ask for; this module does what the web client's adapter does with
//! the same effects, against the same owner: the Theorem environment host's
//! `/api/environment/v1/workspaces/{id}/operations/terminal.*` operations and its
//! `/live` stream. It is a port of Theorem-UI `src/lib/workbench/adapter.ts` (the
//! terminal slice), `terminal/session.ts` and `terminal/host.ts` at
//! `fe6ffd5c09c59702d3f23caa3229602548e8e11d`, kept to their behavior:
//!
//! - three versions are three fields and never compared with one another: the
//!   live stream's epoch, the binding epoch (one byte log and screen) and the
//!   program generation;
//! - bytes are applied in order and once; a gap is closed by reading from the
//!   binding's offset again, never by guessing;
//! - the pane mints every input id and names the claim; a repeat of an id whose
//!   reply was lost resends the same body once, under the same claim, and only
//!   inside the binding epoch it was sent in;
//! - closing a view detaches; only `terminalEnd` ends a program, and only on a host
//!   that advertises `terminal.kill`.
//!
//! What it does not yet do is refused by name rather than approximated: a Herdr
//! launch (this client does not read the host's Herdr core identity) and program
//! reports (`terminal.updated` reports are not parsed here).

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use futures::StreamExt as _;
use serde_json::{Value, json};
use theorem_workbench_core::completion::{TerminalAgentGrant, TerminalOpened};
use theorem_workbench_core::effect::{InputKind, TerminalBackend, TerminalClaim};
use theorem_workbench_core::effect::{TerminalControlAction, TerminalOpen};
use theorem_workbench_core::host::{
    ConnectivityState, HostMessage, TerminalAdoption, TerminalProfileInfo, TerminalSessionInfo,
    TerminalSessionState,
};
use theorem_workbench_core::ids::{Actor, EffectId, ResourceRef};
use theorem_workbench_core::{Completion, CompletionPayload, Effect, EffectBody, Inbound, Outcome};

/// The host remembers the last 256 input ids per binding; so does this module.
const LEDGER_SIZE: usize = 256;
/// What each `terminalOpen` answered, kept so an open can be undone after it settled.
const OPENINGS_KEPT: usize = 256;
/// The profile id this client offers for a host PTY.
pub const NATIVE_PROFILE: &str = "native";
/// The profile id the host's Herdr terminals are listed under.
pub const HERDR_PROFILE: &str = "herdr";

/// Where the environment host is and how to present to it. The headers carry the
/// credential, so `Debug` names them without their values.
#[derive(Clone)]
pub struct EnvironmentEndpoint {
    /// `https://host` or `http://127.0.0.1:port`, without a trailing slash.
    pub base_url: String,
    /// The workspace id every operation names.
    pub workspace: String,
    /// Sent on every request: a bearer and the host's tenant binding for a direct
    /// host, or a bearer and a CSRF token through the Theorem product server.
    pub headers: Vec<(String, String)>,
    /// Whether to `POST /workspaces` before the first operation. A direct host needs
    /// it; the product server opens the workspace itself.
    pub open_workspace: bool,
}

impl EnvironmentEndpoint {
    /// A `theorem-ide-host --http` reached directly with its own credential.
    #[must_use]
    pub fn direct_host(base_url: &str, workspace: &str, token: &str, tenant: &str) -> Self {
        Self {
            base_url: base_url.trim_end_matches('/').to_owned(),
            workspace: workspace.to_owned(),
            headers: vec![
                ("authorization".into(), format!("Bearer {token}")),
                ("x-theorem-tenant".into(), tenant.to_owned()),
            ],
            open_workspace: true,
        }
    }

    fn workspace_url(&self) -> String {
        format!(
            "{}/api/environment/v1/workspaces/{}",
            self.base_url,
            encode_segment(&self.workspace)
        )
    }
}

impl fmt::Debug for EnvironmentEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EnvironmentEndpoint")
            .field("base_url", &self.base_url)
            .field("workspace", &self.workspace)
            .field(
                "headers",
                &self
                    .headers
                    .iter()
                    .map(|(name, _)| name)
                    .collect::<Vec<_>>(),
            )
            .field("open_workspace", &self.open_workspace)
            .finish()
    }
}

/// The environment workspace a Theorem project's terminals live in: the product
/// server's own normalization of a project id (`project_workspace` in
/// rustyred-thg-server `theorem_environment.rs` at Theorem 2397ef6b).
#[must_use]
pub fn project_workspace(project: &str) -> String {
    project
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
                ch
            } else {
                '-'
            }
        })
        .take(80)
        .collect()
}

/// Percent-encodes one path segment (RFC 3986 unreserved characters pass).
fn encode_segment(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

// ---- the owner's answers ------------------------------------------------------------

/// A host call that did not succeed: the status when one came back, and the JSON body.
#[derive(Clone, Debug)]
pub struct HostError {
    pub status: Option<u16>,
    pub body: Value,
    pub message: String,
}

/// What the owner answered, as the core's four outcomes. `Accepted` carries a value.
#[derive(Clone, Debug, PartialEq)]
enum Answer<T> {
    Accepted(T),
    Refused { code: String, reason: String },
    Uncertain(String),
    Failed(String),
}

impl<T> Answer<T> {
    fn refused(code: &str, reason: impl Into<String>) -> Self {
        Self::Refused {
            code: code.to_owned(),
            reason: reason.into(),
        }
    }

    fn cast<U>(self) -> Answer<U> {
        match self {
            Self::Accepted(_) => unreachable!("only failures are cast"),
            Self::Refused { code, reason } => Answer::Refused { code, reason },
            Self::Uncertain(reason) => Answer::Uncertain(reason),
            Self::Failed(reason) => Answer::Failed(reason),
        }
    }

    fn outcome(&self) -> Outcome {
        match self {
            Self::Accepted(_) => Outcome::Accepted,
            Self::Refused { code, reason } => Outcome::Refused {
                code: code.clone(),
                reason: reason.clone(),
            },
            Self::Uncertain(reason) => Outcome::Uncertain {
                reason: reason.clone(),
            },
            Self::Failed(reason) => Outcome::Failed {
                reason: reason.clone(),
            },
        }
    }
}

fn detail_of(body: &Value) -> serde_json::Map<String, Value> {
    let mut merged = body.as_object().cloned().unwrap_or_default();
    if let Some(detail) = body.get("detail").and_then(Value::as_object) {
        for (key, value) in detail {
            merged.insert(key.clone(), value.clone());
        }
    }
    merged
}

/// What a host error means (`wire.ts` `classify`). A reply that never came (no
/// status, a timeout, a gateway timeout) is uncertain, because the host may have
/// acted; the host's terminal codes become typed refusals.
fn classify<T>(error: &HostError) -> Answer<T> {
    let detail = detail_of(&error.body);
    let code = error
        .body
        .get("code")
        .or_else(|| error.body.get("error"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let reason = error.message.clone();
    let Some(status) = error.status else {
        return Answer::Uncertain(reason);
    };
    let word = |key: &str| detail.get(key).and_then(Value::as_str).map(str::to_owned);
    match (status, code) {
        (404, "terminal_session_not_found") => Answer::refused(code, reason),
        (503, "terminal_backend_unavailable") => {
            let cause = word("cause");
            let next = word("next_step");
            Answer::refused(
                code,
                match cause {
                    None => reason,
                    Some(cause) => format!(
                        "The terminal backend cannot be used: {cause}.{}",
                        next.map(|n| format!(" {n}")).unwrap_or_default()
                    ),
                },
            )
        }
        (400, "terminal_argument_refused") => Answer::refused(
            code,
            match word("field") {
                None => "The host refused a terminal argument it owns or cannot accept; \
                         nothing started."
                    .to_owned(),
                Some(field) => format!(
                    "The host refused the terminal argument \"{field}\": it is set by the \
                     host, not the client; nothing started."
                ),
            },
        ),
        (409, "terminal_operation_uncertain") => Answer::Uncertain(format!(
            "The host cannot say whether this terminal launch started a program. It was not \
             launched again; look for the terminal in the list before launching another.{}",
            word("operation_id")
                .map(|id| format!(" (operation {id})"))
                .unwrap_or_default()
        )),
        (409, "terminal_control_refused") if word("reason").as_deref() == Some("stale_epoch") => {
            Answer::refused(code, "stale_epoch")
        }
        (409, "terminal_control_refused") if word("reason").is_some() => Answer::Failed(format!(
            "The host refused this write ({}); it was not written.",
            word("reason").unwrap_or_default()
        )),
        (408 | 502 | 504, _) => Answer::Uncertain(reason),
        _ => Answer::Failed(reason),
    }
}

// ---- transport -------------------------------------------------------------------------

#[derive(Clone)]
struct Transport {
    endpoint: EnvironmentEndpoint,
    http: reqwest::Client,
}

impl Transport {
    fn new(endpoint: EnvironmentEndpoint) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { endpoint, http }
    }

    fn request(&self, method: reqwest::Method, url: String) -> reqwest::RequestBuilder {
        let mut request = self.http.request(method, url);
        for (name, value) in &self.endpoint.headers {
            request = request.header(name.as_str(), value.as_str());
        }
        request
    }

    async fn json(&self, request: reqwest::RequestBuilder) -> Result<Value, HostError> {
        let response = request
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(|error| HostError {
                status: None,
                body: Value::Null,
                message: format!("The host did not answer: {error}"),
            })?;
        let status = response.status();
        let text = response.text().await.map_err(|error| HostError {
            status: None,
            body: Value::Null,
            message: format!("The host's answer was cut off: {error}"),
        })?;
        let body: Value = if text.trim().is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap_or(Value::Null)
        };
        if status.is_success() {
            return Ok(body);
        }
        // The host's own words when it gave them; otherwise the problem document a
        // forwarding Theorem server answers with (RFC 7807 `detail` and `code`), so a
        // refusal before the host is never reported as the host's.
        let word = |key: &str| body.get(key).and_then(Value::as_str);
        let message = match (word("message"), word("detail"), word("code")) {
            (Some(message), _, _) => message.to_owned(),
            (None, Some(detail), Some(code)) => format!("{detail} ({code}, {status})"),
            (None, Some(detail), None) => format!("{detail} ({status})"),
            (None, None, _) => format!("The environment answered {status}"),
        };
        Err(HostError {
            status: Some(status.as_u16()),
            body,
            message,
        })
    }

    /// `POST .../operations/{operation}` with the body as the contract defines it.
    async fn operation(&self, operation: &str, body: Value, key: &str) -> Result<Value, HostError> {
        let url = format!("{}/operations/{operation}", self.endpoint.workspace_url());
        self.json(
            self.request(reqwest::Method::POST, url)
                .header("idempotency-key", key)
                .json(&body),
        )
        .await
    }

    async fn open_workspace(&self) -> Result<Value, HostError> {
        let url = format!("{}/api/environment/v1/workspaces", self.endpoint.base_url);
        self.json(
            self.request(reqwest::Method::POST, url)
                .header("idempotency-key", uuid::Uuid::new_v4().to_string())
                .json(&json!({"workspace_id": self.endpoint.workspace})),
        )
        .await
    }

    async fn capabilities(&self) -> Result<Value, HostError> {
        let url = format!("{}/capabilities", self.endpoint.workspace_url());
        self.json(self.request(reqwest::Method::GET, url)).await
    }
}

// ---- one binding ------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Idle,
    Opening,
    Attached,
    Detached,
    Exited,
    Lost,
}

impl fmt::Display for Phase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Idle => "idle",
            Self::Opening => "opening",
            Self::Attached => "attached",
            Self::Detached => "detached",
            Self::Exited => "exited",
            Self::Lost => "lost",
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Connectivity {
    Running,
    Lost {
        reason: Option<String>,
        next_step: Option<String>,
    },
}

impl Connectivity {
    fn words(&self) -> String {
        match self {
            Self::Running => String::new(),
            Self::Lost { reason, next_step } => format!(
                "The host cannot reach this terminal's core ({}).{}",
                reason.as_deref().unwrap_or("unknown cause"),
                next_step
                    .as_deref()
                    .map(|step| format!(" Next: {step}."))
                    .unwrap_or_default()
            ),
        }
    }
}

/// What the host's answer says about reaching the core, or `None` when it says nothing.
fn read_connectivity(value: &Value) -> Option<Connectivity> {
    match value.get("state").and_then(Value::as_str)? {
        "lost" => Some(Connectivity::Lost {
            reason: value
                .get("reason")
                .and_then(Value::as_str)
                .map(str::to_owned),
            next_step: value
                .get("next_step")
                .and_then(Value::as_str)
                .map(str::to_owned),
        }),
        "running" => Some(Connectivity::Running),
        _ => None,
    }
}

/// One input as first sent: the body the repeat resends, and what it was for.
#[derive(Clone, Debug)]
struct Sent {
    body: Value,
    operation: &'static str,
    kind: InputKind,
    claim: (Option<String>, Option<u64>),
    uncertain: bool,
    epoch: Option<u64>,
    blocked: Option<String>,
    fingerprint: String,
    supplied_claim: Option<(String, u64)>,
    target: Option<String>,
}

#[derive(Debug)]
struct Binding {
    terminal_id: Option<String>,
    backend: TerminalBackend,
    profile: Option<String>,
    phase: Phase,
    cols: Option<u16>,
    rows: Option<u16>,
    offset: u64,
    stream_epoch: Option<String>,
    binding_epoch: Option<u64>,
    program: Option<u64>,
    origin: Option<String>,
    process_owned_by: Option<String>,
    connectivity: Connectivity,
    attachment: Option<String>,
    ledger: HashMap<String, Sent>,
    ledger_order: VecDeque<String>,
    superseded: HashMap<String, Option<u64>>,
}

impl Binding {
    fn new(backend: TerminalBackend, profile: Option<String>) -> Self {
        Self {
            terminal_id: None,
            backend,
            profile,
            phase: Phase::Idle,
            cols: None,
            rows: None,
            offset: 0,
            stream_epoch: None,
            binding_epoch: None,
            program: None,
            origin: None,
            process_owned_by: None,
            connectivity: Connectivity::Running,
            attachment: None,
            ledger: HashMap::new(),
            ledger_order: VecDeque::new(),
            superseded: HashMap::new(),
        }
    }

    /// A failure when there is no live program to write to, or the refusal when its
    /// core cannot be reached.
    fn unfit<T>(&self) -> Option<Answer<T>> {
        if self.phase != Phase::Attached {
            return Some(Answer::Failed(format!("the terminal is {}", self.phase)));
        }
        if matches!(self.connectivity, Connectivity::Lost { .. }) {
            return Some(Answer::refused(
                "terminal_core_lost",
                format!("{} Nothing was sent.", self.connectivity.words()),
            ));
        }
        None
    }

    /// The claim a write presents (`session.ts` `claim`): the host's own name for this
    /// attachment, translating a caller's superseded name only within one epoch.
    fn claim<T>(
        &self,
        supplied: Option<&TerminalClaim>,
    ) -> Result<(Option<String>, Option<u64>), Answer<T>> {
        let Some(supplied) = supplied else {
            return Ok((self.attachment.clone(), self.binding_epoch));
        };
        let name = &supplied.attachment;
        if !self.superseded.contains_key(name) || Some(name) == self.attachment.as_ref() {
            return Ok((Some(name.clone()), Some(supplied.epoch)));
        }
        let replaced_in = self.superseded.get(name).copied().flatten();
        if self.attachment.is_some()
            && replaced_in == Some(supplied.epoch)
            && Some(supplied.epoch) == self.binding_epoch
        {
            return Ok((self.attachment.clone(), Some(supplied.epoch)));
        }
        Err(Answer::refused(
            "terminal_attachment_superseded",
            format!(
                "The write named attachment \"{name}\" at binding epoch {}; the host replaced it \
                 with \"{}\", so nothing was sent",
                supplied.epoch,
                self.attachment.as_deref().unwrap_or("none"),
            ),
        ))
    }

    /// Why an input whose outcome is unknown must not be sent again now.
    fn not_resendable(&self, sent: &Sent) -> Option<String> {
        if let Some(blocked) = &sent.blocked {
            return Some(blocked.clone());
        }
        if sent.epoch != self.binding_epoch {
            return Some(format!(
                "The terminal was rebound (binding epoch {} to {}) after this input was sent, so \
                 whether it arrived is unknown; it was not sent again",
                fmt_epoch(sent.epoch),
                fmt_epoch(self.binding_epoch)
            ));
        }
        if let Some(named) = &sent.claim.0
            && Some(named) != self.attachment.as_ref()
            && self.superseded.contains_key(named)
        {
            return Some(format!(
                "The host replaced the attachment name \"{named}\" this input was sent under, so \
                 a repeat would not be the same input; it was not sent again"
            ));
        }
        if matches!(self.connectivity, Connectivity::Lost { .. }) {
            return Some(format!(
                "{} Whether this input arrived is unknown; it was not sent again",
                self.connectivity.words()
            ));
        }
        None
    }

    fn remember(&mut self, input_id: &str, sent: Sent) {
        if !self.ledger.contains_key(input_id) {
            self.ledger_order.push_back(input_id.to_owned());
        }
        self.ledger.insert(input_id.to_owned(), sent);
        while self.ledger_order.len() > LEDGER_SIZE {
            if let Some(oldest) = self.ledger_order.pop_front() {
                self.ledger.remove(&oldest);
            }
        }
    }

    fn forget(&mut self, input_id: &str) {
        self.ledger.remove(input_id);
        self.ledger_order.retain(|id| id != input_id);
    }

    fn opened_payload(&self, fallback: (u16, u16)) -> TerminalOpened {
        TerminalOpened {
            session: self.terminal_id.clone().unwrap_or_default(),
            cols: self.cols.unwrap_or(fallback.0),
            rows: self.rows.unwrap_or(fallback.1),
            backend: self.backend,
            stream_epoch: self.stream_epoch.clone(),
            epoch: self.binding_epoch.unwrap_or(0),
            program: self.program.unwrap_or(0),
            origin: self.origin.clone(),
            process_owned_by: self.process_owned_by.clone(),
            attachment: self.attachment.clone(),
        }
    }
}

fn fmt_epoch(epoch: Option<u64>) -> String {
    epoch.map_or_else(|| "unknown".to_owned(), |e| e.to_string())
}

fn backend_word(backend: TerminalBackend) -> &'static str {
    match backend {
        TerminalBackend::Native => "native",
        TerminalBackend::Herdr => "herdr",
    }
}

/// Why a host answer is not from the backend that was asked for (`backendMismatch`).
fn backend_mismatch(wanted: TerminalBackend, reply: &Value) -> Option<String> {
    let wanted_word = backend_word(wanted);
    let owner = match wanted {
        TerminalBackend::Herdr => "herdr-core",
        TerminalBackend::Native => "host",
    };
    let told = [
        ("backend", reply.get("backend"), wanted_word),
        (
            "binding.backend",
            reply.get("binding").and_then(|b| b.get("backend")),
            wanted_word,
        ),
        ("process_owned_by", reply.get("process_owned_by"), owner),
    ];
    told.into_iter().find_map(|(name, value, expected)| {
        let value = value?;
        (value.as_str() != Some(expected))
            .then(|| format!("{name} is \"{}\", not \"{expected}\"", plain(value)))
    })
}

fn plain(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned)
}

/// Why an attach answer cannot be read as the host's JSON reply (`attachProblem`).
fn attach_problem(reply: &Value) -> Option<&'static str> {
    if !reply.is_object() {
        return Some("it is not a JSON object");
    }
    if reply.get("offset_start").and_then(Value::as_u64).is_none()
        || reply.get("offset_end").and_then(Value::as_u64).is_none()
    {
        return Some("it carries no byte offsets");
    }
    if let Some(data) = reply.get("data")
        && frame_bytes(data).is_none()
    {
        return Some("its data is not base64");
    }
    if let Some(epoch) = reply.get("epoch")
        && !epoch.is_null()
        && !epoch.is_u64()
    {
        return Some("its epoch is not a number");
    }
    None
}

/// The bytes of a frame the host sent as base64, or `None` when it is not base64.
fn frame_bytes(data: &Value) -> Option<Vec<u8>> {
    B64.decode(data.as_str()?).ok()
}

/// The program generation and origin a binding names (`programOf`).
fn program_of(binding: Option<&Value>) -> (Option<u64>, Option<String>) {
    match binding.and_then(|b| b.get("program")) {
        Some(Value::Number(n)) => (n.as_u64(), None),
        Some(raw @ Value::Object(_)) => (
            raw.get("generation").and_then(Value::as_u64),
            raw.get("origin").and_then(Value::as_str).map(str::to_owned),
        ),
        _ => (None, None),
    }
}

struct BindingCell {
    state: Mutex<Binding>,
    /// Inputs reach the host in the order they were typed: each waits for the last.
    input_turn: tokio::sync::Mutex<()>,
    /// One read of the byte log at a time.
    catch_turn: tokio::sync::Mutex<()>,
}

impl BindingCell {
    fn new(binding: Binding) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(binding),
            input_turn: tokio::sync::Mutex::new(()),
            catch_turn: tokio::sync::Mutex::new(()),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Binding> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// What a binding has to say to the model, before the adapter forwards it.
enum Event {
    Opened {
        origin: String,
        epoch: Option<u64>,
        program: Option<u64>,
    },
    Output {
        offset: u64,
        bytes: Vec<u8>,
        epoch: Option<u64>,
    },
    Reset {
        formatted: String,
        epoch: Option<u64>,
    },
    Resized {
        cols: u16,
        rows: u16,
    },
    Exited {
        reason: String,
        code: Option<i32>,
    },
    Lost,
    Connectivity(Connectivity),
}

// ---- the adapter --------------------------------------------------------------------------

type Sink = Arc<dyn Fn(Inbound) + Send + Sync>;

#[derive(Default)]
struct Shared {
    bindings: HashMap<String, Arc<BindingCell>>,
    openings: VecDeque<(EffectId, Answer<TerminalOpened>)>,
    launches: HashMap<String, String>,
    launch_order: VecDeque<String>,
    reported: HashSet<(String, Option<u64>, Option<u64>)>,
    sessions: std::collections::BTreeMap<String, TerminalSessionInfo>,
    adoption: Option<TerminalAdoption>,
    last_sessions: Option<String>,
    operations: Option<HashSet<String>>,
}

struct Inner {
    transport: Transport,
    runtime: tokio::runtime::Handle,
    sink: Sink,
    nonce: String,
    shared: Mutex<Shared>,
    disposed: AtomicBool,
    live: Mutex<Option<tokio::task::JoinHandle<()>>>,
    link_was_down: AtomicBool,
}

/// The native terminal owner for one workspace. Cheap to clone; every clone is the
/// same owner.
#[derive(Clone)]
pub struct EnvironmentTerminal {
    inner: Arc<Inner>,
}

impl EnvironmentTerminal {
    /// Open the workspace, read what the host offers, follow its live stream and
    /// publish the terminal list. Everything the owner has to say to the model goes to
    /// `sink` as an `Inbound` (a completion or a host message), from tokio's threads.
    /// `nonce` differs between app launches; it keeps request ids unique.
    pub fn start(
        endpoint: EnvironmentEndpoint,
        runtime: tokio::runtime::Handle,
        nonce: impl Into<String>,
        sink: impl Fn(Inbound) + Send + Sync + 'static,
    ) -> Self {
        let inner = Arc::new(Inner {
            transport: Transport::new(endpoint),
            runtime,
            sink: Arc::new(sink),
            nonce: nonce.into(),
            shared: Mutex::new(Shared::default()),
            disposed: AtomicBool::new(false),
            live: Mutex::new(None),
            link_was_down: AtomicBool::new(false),
        });
        let this = Self { inner };
        let starting = this.clone();
        this.inner
            .runtime
            .spawn(async move { starting.begin().await });
        this
    }

    /// Stop following the live stream and drop every binding. Programs keep running.
    pub fn shutdown(&self) {
        self.inner.disposed.store(true, Ordering::SeqCst);
        if let Some(task) = self.lock_live().take() {
            task.abort();
        }
    }

    /// Perform one effect the shared model emitted; its completion arrives through the
    /// sink. Effects of other owners are answered refused, never dropped.
    pub fn perform(&self, effect: Effect) {
        let this = self.clone();
        self.inner.runtime.spawn(async move {
            let (outcome, payload) = this.dispatch(&effect).await;
            let mut completion = Completion::new(effect.id, effect.resource.clone(), outcome);
            completion.revision = effect.revision.clone();
            completion.generation = effect.generation;
            completion.payload = payload;
            this.emit(Inbound::Completion(completion));
        });
    }

    fn lock_shared(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.inner
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock_live(&self) -> std::sync::MutexGuard<'_, Option<tokio::task::JoinHandle<()>>> {
        self.inner
            .live
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn emit(&self, message: Inbound) {
        if !self.inner.disposed.load(Ordering::SeqCst) {
            (self.inner.sink)(message);
        }
    }

    fn send(&self, message: HostMessage) {
        self.emit(Inbound::Host(message));
    }

    fn workspace(&self) -> &str {
        &self.inner.transport.endpoint.workspace
    }

    fn terminal_ref(&self, session: &str) -> ResourceRef {
        ResourceRef::Terminal {
            workspace: self.workspace().to_owned(),
            session: session.to_owned(),
        }
    }

    // -- startup and discovery --

    async fn begin(&self) {
        if self.inner.transport.endpoint.open_workspace
            && let Err(error) = self.inner.transport.open_workspace().await
        {
            tracing::warn!(status = ?error.status, "the environment workspace did not open: {}", error.message);
        }
        self.read_capabilities().await;
        let live = self.clone();
        let task = self
            .inner
            .runtime
            .spawn(async move { live.follow_live().await });
        *self.lock_live() = Some(task);
        self.refresh_list().await;
    }

    async fn read_capabilities(&self) {
        match self.inner.transport.capabilities().await {
            Ok(capabilities) => {
                let offered = capabilities
                    .get("operations")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter(|entry| {
                        entry.get("implemented").and_then(Value::as_bool) != Some(false)
                            && entry.get("granted").and_then(Value::as_bool) != Some(false)
                    })
                    .filter_map(|entry| entry.get("operation").and_then(Value::as_str))
                    .map(str::to_owned)
                    .collect();
                self.lock_shared().operations = Some(offered);
            }
            Err(error) => {
                tracing::warn!(status = ?error.status, "the environment capabilities were not read: {}", error.message);
            }
        }
    }

    /// Whether the host advertises an operation. Unknown (unread) is no.
    fn offers(&self, operation: &str) -> bool {
        self.lock_shared()
            .operations
            .as_ref()
            .is_some_and(|ops| ops.contains(operation))
    }

    fn profiles(&self) -> Vec<TerminalProfileInfo> {
        let native = self.offers("terminal.open");
        vec![
            TerminalProfileInfo {
                id: NATIVE_PROFILE.into(),
                label: "Shell".into(),
                backend: TerminalBackend::Native,
                argv: None,
                available: native,
                unavailable_reason: (!native)
                    .then(|| "The host does not offer terminal.open".to_owned()),
            },
            TerminalProfileInfo {
                id: HERDR_PROFILE.into(),
                label: "Herdr shell".into(),
                backend: TerminalBackend::Herdr,
                argv: None,
                available: false,
                unavailable_reason: Some(
                    "Platinum does not read the host's Herdr core identity yet, so it does not \
                     start Herdr terminals; existing Herdr sessions are listed and can be attached"
                        .to_owned(),
                ),
            },
        ]
    }

    fn publish_sessions(&self) {
        let message = {
            let shared = self.lock_shared();
            HostMessage::TerminalSessions {
                workspace: self.workspace().to_owned(),
                profiles: Vec::new(),
                sessions: shared.sessions.values().cloned().collect(),
                adoption: shared.adoption.clone(),
            }
        };
        let HostMessage::TerminalSessions {
            workspace,
            sessions,
            adoption,
            ..
        } = message
        else {
            unreachable!()
        };
        let message = HostMessage::TerminalSessions {
            workspace,
            profiles: self.profiles(),
            sessions,
            adoption,
        };
        let key = serde_json::to_string(&message).unwrap_or_default();
        {
            let mut shared = self.lock_shared();
            if shared.last_sessions.as_deref() == Some(key.as_str()) {
                return;
            }
            shared.last_sessions = Some(key);
        }
        self.send(message);
    }

    /// Read `terminal.list` into the session list (`absorb`), or publish what this
    /// client holds when the host does not list.
    async fn refresh_list(&self) {
        if !self.offers("terminal.list") {
            self.publish_sessions();
            return;
        }
        let key = self.request_id("list");
        match self
            .inner
            .transport
            .operation("terminal.list", json!({}), &key)
            .await
        {
            Ok(listed) => self.absorb(&listed),
            Err(error) => {
                tracing::warn!(status = ?error.status, "the terminal list could not be read: {}", error.message);
            }
        }
        self.publish_sessions();
    }

    fn absorb(&self, listed: &Value) {
        let adoption = listed
            .get("adoption")
            .and_then(|a| serde_json::from_value::<TerminalAdoption>(a.clone()).ok());
        let workspace = self.workspace().to_owned();
        let mut shared = self.lock_shared();
        if adoption.is_some() {
            shared.adoption.clone_from(&adoption);
        }
        let mut rows = HashSet::new();
        for row in listed
            .get("sessions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(session) = row.get("session").and_then(Value::as_str) else {
                continue;
            };
            rows.insert(session.to_owned());
            let backend = if row.get("backend").and_then(Value::as_str) == Some("herdr") {
                TerminalBackend::Herdr
            } else {
                TerminalBackend::Native
            };
            let lost = row.get("state").and_then(Value::as_str) == Some("lost");
            let word = |key: &str| row.get(key).and_then(Value::as_str).map(str::to_owned);
            let (program, _) = program_of(row.get("binding"));
            let held = shared.sessions.get(session).cloned();
            shared.sessions.insert(
                session.to_owned(),
                TerminalSessionInfo {
                    session: session.to_owned(),
                    profile: held.as_ref().map_or_else(
                        || profile_label(backend).to_owned(),
                        |held| held.profile.clone(),
                    ),
                    command: word("command"),
                    backend,
                    workspace: workspace.clone(),
                    host: Some(
                        row.get("binding")
                            .and_then(|b| b.get("backend"))
                            .and_then(Value::as_str)
                            .map_or("host", |b| if b == "herdr" { "herdr-core" } else { "host" })
                            .to_owned(),
                    ),
                    program: program.or_else(|| held.as_ref().and_then(|h| h.program)),
                    state: if lost {
                        TerminalSessionState::Lost
                    } else {
                        TerminalSessionState::Running
                    },
                    reason: lost.then(|| word("reason")).flatten(),
                    next_step: lost.then(|| word("next_step")).flatten(),
                    modes: row
                        .get("modes")
                        .and_then(|m| serde_json::from_value(m.clone()).ok()),
                    program_report: Default::default(),
                    name: word("name"),
                    cwd: word("cwd"),
                    admitted: true,
                    agent_input: word("agent_input").filter(|c| c != "none"),
                },
            );
        }
        let settled = matches!(shared.adoption, Some(TerminalAdoption::Settled));
        if settled {
            let held: HashSet<String> = shared.bindings.keys().cloned().collect();
            shared
                .sessions
                .retain(|id, _| rows.contains(id) || held.contains(id));
        }
    }

    /// Reads one binding into the session list (`track`).
    fn track(&self, cell: &BindingCell, publish: bool) {
        let (session, row) = {
            let state = cell.lock();
            let Some(session) = state.terminal_id.clone() else {
                return;
            };
            (
                session,
                (
                    state.backend,
                    state.profile.clone(),
                    state.process_owned_by.clone(),
                    state.program,
                    state.phase,
                    state.connectivity.clone(),
                ),
            )
        };
        let (backend, profile, owner, program, phase, connectivity) = row;
        {
            let mut shared = self.lock_shared();
            let known = shared.sessions.get(&session).cloned();
            let lost = matches!(connectivity, Connectivity::Lost { .. });
            let (reason, next_step) = match (&connectivity, phase) {
                (Connectivity::Lost { reason, next_step }, p) if p != Phase::Exited => {
                    (reason.clone(), next_step.clone())
                }
                _ => (None, None),
            };
            shared.sessions.insert(
                session.clone(),
                TerminalSessionInfo {
                    session,
                    profile: known
                        .as_ref()
                        .map(|k| k.profile.clone())
                        .or(profile)
                        .unwrap_or_else(|| profile_label(backend).to_owned()),
                    command: known.as_ref().and_then(|k| k.command.clone()),
                    backend,
                    workspace: self.workspace().to_owned(),
                    host: owner,
                    program,
                    state: if phase == Phase::Exited {
                        TerminalSessionState::Exited
                    } else if phase == Phase::Lost || lost {
                        TerminalSessionState::Lost
                    } else {
                        TerminalSessionState::Running
                    },
                    reason,
                    next_step,
                    modes: known.as_ref().and_then(|k| k.modes),
                    program_report: Default::default(),
                    name: known.as_ref().and_then(|k| k.name.clone()),
                    cwd: known.as_ref().and_then(|k| k.cwd.clone()),
                    admitted: true,
                    agent_input: known.as_ref().and_then(|k| k.agent_input.clone()),
                },
            );
        }
        if publish {
            self.publish_sessions();
        }
    }

    fn request_id(&self, what: &str) -> String {
        format!(
            "platinum-{}-{what}-{}",
            self.inner.nonce,
            uuid::Uuid::new_v4()
        )
    }

    // -- effects --

    async fn dispatch(&self, effect: &Effect) -> (Outcome, Option<CompletionPayload>) {
        let request_id = format!("platinum-{}-effect-{}", self.inner.nonce, effect.id.0);
        match &effect.body {
            EffectBody::TerminalOpen(open) => {
                let answer = self.open_terminal(effect, open, &request_id).await;
                {
                    let mut shared = self.lock_shared();
                    shared.openings.push_back((effect.id, answer.clone()));
                    while shared.openings.len() > OPENINGS_KEPT {
                        shared.openings.pop_front();
                    }
                }
                let outcome = answer.outcome();
                match answer {
                    Answer::Accepted(opened) => {
                        (outcome, Some(CompletionPayload::Terminal(opened)))
                    }
                    _ => (outcome, None),
                }
            }
            EffectBody::TerminalAbandonOpen(abandon) => {
                (self.abandon_open(abandon.open).await.outcome(), None)
            }
            EffectBody::TerminalAdmit(admit) => (self.admit(&admit.session).await.outcome(), None),
            EffectBody::TerminalAttach(_)
            | EffectBody::TerminalInput(_)
            | EffectBody::TerminalInputBytes(_)
            | EffectBody::TerminalAgentInput(_)
            | EffectBody::TerminalAgentControl(_)
            | EffectBody::TerminalResize(_)
            | EffectBody::TerminalDetach(_)
            | EffectBody::TerminalEnd => self.terminal_operation(effect, &request_id).await,
            _ => (
                Outcome::Refused {
                    code: "missing_capability".into(),
                    reason: "Platinum's shared terminal performs terminal effects only".into(),
                },
                None,
            ),
        }
    }

    async fn open_terminal(
        &self,
        effect: &Effect,
        open: &TerminalOpen,
        request_id: &str,
    ) -> Answer<TerminalOpened> {
        let backend = open.backend;
        let profile = open
            .name
            .clone()
            .unwrap_or_else(|| backend_word(backend).to_owned());
        let cell = BindingCell::new(Binding::new(backend, Some(profile)));
        cell.lock().phase = Phase::Opening;
        if backend == TerminalBackend::Herdr {
            // A Herdr terminal is started only on a host that reports the core this
            // client is pinned to; this client reads no core identity, so nothing is
            // sent and no native shell stands in for it.
            cell.lock().phase = Phase::Idle;
            return Answer::refused(
                "terminal_protocol_unsupported",
                "Platinum does not verify the host's Herdr core, so it does not start Herdr \
                 terminals; nothing was sent",
            );
        }
        let operation_id = open
            .operation
            .clone()
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| request_id.to_owned());
        if operation_id.len() > 256 {
            cell.lock().phase = Phase::Idle;
            return Answer::refused(
                "terminal_argument_refused",
                "The launch id must be nonempty and at most 256 bytes; nothing was sent",
            );
        }
        let mut body = json!({"cols": open.cols, "rows": open.rows});
        if let Some(name) = &open.name {
            body["name"] = json!(name);
        }
        body["operation_id"] = json!(operation_id);
        let fingerprint = body.to_string();
        {
            let mut shared = self.lock_shared();
            match shared.launches.get(&operation_id) {
                Some(earlier) if *earlier != fingerprint => {
                    cell.lock().phase = Phase::Idle;
                    return Answer::refused(
                        "idempotency_key_reused",
                        format!(
                            "The launch id \"{operation_id}\" was already used for a different \
                             launch; nothing was sent and the original is unchanged"
                        ),
                    );
                }
                Some(_) => {}
                None => {
                    shared
                        .launches
                        .insert(operation_id.clone(), fingerprint.clone());
                    shared.launch_order.push_back(operation_id.clone());
                    while shared.launch_order.len() > LEDGER_SIZE {
                        if let Some(oldest) = shared.launch_order.pop_front() {
                            shared.launches.remove(&oldest);
                        }
                    }
                }
            }
        }
        let reply = match self
            .inner
            .transport
            .operation("terminal.open", body, &operation_id)
            .await
        {
            Ok(reply) => reply,
            Err(error) => {
                cell.lock().phase = Phase::Idle;
                return classify(&error);
            }
        };
        if let Some(mismatch) = backend_mismatch(backend, &reply) {
            cell.lock().phase = Phase::Idle;
            return Answer::refused(
                "terminal_reply_mismatch",
                format!(
                    "A {} terminal was asked for and the host answered as another backend \
                     ({mismatch}); terminal \"{}\" is not attached and nothing is sent to it",
                    backend_word(backend),
                    plain(reply.get("session").unwrap_or(&Value::Null)),
                ),
            );
        }
        let Some(session) = reply
            .get("session")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            cell.lock().phase = Phase::Idle;
            return Answer::Failed("The host's open answer names no session".into());
        };
        let (program, _) = program_of(reply.get("binding"));
        {
            let mut state = cell.lock();
            state.terminal_id = Some(session.clone());
            state.cols = reply
                .get("cols")
                .and_then(Value::as_u64)
                .and_then(|c| u16::try_from(c).ok())
                .or(Some(open.cols));
            state.rows = reply
                .get("rows")
                .and_then(Value::as_u64)
                .and_then(|r| u16::try_from(r).ok())
                .or(Some(open.rows));
            state.binding_epoch = reply
                .get("binding")
                .and_then(|b| b.get("epoch"))
                .and_then(Value::as_u64);
            state.program = program;
            state.origin = Some("launched".into());
            state.process_owned_by = reply
                .get("process_owned_by")
                .and_then(Value::as_str)
                .map(str::to_owned);
            state.connectivity = Connectivity::Running;
            state.offset = 0;
            if let Some(attachment) = &open.attachment {
                state.attachment = Some(attachment.clone());
            }
        }
        // The opener's own `opened` is answered by its completion, not a host message.
        let answer = self.catch_up(&cell, Some(0)).await;
        if self.inner.disposed.load(Ordering::SeqCst) {
            return Answer::Failed("the terminal owner was shut down".into());
        }
        match answer {
            Answer::Accepted(()) => {
                self.lock_shared().bindings.insert(session, cell.clone());
                self.track(&cell, true);
                let state = cell.lock();
                let payload = state.opened_payload((open.cols, open.rows));
                drop(state);
                self.mark_reported(&payload);
                Answer::Accepted(payload)
            }
            failure => failure.cast(),
        }
        .inspect(|_| {
            if let Actor::Agent { run_id } = &effect.actor {
                tracing::info!(run = %run_id, "an agent run started a terminal");
            }
        })
    }

    fn mark_reported(&self, payload: &TerminalOpened) {
        self.lock_shared().reported.insert((
            payload.session.clone(),
            Some(payload.epoch),
            Some(payload.program),
        ));
    }

    async fn abandon_open(&self, open: EffectId) -> Answer<()> {
        let answer = {
            let mut shared = self.lock_shared();
            let at = shared.openings.iter().position(|(id, _)| *id == open);
            at.and_then(|at| shared.openings.remove(at)).map(|(_, a)| a)
        };
        let Some(answer) = answer else {
            return Answer::refused(
                "unknown_open",
                format!("No terminal open {} was made by this workbench", open.0),
            );
        };
        let session = match answer {
            Answer::Uncertain(reason) => {
                return Answer::Uncertain(format!(
                    "The open's outcome is unknown, so a program it started has no id here to \
                     end: {reason}"
                ));
            }
            Answer::Accepted(opened) => opened.session,
            _ => return Answer::Accepted(()),
        };
        let Some(cell) = self.lock_shared().bindings.get(&session).cloned() else {
            return Answer::Accepted(());
        };
        let done = self.kill(&cell).await;
        if matches!(done, Answer::Accepted(_)) {
            self.lock_shared().bindings.remove(&session);
            cell.lock().phase = Phase::Detached;
        }
        match done {
            Answer::Accepted(_) => Answer::Accepted(()),
            failure => failure.cast(),
        }
    }

    async fn admit(&self, session: &str) -> Answer<()> {
        if !self.offers("terminal.admit") {
            return Answer::refused(
                "missing_capability",
                "The host does not offer terminal admission",
            );
        }
        let key = self.request_id("admit");
        if let Err(error) = self
            .inner
            .transport
            .operation("terminal.admit", json!({"session": session}), &key)
            .await
        {
            return Answer::Uncertain(error.message);
        }
        self.refresh_list().await;
        Answer::Accepted(())
    }

    fn no_terminal(resource: &ResourceRef) -> (Outcome, Option<CompletionPayload>) {
        let outcome = match resource {
            ResourceRef::Terminal { session, .. } => Outcome::Refused {
                code: "terminal_session_not_found".into(),
                reason: format!("This workbench holds no binding for terminal {session}"),
            },
            _ => Outcome::Refused {
                code: "wrong_resource".into(),
                reason: "A terminal effect needs a terminal resource".into(),
            },
        };
        (outcome, None)
    }

    async fn terminal_operation(
        &self,
        effect: &Effect,
        request_id: &str,
    ) -> (Outcome, Option<CompletionPayload>) {
        let ResourceRef::Terminal { session, .. } = &effect.resource else {
            return Self::no_terminal(&effect.resource);
        };
        if let EffectBody::TerminalAttach(attach) = &effect.body {
            let known = self.lock_shared().bindings.get(session).cloned();
            let cell = known
                .clone()
                .unwrap_or_else(|| BindingCell::new(Binding::new(TerminalBackend::Native, None)));
            {
                let mut state = cell.lock();
                state.superseded.clear();
                state.terminal_id = Some(session.clone());
                state.offset = attach.from_offset;
                state.phase = Phase::Opening;
                state.connectivity = Connectivity::Running;
                state.attachment = Some(attach.attachment.clone());
                // What the host lists decides the backend of a terminal this client did
                // not open.
                if known.is_none()
                    && let Some(row) = self.lock_shared().sessions.get(session)
                {
                    state.backend = row.backend;
                    state.profile = Some(row.profile.clone());
                }
            }
            let done = self.catch_up(&cell, Some(attach.from_offset)).await;
            if matches!(done, Answer::Accepted(())) && !self.inner.disposed.load(Ordering::SeqCst) {
                self.lock_shared()
                    .bindings
                    .insert(session.clone(), cell.clone());
                self.track(&cell, true);
            }
            let outcome = done.outcome();
            return match done {
                Answer::Accepted(()) => {
                    let payload = {
                        let state = cell.lock();
                        state.opened_payload((state.cols.unwrap_or(0), state.rows.unwrap_or(0)))
                    };
                    self.mark_reported(&payload);
                    (outcome, Some(CompletionPayload::Terminal(payload)))
                }
                _ => (outcome, None),
            };
        }
        let Some(cell) = self.lock_shared().bindings.get(session).cloned() else {
            return Self::no_terminal(&effect.resource);
        };
        match &effect.body {
            EffectBody::TerminalAgentControl(control) => {
                if !self.offers("terminal.control") {
                    return (
                        Answer::<()>::refused(
                            "terminal_control_unavailable",
                            "The host does not offer agent input claims.",
                        )
                        .outcome(),
                        None,
                    );
                }
                let hand_back = matches!(control.action, TerminalControlAction::HandBack);
                let agent = matches!(effect.actor, Actor::Agent { .. });
                if hand_back == agent {
                    return (
                        Answer::<()>::refused(
                            "terminal_control_actor",
                            "This action requires a different caller.",
                        )
                        .outcome(),
                        None,
                    );
                }
                let mut body = json!({
                    "action": match &control.action {
                        TerminalControlAction::Claim => "claim",
                        TerminalControlAction::Release { .. } => "release",
                        TerminalControlAction::HandBack => "hand_back",
                    },
                    "session": session,
                    "epoch": control.epoch,
                });
                if let Actor::Agent { run_id } = &effect.actor {
                    body["run_id"] = json!(run_id);
                }
                if let TerminalControlAction::Release { control_id } = &control.action {
                    body["control_id"] = json!(control_id);
                }
                match self
                    .inner
                    .transport
                    .operation("terminal.control", body, request_id)
                    .await
                {
                    Ok(value) => {
                        let control_id = value
                            .get("control_id")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        match (&control.action, control_id) {
                            (TerminalControlAction::Claim, None) => (
                                Outcome::Uncertain {
                                    reason: "The host did not return an input claim.".into(),
                                },
                                None,
                            ),
                            (_, Some(control_id)) => (
                                Outcome::Accepted,
                                Some(CompletionPayload::TerminalAgentGrant(TerminalAgentGrant {
                                    control_id,
                                })),
                            ),
                            (_, None) => (Outcome::Accepted, None),
                        }
                    }
                    Err(error) => (Self::failure_of(&error), None),
                }
            }
            EffectBody::TerminalAgentInput(input) => {
                let Actor::Agent { run_id } = &effect.actor else {
                    return (
                        Answer::<()>::refused(
                            "terminal_control_unavailable",
                            "Agent input needs a host-issued claim.",
                        )
                        .outcome(),
                        None,
                    );
                };
                if !self.offers("terminal.control") {
                    return (
                        Answer::<()>::refused(
                            "terminal_control_unavailable",
                            "Agent input needs a host-issued claim.",
                        )
                        .outcome(),
                        None,
                    );
                }
                let body = json!({
                    "kind": "agent",
                    "session": session,
                    "epoch": input.epoch,
                    "bytes": input.bytes,
                    "run_id": run_id,
                    "input_id": input.input_id,
                    "control_id": input.control_id,
                });
                match self
                    .inner
                    .transport
                    .operation("terminal.input", body, &input.input_id)
                    .await
                {
                    Ok(value) if value.get("accepted").and_then(Value::as_bool) != Some(true) => (
                        Answer::<()>::refused(
                            "terminal_input_discarded",
                            "The terminal owner discarded the input.",
                        )
                        .outcome(),
                        None,
                    ),
                    Ok(_) => (Outcome::Accepted, None),
                    Err(error) => (Self::failure_of(&error), None),
                }
            }
            EffectBody::TerminalInput(input) => {
                if !effect.actor.is_human() {
                    return (
                        Answer::<()>::refused(
                            "terminal_control_required",
                            "Agent input needs a host-issued claim.",
                        )
                        .outcome(),
                        None,
                    );
                }
                let body = InputBody::Text(input.bytes.clone());
                (
                    self.input(
                        &cell,
                        body,
                        input.kind,
                        &input.input_id,
                        &input.claim,
                        session,
                    )
                    .await
                    .outcome(),
                    None,
                )
            }
            EffectBody::TerminalInputBytes(input) => {
                if !effect.actor.is_human() {
                    return (
                        Answer::<()>::refused(
                            "terminal_control_required",
                            "Agent input needs a host-issued claim.",
                        )
                        .outcome(),
                        None,
                    );
                }
                let body = InputBody::Bytes(input.data.clone());
                (
                    self.input(
                        &cell,
                        body,
                        input.kind,
                        &input.input_id,
                        &input.claim,
                        session,
                    )
                    .await
                    .outcome(),
                    None,
                )
            }
            EffectBody::TerminalResize(resize) => (
                self.resize(&cell, resize.cols, resize.rows, &resize.claim)
                    .await
                    .outcome(),
                None,
            ),
            EffectBody::TerminalDetach(_) => {
                let done = self.detach(&cell).await;
                if matches!(done, Answer::Accepted(())) {
                    self.lock_shared().bindings.remove(session);
                }
                (done.outcome(), None)
            }
            EffectBody::TerminalEnd => (self.kill(&cell).await.outcome(), None),
            _ => Self::no_terminal(&effect.resource),
        }
    }

    fn failure_of(error: &HostError) -> Outcome {
        classify::<()>(error).outcome()
    }

    // -- one binding's operations (`session.ts`) --

    /// Run a host call for the bound terminal and file its error as an answer; a
    /// session the host no longer has is lost.
    async fn write(
        &self,
        cell: &Arc<BindingCell>,
        operation: &str,
        body: impl FnOnce(&str) -> Value,
        key: &str,
    ) -> Answer<Value> {
        let Some(id) = cell.lock().terminal_id.clone() else {
            return Answer::Failed("no terminal is bound".into());
        };
        match self
            .inner
            .transport
            .operation(operation, body(&id), key)
            .await
        {
            Ok(value) => Answer::Accepted(value),
            Err(error) => {
                let failure = classify(&error);
                if let Answer::Refused { code, .. } = &failure
                    && code == "terminal_session_not_found"
                {
                    self.lose(cell, "session_gone");
                }
                failure
            }
        }
    }

    async fn input(
        &self,
        cell: &Arc<BindingCell>,
        body: InputBody,
        kind: InputKind,
        input_id: &str,
        claim: &TerminalClaim,
        target: &str,
    ) -> Answer<()> {
        if let Some(moved) = self.moved(cell, target) {
            return moved;
        }
        let fingerprint =
            serde_json::to_string(&(input_kind_word(kind), body.fingerprint())).unwrap_or_default();
        let supplied = Some((claim.attachment.clone(), claim.epoch));
        let sent = {
            let state = cell.lock();
            match state.ledger.get(input_id) {
                Some(known) => {
                    if known.fingerprint != fingerprint || supplied != known.supplied_claim {
                        return Answer::refused(
                            "idempotency_key_reused",
                            format!(
                                "The input id \"{input_id}\" was already used for different \
                                 input; nothing was sent and the original is unchanged"
                            ),
                        );
                    }
                    if !known.uncertain {
                        return Answer::Uncertain(
                            "the input was already answered; not resent".into(),
                        );
                    }
                    if let Some(stale) = state.not_resendable(known) {
                        return Answer::Uncertain(stale);
                    }
                    known.clone()
                }
                None => {
                    if let Some(unfit) = state.unfit() {
                        return unfit;
                    }
                    let (operation, wire) = match &body {
                        InputBody::Text(text) => ("terminal.input", json!({"bytes": text})),
                        InputBody::Bytes(data) => {
                            if self.offers("terminal.input.bytes") {
                                ("terminal.input.bytes", json!({"bytes_base64": data}))
                            } else {
                                match B64
                                    .decode(data)
                                    .ok()
                                    .and_then(|bytes| String::from_utf8(bytes).ok())
                                {
                                    Some(text) => ("terminal.input", json!({"bytes": text})),
                                    None => {
                                        return Answer::refused(
                                            "missing_capability",
                                            "the host does not advertise terminal.input.bytes, \
                                             so it cannot take bytes that are not UTF-8 text",
                                        );
                                    }
                                }
                            }
                        }
                    };
                    let claim = match state.claim(Some(claim)) {
                        Ok(claim) => claim,
                        Err(refused) => return refused,
                    };
                    Sent {
                        body: wire,
                        operation,
                        kind,
                        claim,
                        uncertain: false,
                        epoch: state.binding_epoch,
                        blocked: None,
                        fingerprint,
                        supplied_claim: supplied,
                        target: Some(target.to_owned()),
                    }
                }
            }
        };
        self.send_input(cell, input_id, sent).await
    }

    fn moved<T>(&self, cell: &BindingCell, target: &str) -> Option<Answer<T>> {
        let state = cell.lock();
        if state.terminal_id.as_deref() == Some(target) {
            return None;
        }
        Some(Answer::refused(
            "terminal_target_changed",
            format!(
                "The input was meant for terminal \"{target}\", but {} is bound now; nothing was \
                 sent",
                state.terminal_id.as_deref().map_or_else(
                    || "no terminal".to_owned(),
                    |id| format!("terminal \"{id}\"")
                )
            ),
        ))
    }

    async fn send_input(
        &self,
        cell: &Arc<BindingCell>,
        input_id: &str,
        mut sent: Sent,
    ) -> Answer<()> {
        sent.uncertain = true;
        cell.lock().remember(input_id, sent.clone());
        let turn = cell.input_turn.lock().await;
        // Its turn has come: the destination is checked again after any wait.
        if let Some(target) = &sent.target
            && let Some(moved) = self.moved::<()>(cell, target)
        {
            cell.lock().forget(input_id);
            return moved;
        }
        let mut body = sent.body.clone();
        body["input_id"] = json!(input_id);
        body["kind"] = json!(input_kind_word(sent.kind));
        if let Some(attachment) = &sent.claim.0 {
            body["attachment"] = json!(attachment);
        }
        if let Some(epoch) = sent.claim.1 {
            body["epoch"] = json!(epoch);
        }
        let result = self
            .write(
                cell,
                sent.operation,
                |id| {
                    body["session"] = json!(id);
                    body
                },
                input_id,
            )
            .await;
        drop(turn);
        let mut state = cell.lock();
        let entry = state.ledger.get_mut(input_id);
        match result {
            Answer::Accepted(reply) => {
                let host_uncertain = reply.get("uncertain").and_then(Value::as_bool) == Some(true)
                    || reply.get("code").and_then(Value::as_str)
                        == Some("terminal_input_uncertain");
                if let Some(entry) = entry {
                    entry.body = json!({"bytes": ""});
                    if host_uncertain {
                        let blocked = "The host cannot say whether these keystrokes reached the \
                                       program (terminal_input_uncertain). They were not sent \
                                       again; look at the screen and type them again only if \
                                       they are missing"
                            .to_owned();
                        entry.blocked = Some(blocked.clone());
                        return Answer::Uncertain(blocked);
                    }
                    entry.uncertain = false;
                }
                Answer::Accepted(())
            }
            Answer::Uncertain(reason) => Answer::Uncertain(reason),
            failure => {
                if let Some(entry) = entry {
                    entry.uncertain = false;
                    entry.body = json!({"bytes": ""});
                }
                failure.cast()
            }
        }
    }

    async fn resize(
        &self,
        cell: &Arc<BindingCell>,
        cols: u16,
        rows: u16,
        claim: &TerminalClaim,
    ) -> Answer<()> {
        let (attachment, epoch) = {
            let state = cell.lock();
            if let Some(unfit) = state.unfit() {
                return unfit;
            }
            match state.claim(Some(claim)) {
                Ok(claim) => claim,
                Err(refused) => return refused,
            }
        };
        let key = self.request_id("resize");
        let done = self
            .write(
                cell,
                "terminal.resize",
                |id| {
                    let mut body = json!({"session": id, "cols": cols, "rows": rows});
                    if let Some(attachment) = attachment {
                        body["attachment"] = json!(attachment);
                    }
                    if let Some(epoch) = epoch {
                        body["epoch"] = json!(epoch);
                    }
                    body
                },
                &key,
            )
            .await;
        match done {
            Answer::Accepted(_) => {
                let mut state = cell.lock();
                state.cols = Some(cols);
                state.rows = Some(rows);
                Answer::Accepted(())
            }
            failure => failure.cast(),
        }
    }

    /// Close this view. The program keeps running for its other attachments.
    async fn detach(&self, cell: &Arc<BindingCell>) -> Answer<()> {
        let attachment = {
            let mut state = cell.lock();
            let attachment = state.attachment.clone();
            if matches!(state.phase, Phase::Attached | Phase::Opening) {
                state.phase = Phase::Detached;
            }
            attachment
        };
        let key = self.request_id("close");
        match self
            .write(
                cell,
                "terminal.close",
                |id| {
                    let mut body = json!({"session": id});
                    if let Some(attachment) = attachment {
                        body["attachment"] = json!(attachment);
                    }
                    body
                },
                &key,
            )
            .await
        {
            Answer::Accepted(_) => Answer::Accepted(()),
            failure => failure.cast(),
        }
    }

    /// End the program. Refused unless the host advertises `terminal.kill`.
    async fn kill(&self, cell: &Arc<BindingCell>) -> Answer<(bool, bool)> {
        if cell.lock().terminal_id.is_none() {
            return Answer::Failed("no terminal is bound".into());
        }
        if !self.offers("terminal.kill") {
            return Answer::refused(
                "kill_unavailable",
                "the host does not advertise terminal.kill",
            );
        }
        let key = self.request_id("kill");
        match self
            .write(cell, "terminal.kill", |id| json!({"session": id}), &key)
            .await
        {
            Answer::Accepted(reply) => Answer::Accepted((
                reply.get("process_killed").and_then(Value::as_bool) != Some(false),
                reply.get("session_live").and_then(Value::as_bool) == Some(true),
            )),
            failure => failure.cast(),
        }
    }

    fn lose(&self, cell: &Arc<BindingCell>, _cause: &str) {
        {
            let mut state = cell.lock();
            if state.phase == Phase::Lost {
                return;
            }
            state.phase = Phase::Lost;
            state.attachment = None;
        }
        self.forward(cell, Event::Lost);
    }

    fn connect(&self, cell: &Arc<BindingCell>, next: Connectivity) {
        {
            let mut state = cell.lock();
            if state.connectivity == next {
                return;
            }
            state.connectivity = next.clone();
            if state.terminal_id.is_none() {
                return;
            }
        }
        self.forward(cell, Event::Connectivity(next));
    }

    /// Read what this binding has not applied, from `from` or its own offset.
    async fn catch_up(&self, cell: &Arc<BindingCell>, from: Option<u64>) -> Answer<()> {
        let _turn = cell.catch_turn.lock().await;
        let (id, requested_epoch, attachment, start, wanted) = {
            let state = cell.lock();
            let Some(id) = state.terminal_id.clone() else {
                return Answer::Failed("no terminal is bound".into());
            };
            (
                id,
                state.binding_epoch,
                state.attachment.clone(),
                from.unwrap_or(state.offset),
                state.backend,
            )
        };
        let mut body = json!({"session": id, "from_offset": start});
        if let Some(attachment) = attachment {
            body["attachment"] = json!(attachment);
        }
        let key = self.request_id("attach");
        let reply = match self
            .inner
            .transport
            .operation("terminal.attach", body, &key)
            .await
        {
            Ok(reply) => reply,
            Err(error) => {
                let failure = classify::<()>(&error);
                return match failure {
                    Answer::Refused { ref code, .. } if code == "terminal_session_not_found" => {
                        self.lose(cell, "session_gone");
                        failure
                    }
                    // A read changes nothing on the host.
                    Answer::Uncertain(reason) => Answer::Failed(reason),
                    other => other,
                };
            }
        };
        if let Some(problem) = attach_problem(&reply)
            .map(str::to_owned)
            .or_else(|| backend_mismatch(wanted, &reply))
        {
            return Answer::refused(
                "terminal_reply_mismatch",
                format!("The host's attach reply was not read ({problem}); none of it was applied"),
            );
        }
        let reply_epoch = reply.get("epoch").and_then(Value::as_u64).or_else(|| {
            reply
                .get("binding")
                .and_then(|b| b.get("epoch"))
                .and_then(Value::as_u64)
        });
        let stale = {
            let state = cell.lock();
            state.terminal_id.as_deref() != Some(id.as_str())
                || matches!((requested_epoch, reply_epoch), (Some(r), Some(e)) if e < r)
                || matches!((state.binding_epoch, reply_epoch), (Some(b), Some(e)) if e < b)
        };
        if stale {
            return Answer::refused("terminal_control_refused", "stale_epoch");
        }
        self.apply(cell, &reply);
        let connectivity = cell.lock().connectivity.clone();
        if matches!(connectivity, Connectivity::Lost { .. }) {
            return Answer::refused("terminal_core_lost", connectivity.words());
        }
        Answer::Accepted(())
    }

    /// Fold an attach reply in (`apply`).
    fn apply(&self, cell: &Arc<BindingCell>, reply: &Value) {
        self.connect(
            cell,
            read_connectivity(reply).unwrap_or(Connectivity::Running),
        );
        let epoch = reply.get("epoch").and_then(Value::as_u64).or_else(|| {
            reply
                .get("binding")
                .and_then(|b| b.get("epoch"))
                .and_then(Value::as_u64)
        });
        let event = {
            let mut state = cell.lock();
            let rebound = matches!((epoch, state.binding_epoch), (Some(e), Some(b)) if e != b);
            let before = state.attachment.clone();
            let named = reply
                .get("control")
                .and_then(|c| c.get("attachment"))
                .or_else(|| reply.get("attachment"))
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| before.clone());
            state.attachment.clone_from(&named);
            if let (Some(before), Some(named)) = (&before, &named)
                && before != named
            {
                let replaced_in = if rebound {
                    state.binding_epoch
                } else {
                    state.binding_epoch.or(epoch)
                };
                state.superseded.insert(before.clone(), replaced_in);
                state.superseded.remove(named);
            }
            let (program, origin) = program_of(reply.get("binding"));
            if program.is_some() {
                state.program = program;
            }
            if origin.is_some() {
                state.origin = origin;
            }
            if state.phase == Phase::Opening {
                state.phase = Phase::Attached;
            }
            let truncated = reply.get("truncated").and_then(Value::as_bool) == Some(true);
            let offset_end = reply.get("offset_end").and_then(Value::as_u64).unwrap_or(0);
            if rebound || truncated {
                state.binding_epoch = epoch.or(state.binding_epoch);
                state.offset = offset_end;
                Some(Event::Reset {
                    formatted: reply
                        .get("formatted")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    epoch: state.binding_epoch,
                })
            } else {
                if state.binding_epoch.is_none() {
                    state.binding_epoch = epoch;
                }
                None
            }
        };
        match event {
            Some(reset) => self.forward(cell, reset),
            None => {
                let start = reply
                    .get("offset_start")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let bytes = reply.get("data").and_then(frame_bytes).unwrap_or_default();
                let epoch = cell.lock().binding_epoch;
                self.output(cell, start, &bytes, epoch);
            }
        }
    }

    /// Bytes in order, each once: drop what is already applied, catch up on a gap.
    fn output(&self, cell: &Arc<BindingCell>, offset: u64, bytes: &[u8], epoch: Option<u64>) {
        let end = offset + bytes.len() as u64;
        let fresh = {
            let mut state = cell.lock();
            if end <= state.offset {
                return;
            }
            if offset > state.offset {
                None
            } else {
                let skip = usize::try_from(state.offset - offset).unwrap_or(bytes.len());
                state.offset = end;
                Some(bytes[skip..].to_vec())
            }
        };
        match fresh {
            None => self.spawn_catch_up(cell, None),
            Some(fresh) => {
                let offset = end - fresh.len() as u64;
                self.forward(
                    cell,
                    Event::Output {
                        offset,
                        bytes: fresh,
                        epoch,
                    },
                );
            }
        }
    }

    fn spawn_catch_up(&self, cell: &Arc<BindingCell>, from: Option<u64>) {
        let this = self.clone();
        let cell = cell.clone();
        self.inner.runtime.spawn(async move {
            let _ = this.catch_up(&cell, from).await;
        });
    }

    /// A binding's events as host messages (`follow`/`forward`), then its list row.
    fn forward(&self, cell: &Arc<BindingCell>, event: Event) {
        let (session, epoch, backend, cols, rows, offset) = {
            let state = cell.lock();
            let Some(session) = state.terminal_id.clone() else {
                return;
            };
            (
                session,
                state.binding_epoch.unwrap_or(0),
                state.backend,
                state.cols.unwrap_or(0),
                state.rows.unwrap_or(0),
                state.offset,
            )
        };
        let resource = self.terminal_ref(&session);
        let message = match event {
            Event::Opened {
                origin,
                epoch: event_epoch,
                program,
            } => {
                if origin == "launched" {
                    None
                } else {
                    let fresh = self
                        .lock_shared()
                        .reported
                        .insert((session, event_epoch, program));
                    fresh.then(|| HostMessage::TerminalOpened {
                        resource,
                        epoch: event_epoch.unwrap_or(epoch),
                        program: program.unwrap_or(0),
                        backend,
                        origin,
                        cols,
                        rows,
                    })
                }
            }
            Event::Output {
                offset,
                bytes,
                epoch: event_epoch,
            } => Some(HostMessage::TerminalOutput {
                resource,
                epoch: event_epoch.unwrap_or(epoch),
                offset,
                data: B64.encode(bytes),
            }),
            Event::Reset {
                formatted,
                epoch: event_epoch,
            } => Some(HostMessage::TerminalReset {
                resource,
                epoch: event_epoch.unwrap_or(epoch),
                offset,
                data: B64.encode(formatted.as_bytes()),
            }),
            Event::Exited { reason, code } => Some(HostMessage::TerminalExited {
                resource,
                epoch,
                exit_code: code,
                reason,
            }),
            Event::Lost => Some(HostMessage::TerminalExited {
                resource,
                epoch,
                exit_code: None,
                reason: "lost".into(),
            }),
            Event::Connectivity(next) => Some(match next {
                Connectivity::Running => HostMessage::TerminalConnectivity {
                    resource,
                    epoch,
                    state: ConnectivityState::Running,
                    reason: None,
                    next_step: None,
                },
                Connectivity::Lost { reason, next_step } => HostMessage::TerminalConnectivity {
                    resource,
                    epoch,
                    state: ConnectivityState::Lost,
                    reason,
                    next_step,
                },
            }),
            Event::Resized { cols, rows } => Some(HostMessage::TerminalResized {
                resource,
                epoch: cell.lock().binding_epoch,
                cols,
                rows,
            }),
        };
        if let Some(message) = message {
            self.send(message);
        }
        self.track(cell, true);
    }

    // -- the live stream --

    async fn follow_live(&self) {
        let mut cursor: Option<String> = None;
        let mut stream_epoch: Option<String> = None;
        let mut backoff = Duration::from_millis(250);
        while !self.inner.disposed.load(Ordering::SeqCst) {
            let url = format!("{}/live", self.inner.transport.endpoint.workspace_url());
            let mut request = self
                .inner
                .transport
                .request(reqwest::Method::GET, url)
                .header("accept", "text/event-stream");
            if let Some(cursor) = &cursor {
                request = request.header("last-event-id", cursor.as_str());
            }
            match request.send().await {
                Ok(response) if response.status().is_success() => {
                    backoff = Duration::from_millis(250);
                    let mut bytes = response.bytes_stream();
                    let mut buffer = String::new();
                    while let Some(chunk) = bytes.next().await {
                        let Ok(chunk) = chunk else { break };
                        buffer.push_str(&String::from_utf8_lossy(&chunk));
                        while let Some(frame) = take_frame(&mut buffer) {
                            let Some(frame) = parse_frame(&frame) else {
                                continue;
                            };
                            if let Some(id) = frame.cursor.clone() {
                                cursor = Some(id);
                            }
                            match frame.kind.as_str() {
                                "hello" => {
                                    let epoch = frame.data.get("epoch").map(plain);
                                    let resumed =
                                        frame.data.get("resumed").and_then(Value::as_bool)
                                            == Some(true);
                                    let changed = stream_epoch.is_some() && stream_epoch != epoch;
                                    stream_epoch.clone_from(&epoch);
                                    let was_down =
                                        self.inner.link_was_down.swap(false, Ordering::SeqCst);
                                    if changed || (was_down && !resumed) {
                                        self.resync(epoch).await;
                                    } else if was_down {
                                        self.reconnected().await;
                                    }
                                }
                                "resync" => {
                                    let epoch = frame.data.get("epoch").map(plain);
                                    stream_epoch.clone_from(&epoch);
                                    self.resync(epoch).await;
                                }
                                "closed" => {
                                    self.stream_closed();
                                }
                                kind if kind.starts_with("terminal.") => {
                                    self.on_live(kind, &frame.data).await;
                                }
                                _ => {}
                            }
                        }
                    }
                }
                Ok(response) => {
                    tracing::warn!(status = %response.status(), "the environment live stream was refused");
                }
                Err(error) => {
                    tracing::debug!("the environment live stream did not connect: {error}");
                }
            }
            if self.inner.disposed.load(Ordering::SeqCst) {
                break;
            }
            self.inner.link_was_down.store(true, Ordering::SeqCst);
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(Duration::from_secs(5));
        }
    }

    fn held(&self) -> Vec<Arc<BindingCell>> {
        self.lock_shared().bindings.values().cloned().collect()
    }

    async fn resync(&self, epoch: Option<String>) {
        for cell in self.held() {
            cell.lock().stream_epoch.clone_from(&epoch);
            let _ = self.catch_up(&cell, None).await;
        }
    }

    async fn reconnected(&self) {
        for cell in self.held() {
            if cell.lock().phase == Phase::Attached {
                let _ = self.catch_up(&cell, None).await;
            }
        }
    }

    fn stream_closed(&self) {
        for cell in self.held() {
            let live = matches!(cell.lock().phase, Phase::Attached | Phase::Opening);
            if live {
                self.lose(&cell, "stream_closed");
            }
        }
    }

    /// One live event: the workspace's own reading (`adapter.ts`), then the binding's
    /// (`session.ts` `onLive`).
    async fn on_live(&self, kind: &str, data: &Value) {
        let session = data
            .get("session")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let held = session
            .as_ref()
            .and_then(|s| self.lock_shared().bindings.get(s).cloned());
        match kind {
            "terminal.updated" if data.get("agent_input").is_some() => {
                self.refresh_list().await;
            }
            "terminal.adoption" => {
                if let Ok(adoption) = serde_json::from_value::<TerminalAdoption>(data.clone()) {
                    self.lock_shared().adoption = Some(adoption);
                }
                self.publish_sessions();
                self.refresh_list().await;
                return;
            }
            "terminal.unadmitted" => {
                self.refresh_list().await;
                return;
            }
            "terminal.exited" if held.is_none() => {
                self.refresh_list().await;
            }
            "terminal.opened" => self.announce(data),
            _ => {}
        }
        if let Some(cell) = held {
            self.binding_live(&cell, kind, data);
        }
    }

    /// A terminal the host announces, once per binding and program.
    fn announce(&self, data: &Value) {
        let Some(session) = data.get("session").and_then(Value::as_str) else {
            return;
        };
        let epoch = data.get("epoch").and_then(Value::as_u64);
        let program = data.get("program").and_then(Value::as_u64);
        let backend = if data.get("backend").and_then(Value::as_str) == Some("herdr") {
            TerminalBackend::Herdr
        } else {
            TerminalBackend::Native
        };
        let fresh = {
            let mut shared = self.lock_shared();
            let fresh = shared.reported.insert((session.to_owned(), epoch, program));
            if fresh && !shared.sessions.contains_key(session) {
                shared.sessions.insert(
                    session.to_owned(),
                    TerminalSessionInfo {
                        session: session.to_owned(),
                        profile: profile_label(backend).to_owned(),
                        command: None,
                        backend,
                        workspace: self.workspace().to_owned(),
                        host: None,
                        program,
                        state: TerminalSessionState::Running,
                        reason: None,
                        next_step: None,
                        modes: None,
                        program_report: Default::default(),
                        name: None,
                        cwd: None,
                        admitted: true,
                        agent_input: None,
                    },
                );
            }
            fresh
        };
        if !fresh {
            return;
        }
        self.publish_sessions();
        let size = |key: &str| {
            data.get(key)
                .and_then(Value::as_u64)
                .and_then(|v| u16::try_from(v).ok())
                .unwrap_or(0)
        };
        self.send(HostMessage::TerminalOpened {
            resource: self.terminal_ref(session),
            epoch: epoch.unwrap_or(0),
            program: program.unwrap_or(0),
            backend,
            origin: data
                .get("origin")
                .and_then(Value::as_str)
                .unwrap_or("unspecified")
                .to_owned(),
            cols: size("cols"),
            rows: size("rows"),
        });
    }

    fn binding_live(&self, cell: &Arc<BindingCell>, kind: &str, data: &Value) {
        let epoch = data.get("epoch").and_then(Value::as_u64);
        let (detached, binding_epoch) = {
            let state = cell.lock();
            (state.phase == Phase::Detached, state.binding_epoch)
        };
        if detached {
            return;
        }
        if kind == "terminal.updated" {
            if epoch.is_some()
                && epoch == binding_epoch
                && let Some(stated) = read_connectivity(data)
            {
                self.connect(cell, stated);
            }
            return;
        }
        // An epoch older than the binding's belongs to a log that is gone.
        if matches!((epoch, binding_epoch), (Some(e), Some(b)) if e < b) {
            return;
        }
        let newer = epoch.is_some() && binding_epoch.is_none_or(|b| epoch > Some(b));
        match kind {
            "terminal.opened" => {
                let program = data.get("program").and_then(Value::as_u64);
                let origin = data
                    .get("origin")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let replaced = {
                    let mut state = cell.lock();
                    let replaced = matches!((program, state.program), (Some(p), Some(q)) if p != q);
                    if state.program.is_none() {
                        state.program = program;
                    }
                    if state.origin.is_none() {
                        state.origin.clone_from(&origin);
                    }
                    if !newer && !replaced {
                        return;
                    }
                    if program.is_some() {
                        state.program = program;
                    }
                    if origin.is_some() {
                        state.origin.clone_from(&origin);
                    }
                    replaced
                };
                let _ = replaced;
                self.connect(
                    cell,
                    read_connectivity(data).unwrap_or(Connectivity::Running),
                );
                self.forward(
                    cell,
                    Event::Opened {
                        origin: origin.unwrap_or_else(|| "reattached".into()),
                        epoch,
                        program,
                    },
                );
                // The new epoch's repaint comes only from an attach, which names it.
                self.spawn_catch_up(cell, Some(0));
            }
            "terminal.output" => {
                if newer {
                    self.spawn_catch_up(cell, Some(0));
                    return;
                }
                let offset = data.get("offset").and_then(Value::as_u64).unwrap_or(0);
                // A frame that is not base64 is dropped, not guessed at; the gap it
                // leaves is caught up by an attach.
                if let Some(bytes) = data.get("data").and_then(frame_bytes) {
                    self.output(cell, offset, &bytes, binding_epoch);
                }
            }
            "terminal.resized" => {
                let size = |key: &str| {
                    data.get(key)
                        .and_then(Value::as_u64)
                        .and_then(|v| u16::try_from(v).ok())
                };
                if let (Some(cols), Some(rows)) = (size("cols"), size("rows")) {
                    {
                        let mut state = cell.lock();
                        state.cols = Some(cols);
                        state.rows = Some(rows);
                    }
                    self.forward(cell, Event::Resized { cols, rows });
                }
            }
            "terminal.exited" => {
                let reason = data
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("exited")
                    .to_owned();
                let word = data.get("state").and_then(Value::as_str);
                // `state: lost` is a retired binding whose outcome is unknown; `gone`
                // and `exited` are ends. An older host says `lost` in the reason.
                if word == Some("lost")
                    || (word.is_none() && (reason == "lost" || reason == "scope_removed"))
                {
                    self.lose(cell, "program_lost");
                    return;
                }
                cell.lock().phase = Phase::Exited;
                let code = data
                    .get("exit_code")
                    .and_then(Value::as_i64)
                    .and_then(|c| i32::try_from(c).ok());
                self.forward(cell, Event::Exited { reason, code });
            }
            _ => {}
        }
    }
}

fn profile_label(backend: TerminalBackend) -> &'static str {
    match backend {
        TerminalBackend::Native => "Shell",
        TerminalBackend::Herdr => "Herdr shell",
    }
}

fn input_kind_word(kind: InputKind) -> &'static str {
    match kind {
        InputKind::Human => "human",
        InputKind::Reply => "reply",
    }
}

enum InputBody {
    Text(String),
    Bytes(String),
}

impl InputBody {
    fn fingerprint(&self) -> String {
        match self {
            Self::Text(text) => format!("t\0{text}"),
            Self::Bytes(data) => format!("b\0{data}"),
        }
    }
}

trait Inspect<T> {
    fn inspect(self, f: impl FnOnce(&T)) -> Self;
}

impl<T> Inspect<T> for Answer<T> {
    fn inspect(self, f: impl FnOnce(&T)) -> Self {
        if let Self::Accepted(value) = &self {
            f(value);
        }
        self
    }
}

// ---- server-sent events ---------------------------------------------------------------------

/// One frame of the host's live stream: `{cursor, kind, data}` (`http.rs` `frame`).
#[derive(Debug, PartialEq)]
struct LiveFrame {
    cursor: Option<String>,
    kind: String,
    data: Value,
}

/// Removes one complete event (up to a blank line) from `buffer`.
fn take_frame(buffer: &mut String) -> Option<String> {
    let normalized_end = buffer.find("\n\n").map(|at| (at, 2));
    let crlf_end = buffer.find("\r\n\r\n").map(|at| (at, 4));
    let (at, len) = match (normalized_end, crlf_end) {
        (Some(a), Some(b)) => {
            if a.0 <= b.0 {
                a
            } else {
                b
            }
        }
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => return None,
    };
    let frame = buffer[..at].to_owned();
    buffer.drain(..at + len);
    Some(frame)
}

fn parse_frame(frame: &str) -> Option<LiveFrame> {
    let mut id = None;
    let mut event = None;
    let mut data = Vec::new();
    for line in frame.lines() {
        if line.starts_with(':') {
            continue;
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "id" => id = Some(value.to_owned()),
            "event" => event = Some(value.to_owned()),
            "data" => data.push(value),
            _ => {}
        }
    }
    if data.is_empty() {
        return None;
    }
    let body: Value = serde_json::from_str(&data.join("\n")).ok()?;
    let kind = body
        .get("kind")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or(event)?;
    let cursor = id.or_else(|| {
        body.get("cursor")
            .and_then(Value::as_str)
            .map(str::to_owned)
    });
    Some(LiveFrame {
        cursor,
        kind,
        data: body.get("data").cloned().unwrap_or(Value::Null),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error(status: Option<u16>, body: Value) -> HostError {
        HostError {
            status,
            body,
            message: "m".into(),
        }
    }

    #[test]
    fn a_reply_that_never_came_is_uncertain_and_a_missing_session_is_refused() {
        assert_eq!(
            classify::<()>(&error(None, Value::Null)),
            Answer::Uncertain("m".into())
        );
        assert_eq!(
            classify::<()>(&error(Some(504), json!({}))),
            Answer::Uncertain("m".into())
        );
        assert_eq!(
            classify::<()>(&error(
                Some(404),
                json!({"code": "terminal_session_not_found"})
            )),
            Answer::refused("terminal_session_not_found", "m")
        );
        // A 404 with another code is a plain failure, not a lost session.
        assert_eq!(
            classify::<()>(&error(Some(404), json!({"code": "workspace_not_open"}))),
            Answer::Failed("m".into())
        );
        assert_eq!(
            classify::<()>(&error(
                Some(409),
                json!({"code": "terminal_control_refused", "detail": {"reason": "stale_epoch"}})
            )),
            Answer::refused("terminal_control_refused", "stale_epoch")
        );
    }

    #[test]
    fn frames_are_read_whole_with_their_cursor_and_kind() {
        let mut buffer = String::from(
            "id: c1\nevent: hello\ndata: {\"cursor\":\"c1\",\"kind\":\"hello\",\"data\":{\"epoch\":\"e\"}}\n\n: keep-alive\n\nid: c2\ndata: {\"cursor\":\"c2\",\"kind\":\"terminal.output\",\"data\":{\"session\":\"s\"}}\n\nid: c3\ndata: {\"partial",
        );
        let first = parse_frame(&take_frame(&mut buffer).unwrap()).unwrap();
        assert_eq!(first.kind, "hello");
        assert_eq!(first.cursor.as_deref(), Some("c1"));
        assert_eq!(first.data["epoch"], "e");
        // A comment-only frame carries no event.
        assert!(parse_frame(&take_frame(&mut buffer).unwrap()).is_none());
        let third = parse_frame(&take_frame(&mut buffer).unwrap()).unwrap();
        assert_eq!(third.kind, "terminal.output");
        assert_eq!(third.cursor.as_deref(), Some("c2"));
        // The unfinished frame stays buffered until its blank line arrives.
        assert!(take_frame(&mut buffer).is_none());
        assert!(buffer.starts_with("id: c3"));
    }

    #[test]
    fn a_reply_from_another_backend_is_named() {
        assert_eq!(
            backend_mismatch(
                TerminalBackend::Native,
                &json!({"backend": "native", "process_owned_by": "host"})
            ),
            None
        );
        assert_eq!(
            backend_mismatch(
                TerminalBackend::Native,
                &json!({"backend": "herdr", "process_owned_by": "herdr-core"})
            )
            .as_deref(),
            Some("backend is \"herdr\", not \"native\"")
        );
    }

    #[test]
    fn an_attach_reply_without_offsets_or_with_bad_data_is_not_read() {
        assert_eq!(attach_problem(&json!([])), Some("it is not a JSON object"));
        assert_eq!(
            attach_problem(&json!({"offset_start": 0})),
            Some("it carries no byte offsets")
        );
        assert_eq!(
            attach_problem(&json!({"offset_start": 0, "offset_end": 2, "data": "%%"})),
            Some("its data is not base64")
        );
        assert_eq!(
            attach_problem(
                &json!({"offset_start": 0, "offset_end": 2, "data": "aGk=", "epoch": 3})
            ),
            None
        );
    }

    #[test]
    fn a_superseded_attachment_is_translated_only_inside_its_epoch() {
        let mut binding = Binding::new(TerminalBackend::Native, None);
        binding.attachment = Some("host-a".into());
        binding.binding_epoch = Some(2);
        binding.superseded.insert("mine".into(), Some(2));
        let same = TerminalClaim {
            attachment: "mine".into(),
            epoch: 2,
        };
        assert_eq!(
            binding.claim::<()>(Some(&same)).unwrap(),
            (Some("host-a".into()), Some(2))
        );
        let older = TerminalClaim {
            attachment: "mine".into(),
            epoch: 1,
        };
        assert!(matches!(
            binding.claim::<()>(Some(&older)),
            Err(Answer::Refused { ref code, .. }) if code == "terminal_attachment_superseded"
        ));
        // A name the host never replaced is the caller's own.
        let own = TerminalClaim {
            attachment: "other".into(),
            epoch: 1,
        };
        assert_eq!(
            binding.claim::<()>(Some(&own)).unwrap(),
            (Some("other".into()), Some(1))
        );
    }

    #[test]
    fn a_project_maps_to_the_workspace_the_product_server_forwards() {
        assert_eq!(project_workspace("proj_01J/abc def"), "proj_01J-abc-def");
        assert_eq!(project_workspace(&"x".repeat(100)).len(), 80);
    }

    #[test]
    fn a_path_segment_is_percent_encoded() {
        assert_eq!(encode_segment("ws one/two"), "ws%20one%2Ftwo");
        assert_eq!(encode_segment("w-1_a.b~"), "w-1_a.b~");
    }
}

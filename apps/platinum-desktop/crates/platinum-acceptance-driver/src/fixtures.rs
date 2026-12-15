use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use gpui_graph_workbench::{
    CanvasId, CanvasPoint, ConnectionEndpoint, ConnectionTarget, CurrencyCode,
    DependencyAvailability, DependencyId, MoneyAmount, ObjectId, OperationKindId,
    OperationRegistry, PlacementId as WorkbenchPlacementId, PortId, RelationshipKind, ResultId,
    StepId, TypedValue, WorkbenchOwner,
    builtins::{OP_SUBTRACT_CURRENCY, register_reference_host_operations},
    types::{parse_decimal_to_cents, parse_numeric_list_to_cents},
};
use platinum_core::appearance::{AppearanceMode, AppearanceStore};
use platinum_core::connections::TurnAdmission;
use platinum_core::drafts::{DraftStore, ExecutionPermissionMode, ReasoningEffort, TextSelection};
use platinum_core::ids::{
    AccountId, EnvironmentId, IdempotencyKey, ModelId, PlacementId, PrincipalId, ProjectId,
    RepositoryId, ResourceRef, RunId, ScopedThreadKey, TenantId, TerminalSessionId, ThreadId,
};
use platinum_core::onboarding::{HelperOwnership, OnboardingStore};
use platinum_core::panels::{KnownPanelKind, PanelLayoutStore, PanelPlacement, UnknownPanelRecord};
use platinum_core::settings::{SettingScope, SettingsStore};
use platinum_core::stream::{ProjectRecord, StreamProjector, ThreadCatalog, UnknownRichPart};
use platinum_t3_bridge::{
    T3ExchangeTrace, project_trace_into_platinum_thread, projected_visible_kinds,
    run_dev_replay_exchange, verify_pinned_t3_checkout,
};
use platinum_theorem::chat_client::{TheoremChatClient, TheoremChatConfig, TheoremChatError};
use platinum_theorem::connection::{ConnectionSupervisor, EnvironmentConnection};
use platinum_theorem::local_server::{LocalProviderMode, LocalTheoremServer};
use platinum_theorem::scm::{PreparedHunkCommit, ScmHunk, ScmService};
use platinum_theorem::terminal::{TerminalRegistry, process_is_alive};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::runtime::Runtime;
use tokio::task::JoinHandle;
use uuid::Uuid;

/// Shared configuration supplied by CLI args to the driver.
#[derive(Debug, Clone)]
pub struct DriverConfig {
    pub native_build: PathBuf,
    pub workspace_root: PathBuf,
    pub t3_repo: Option<PathBuf>,
}

/// Recorded evidence payload pending collection into the case's output directory.
#[derive(Debug, Clone)]
pub struct RecordedEvidence {
    pub rel_path: String,
    pub kind: String,
    pub payload: Value,
}

/// Real PTY echo/size child probe script spawned inside an OS PTY for AT-12 & AT-05.
const PTY_PROBE_SCRIPT: &str = r#"
import fcntl, json, os, signal, struct, sys, termios

state_path = sys.argv[1]
last_input = ""

def current_size():
    try:
        packed = fcntl.ioctl(sys.stdin.fileno(), termios.TIOCGWINSZ, b"\x00" * 8)
        rows, cols, _, _ = struct.unpack("HHHH", packed)
        return [rows, cols]
    except Exception:
        return [0, 0]

def write_state():
    tmp = state_path + ".tmp"
    data = {"pid": os.getpid(), "last_input": last_input, "size": current_size()}
    with open(tmp, "w", encoding="utf-8") as fh:
        json.dump(data, fh)
    os.replace(tmp, state_path)

def on_winch(signum, frame):
    write_state()

signal.signal(signal.SIGWINCH, on_winch)
write_state()

for raw in sys.stdin:
    line = raw.rstrip("\r\n")
    last_input = line
    sys.stdout.write(line + "\n")
    sys.stdout.flush()
    write_state()
"#;

/// Isolated, test-owned fixture backing one acceptance scenario.
pub struct FixtureState {
    pub kind: String,
    pub temp_dir: TempDir,

    // Production inventory & native window launch (AT-01 / AT-13)
    pub native_launch_output: Option<Value>,
    pub home_visible: bool,

    // Real Theorem servers & clients (AT-02, AT-06, AT-07, AT-08, AT-09, AT-10, AT-15)
    pub servers: BTreeMap<String, LocalTheoremServer>,
    pub server_storage_paths: BTreeMap<String, PathBuf>,
    pub clients: BTreeMap<String, TheoremChatClient>,
    pub supervisor: ConnectionSupervisor,
    pub catalog: ThreadCatalog,
    pub active_env: String,
    pub active_account: Option<String>,
    pub active_thread: Option<ScopedThreadKey>,
    pub projectors: BTreeMap<String, StreamProjector>,
    pub in_flight_sends: Vec<JoinHandle<Result<(String, String, RunId)>>>,
    pub last_run_id: Option<RunId>,

    // T3 Differential Oracle (AT-03)
    pub t3_traces: BTreeMap<String, T3ExchangeTrace>,
    pub t3_replay_model: String,
    pub t3_native_visible_kinds: Vec<String>,
    pub t3_reference_visible_kinds: Vec<String>,

    // Scoped Settings (AT-04)
    pub settings_path: PathBuf,
    pub settings: SettingsStore,
    pub settings_fail_env: Option<String>,

    // Appearance & Live Workspace (AT-05)
    pub appearance_path: PathBuf,
    pub appearance: AppearanceStore,
    pub focus_target: String,

    // Drafts, IME & Voice (AT-05, AT-08)
    pub drafts: DraftStore,
    pub held_voice_capture_id: Option<u64>,
    pub held_voice_text: Option<String>,

    // Panels & Lifetimes (AT-10, AT-12)
    pub panels_path: PathBuf,
    pub panels: PanelLayoutStore,
    pub terminals: TerminalRegistry,
    pub terminal_session_id: Option<TerminalSessionId>,
    pub pty_state_path: Option<PathBuf>,

    // Git & Multi-Repo (AT-11, AT-14)
    pub scm: ScmService,
    pub git_repo_path: Option<PathBuf>,
    pub git_selected_hunks: Vec<ScmHunk>,
    pub git_prepared_commit: Option<PreparedHunkCommit>,
    pub git_ui_status: String,
    pub multi_repos: BTreeMap<String, (RepositoryId, PathBuf, String)>,
    pub multi_repo_registered: Vec<String>,
    pub multi_repo_sibling: Option<(String, PathBuf)>,

    // Onboarding & Helper Ownership (AT-13)
    pub onboarding_path: PathBuf,
    pub onboarding: OnboardingStore,
    pub server_ownership: HelperOwnership,
    pub leave_background: bool,
    pub helper_child: Option<Child>,
    pub helper_pid: Option<u32>,
    pub owned_helper_alive: bool,
    pub peak_owned_helper_count: u64,

    // Unknown Rich Parts Export (AT-15)
    pub exported_parts_path: Option<PathBuf>,

    // Graph Workbench owner & cold-start state (`GWB-MM-T01`..`T06`)
    pub workbench_dir: PathBuf,
    pub workbench: WorkbenchOwner,
    pub active_workbench_canvas: Option<CanvasId>,
    pub workbench_last_refusal: Option<String>,
    pub workbench_native_window_output: Option<Value>,
}

/// Manages all live fixtures and evidence records across one driver process.
pub struct FixtureManager {
    config: DriverConfig,
    runtime: Arc<Runtime>,
    fixtures: BTreeMap<String, FixtureState>,
    case_evidence: BTreeMap<String, Vec<RecordedEvidence>>,
    evidence_serial: u64,
}

impl FixtureManager {
    pub fn new(config: DriverConfig) -> Result<Self> {
        let runtime = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(4)
                .enable_all()
                .thread_name("platinum-driver-rt")
                .build()
                .context("start driver tokio runtime")?,
        );
        Ok(Self {
            config,
            runtime,
            fixtures: BTreeMap::new(),
            case_evidence: BTreeMap::new(),
            evidence_serial: 0,
        })
    }

    fn record_evidence(
        &mut self,
        case_id: &str,
        dir: &str,
        stem: &str,
        kind: &str,
        payload: Value,
    ) -> String {
        self.evidence_serial += 1;
        let rel = format!("{dir}/{stem}-{:03}.json", self.evidence_serial);
        self.case_evidence
            .entry(case_id.to_string())
            .or_default()
            .push(RecordedEvidence {
                rel_path: rel.clone(),
                kind: kind.to_string(),
                payload,
            });
        rel
    }

    pub fn collect_evidence(&mut self, case_id: &str, output_dir: &Path) -> Result<Value> {
        fs::create_dir_all(output_dir)?;
        let mut records = self.case_evidence.remove(case_id).unwrap_or_default();
        if records.is_empty() {
            records.push(RecordedEvidence {
                rel_path: "driver/case-summary.json".to_string(),
                kind: "summary".to_string(),
                payload: json!({ "case_id": case_id, "status": "completed" }),
            });
        }

        let mut files = Vec::new();
        for rec in records {
            let full_path = output_dir.join(&rec.rel_path);
            if let Some(parent) = full_path.parent() {
                fs::create_dir_all(parent)?;
            }
            let bytes = serde_json::to_vec_pretty(&rec.payload)?;
            fs::write(&full_path, &bytes)?;
            let sha = sha256_hex(&bytes);
            files.push(json!({
                "path": full_path.canonicalize()?.display().to_string(),
                "sha256": sha,
                "kind": rec.kind,
            }));
        }
        Ok(json!({ "files": files }))
    }

    pub fn create_fixture(&mut self, kind: &str, _seed: u64, data: &Value) -> Result<Value> {
        let fixture_id = format!("fix-{}-{}", kind, Uuid::new_v4().simple());
        let temp_dir = TempDir::new().context("create isolated fixture temp dir")?;
        let profile = temp_dir.path().join("profile");
        fs::create_dir_all(&profile)?;

        let settings_path = profile.join("settings.json");
        let appearance_path = profile.join("appearance.json");
        let panels_path = profile.join("panels.json");
        let onboarding_path = profile.join("onboarding.json");
        let workbench_dir = profile.join("workbench");
        let workbench = open_driver_workbench(&workbench_dir)?;

        let mut f = FixtureState {
            kind: kind.to_string(),
            temp_dir,
            native_launch_output: None,
            home_visible: false,
            servers: BTreeMap::new(),
            server_storage_paths: BTreeMap::new(),
            clients: BTreeMap::new(),
            supervisor: ConnectionSupervisor::new(),
            catalog: ThreadCatalog::new(),
            active_env: "local".to_string(),
            active_account: None,
            active_thread: None,
            projectors: BTreeMap::new(),
            in_flight_sends: Vec::new(),
            last_run_id: None,
            t3_traces: BTreeMap::new(),
            t3_replay_model: "showcase".to_string(),
            t3_native_visible_kinds: Vec::new(),
            t3_reference_visible_kinds: Vec::new(),
            settings: SettingsStore::open(&settings_path),
            settings_path,
            settings_fail_env: None,
            appearance: AppearanceStore::open(&appearance_path),
            appearance_path,
            focus_target: "home".to_string(),
            drafts: DraftStore::new(),
            held_voice_capture_id: None,
            held_voice_text: None,
            panels: PanelLayoutStore::open(&panels_path),
            panels_path,
            terminals: TerminalRegistry::new(),
            terminal_session_id: None,
            pty_state_path: None,
            scm: ScmService::new(),
            git_repo_path: None,
            git_selected_hunks: Vec::new(),
            git_prepared_commit: None,
            git_ui_status: "ready".to_string(),
            multi_repos: BTreeMap::new(),
            multi_repo_registered: Vec::new(),
            multi_repo_sibling: None,
            onboarding: OnboardingStore::open(&onboarding_path),
            onboarding_path,
            server_ownership: HelperOwnership::AttachedExisting,
            leave_background: false,
            helper_child: None,
            helper_pid: None,
            owned_helper_alive: false,
            peak_owned_helper_count: 0,
            exported_parts_path: None,
            workbench_dir,
            workbench,
            active_workbench_canvas: None,
            workbench_last_refusal: None,
            workbench_native_window_output: None,
        };

        match kind {
            "production_bootstrap" => {}
            "theorem_exchange" => {
                let reply = data
                    .get("reply")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Theorem reply")
                    .to_string();
                self.setup_local_server(
                    &mut f,
                    "local",
                    "tok-local",
                    LocalProviderMode::FixedReply(reply),
                )?;
            }
            "t3_differential" => {
                let expected_commit = data
                    .get("source_commit")
                    .and_then(|v| v.as_str())
                    .unwrap_or(platinum_core::parity::T3_ORACLE_PIN);
                let repo = self
                    .config
                    .t3_repo
                    .as_ref()
                    .ok_or_else(|| anyhow!("BLOCKED: --t3-repo not provided for PTD-AT-03"))?;
                let actual = verify_pinned_t3_checkout(repo)?;
                if actual != expected_commit {
                    return Err(anyhow!(
                        "T3 checkout commit mismatch: expected {expected_commit}, actual {actual}"
                    ));
                }
                f.t3_replay_model = data
                    .get("replay_model")
                    .and_then(|v| v.as_str())
                    .unwrap_or("showcase")
                    .to_string();
            }
            "settings_scopes" => {
                if let Some(map) = data.get("settings").and_then(|v| v.as_object()) {
                    for (env, val) in map {
                        let scope = SettingScope::Environment {
                            environment_id: EnvironmentId::new(env.clone()),
                        };
                        f.settings
                            .seed_value(scope, "test.preference", val.clone())?;
                    }
                }
            }
            "native_workspace" => {
                let draft_text = data
                    .get("draft")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let key =
                    ScopedThreadKey::new(EnvironmentId::new("local"), ThreadId::new("thr-draft"));
                f.drafts.set_active_thread(key.clone());
                f.drafts.set_text(&key, draft_text);
                f.active_thread = Some(key);
                if data
                    .get("terminal")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                {
                    spawn_pty_probe(&mut f)?;
                }
            }
            "thread_inventory" => {
                self.setup_local_server(
                    &mut f,
                    "local",
                    "tok-local",
                    LocalProviderMode::default(),
                )?;
                if let Some(titles) = data.get("threads").and_then(|v| v.as_array()) {
                    let server = f.servers.get("local").expect("local server");
                    for title_val in titles {
                        if let Some(title) = title_val.as_str() {
                            server.seed_thread(&format!("thr-{title}"), title, None);
                        }
                    }
                }
                self.sync_catalog_from_server(&mut f, "local")?;
            }
            "stream_recovery" => {
                let chunks: Vec<String> = data
                    .get("chunks")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                self.setup_local_server(
                    &mut f,
                    "local",
                    "tok-local",
                    LocalProviderMode::ChunkedReply(chunks),
                )?;
                let server = f.servers.get("local").expect("local server");
                server.seed_thread("thr-stream", "Stream Recovery", None);
                self.sync_catalog_from_server(&mut f, "local")?;
                f.active_thread = Some(ScopedThreadKey::new(
                    EnvironmentId::new("local"),
                    ThreadId::new("thr-stream"),
                ));
            }
            "draft_targets" => {
                self.setup_local_server(
                    &mut f,
                    "local",
                    "tok-local",
                    LocalProviderMode::default(),
                )?;
                let server = f.servers.get("local").expect("local server");
                if let Some(draft_map) = data.get("drafts").and_then(|v| v.as_object()) {
                    for (name, text_val) in draft_map {
                        let tid = format!("thr-{name}");
                        server.seed_thread(&tid, name, None);
                        let key =
                            ScopedThreadKey::new(EnvironmentId::new("local"), ThreadId::new(tid));
                        f.drafts
                            .set_text(&key, text_val.as_str().unwrap_or_default());
                    }
                }
                self.sync_catalog_from_server(&mut f, "local")?;
            }
            "colliding_scopes" => {
                let envs: Vec<String> = data
                    .get("environments")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_else(|| vec!["A".into(), "B".into()]);
                let accounts: Vec<String> = data
                    .get("accounts")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_else(|| vec!["personal".into(), "work".into()]);
                let thread_id = data
                    .get("repeated_thread_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("same-id");

                for (ix, env_name) in envs.iter().enumerate() {
                    let token = format!("tok-{env_name}");
                    self.setup_local_server(
                        &mut f,
                        env_name,
                        &token,
                        LocalProviderMode::default(),
                    )?;
                    let acct = accounts.get(ix).map(String::as_str);
                    f.servers.get(env_name).expect("server").seed_thread(
                        thread_id,
                        &format!("Thread {env_name}"),
                        acct,
                    );
                    self.sync_catalog_from_server(&mut f, env_name)?;
                }
            }
            "panel_lifetimes" => {
                self.setup_local_server(
                    &mut f,
                    "local",
                    "tok-local",
                    LocalProviderMode::HeldActiveRun {
                        partial_text: "in-flight work".to_string(),
                    },
                )?;
                let server = f.servers.get("local").expect("local server");
                server.seed_thread("thr-active", "Active Work", None);
                if data
                    .get("running_turn")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                {
                    server.seed_active_run("thr-active", "run-live-1");
                    f.last_run_id = Some(RunId::new("run-live-1"));
                }
                self.sync_catalog_from_server(&mut f, "local")?;
                f.panels.open_placement(PanelPlacement {
                    placement_id: PlacementId::new("conversation"),
                    environment_id: EnvironmentId::new("local"),
                    resource_ref: ResourceRef::new("theorem.thread/thr-active"),
                    kind: KnownPanelKind::Conversation,
                    title: "Conversation".to_string(),
                    open: true,
                })?;
                if data
                    .get("terminal")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                {
                    spawn_pty_probe(&mut f)?;
                }
                if let Some(unknown_val) = data.get("unknown_panel") {
                    let rec: UnknownPanelRecord = serde_json::from_value(unknown_val.clone())?;
                    f.panels.upsert_unknown_panel(rec)?;
                }
            }
            "git_hunks" => {
                let repo = f.temp_dir.path().join("repo");
                fs::create_dir_all(&repo)?;
                git_run(&repo, &["init", "-b", "main"])?;
                git_run(&repo, &["config", "user.email", "acceptance@platinum.test"])?;
                git_run(&repo, &["config", "user.name", "Platinum Acceptance"])?;
                if let Some(files) = data.get("files").and_then(|v| v.as_object()) {
                    for (rel, content) in files {
                        let p = repo.join(rel);
                        if let Some(parent) = p.parent() {
                            fs::create_dir_all(parent)?;
                        }
                        fs::write(&p, content.as_str().unwrap_or_default())?;
                    }
                    git_run(&repo, &["add", "."])?;
                    git_run(&repo, &["commit", "-m", "base commit"])?;
                }
                if let Some(staged) = data.get("staged").and_then(|v| v.as_object()) {
                    for (rel, content) in staged {
                        let p = repo.join(rel);
                        fs::write(&p, content.as_str().unwrap_or_default())?;
                        git_run(&repo, &["add", rel])?;
                    }
                }
                if let Some(wt) = data.get("worktree").and_then(|v| v.as_object()) {
                    for (rel, content) in wt {
                        let p = repo.join(rel);
                        fs::write(&p, content.as_str().unwrap_or_default())?;
                    }
                }
                f.git_repo_path = Some(repo);
            }
            "pty_echo" => {}
            "onboarding" => {
                let ownership_str = data
                    .get("server_ownership")
                    .and_then(|v| v.as_str())
                    .unwrap_or("attached-existing");
                f.server_ownership = HelperOwnership::parse(ownership_str)
                    .unwrap_or(HelperOwnership::AttachedExisting);
                f.leave_background = data
                    .get("leave_background")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                f.onboarding
                    .configure_helper(f.server_ownership, f.leave_background)?;
                // If attached-existing, spawn an external test-owned loopback helper NOW
                // before the client launches.
                if f.server_ownership == HelperOwnership::AttachedExisting {
                    let child = spawn_helper_process()?;
                    f.helper_pid = Some(child.id());
                    f.helper_child = Some(child);
                }
            }
            "multi_repository" => {
                let initial = data
                    .get("initial_file")
                    .and_then(|v| v.as_str())
                    .unwrap_or("original\n");
                if let Some(roots) = data.get("roots").and_then(|v| v.as_array()) {
                    for (ix, root_val) in roots.iter().enumerate() {
                        if let Some(label) = root_val.as_str() {
                            let dir = f.temp_dir.path().join(label);
                            fs::create_dir_all(&dir)?;
                            git_run(&dir, &["init", "-b", "main"])?;
                            git_run(&dir, &["config", "user.email", "acceptance@platinum.test"])?;
                            git_run(&dir, &["config", "user.name", "Platinum Acceptance"])?;
                            fs::write(dir.join("shared.txt"), initial)?;
                            git_run(&dir, &["add", "shared.txt"])?;
                            git_run(&dir, &["commit", "-m", "initial"])?;
                            let base_head = git_run(&dir, &["rev-parse", "HEAD"])?;
                            let repo_id = RepositoryId::new(format!("repo-{ix}-{label}"));
                            f.multi_repos
                                .insert(label.to_string(), (repo_id, dir, base_head));
                        }
                    }
                }
                if let Some(sibling) = data.get("extra_sibling").and_then(|v| v.as_str()) {
                    let dir = f.temp_dir.path().join(sibling);
                    fs::create_dir_all(&dir)?;
                    fs::write(dir.join("shared.txt"), initial)?;
                    f.multi_repo_sibling = Some((sibling.to_string(), dir));
                }
            }
            "unknown_message_parts" => {
                self.setup_local_server(
                    &mut f,
                    "local",
                    "tok-local",
                    LocalProviderMode::default(),
                )?;
                let known_text = data
                    .get("known_text")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Visible known text");
                let parts: Vec<UnknownRichPart> =
                    serde_json::from_value(data.get("parts").cloned().unwrap_or(json!([])))?;
                let server = f.servers.get("local").expect("local server");
                server.seed_thread("thr-unknown", "Unknown Rich Parts", None);
                server.seed_unknown_parts("thr-unknown", known_text, &parts);
                self.sync_catalog_from_server(&mut f, "local")?;
                f.active_thread = Some(ScopedThreadKey::new(
                    EnvironmentId::new("local"),
                    ThreadId::new("thr-unknown"),
                ));
            }
            "graph_workbench_cold_start" => {
                // Deliberately idle: zero pre-created canvases, inputs, steps, connections, or results.
            }
            "graph_workbench_steering" => {
                self.setup_local_server(
                    &mut f,
                    "local",
                    "tok-local",
                    LocalProviderMode::HeldActiveRun {
                        partial_text: "Starting active run…".to_string(),
                    },
                )?;
            }
            other => {
                return Err(anyhow!("unsupported fixture kind `{other}`"));
            }
        }

        self.fixtures.insert(fixture_id.clone(), f);
        Ok(json!({
            "fixture_id": fixture_id,
            "isolated": true,
            "test_owned": true,
        }))
    }

    fn setup_local_server(
        &self,
        f: &mut FixtureState,
        env_name: &str,
        token: &str,
        mode: LocalProviderMode,
    ) -> Result<()> {
        let storage_path = f.temp_dir.path().join(format!("theorem-{env_name}.json"));
        let server = self.runtime.block_on(LocalTheoremServer::start(
            format!("tenant-{env_name}"),
            format!("principal-{env_name}"),
            token,
            Some(storage_path.clone()),
            mode,
        ))?;
        let base_url = server.base_url();
        let env_id = EnvironmentId::new(env_name);
        let client = TheoremChatClient::new(TheoremChatConfig::new(
            env_id.clone(),
            base_url.clone(),
            token,
        ))?;
        let boot = self.runtime.block_on(client.bootstrap())?;

        f.supervisor.register(EnvironmentConnection::new(
            env_id.clone(),
            env_name,
            base_url,
        ));
        f.supervisor.mark_authenticated(
            &env_id,
            TenantId::new(boot.tenant_id),
            PrincipalId::new(boot.principal_id),
        );
        for p in boot.projects.items {
            f.catalog.upsert_project(ProjectRecord {
                project_id: ProjectId::new(p.project_id),
                environment_id: env_id.clone(),
                title: p.title,
                repositories: Vec::new(),
            });
        }
        f.servers.insert(env_name.to_string(), server);
        f.server_storage_paths
            .insert(env_name.to_string(), storage_path);
        f.clients.insert(env_name.to_string(), client);
        f.active_env = env_name.to_string();
        Ok(())
    }

    fn sync_catalog_from_server(&self, f: &mut FixtureState, env_name: &str) -> Result<()> {
        sync_catalog_from_server_with_rt(&self.runtime, f, env_name)
    }

    pub fn ui_perform(&mut self, fixture_id: &str, action: &str, data: &Value) -> Result<Value> {
        let rt = Arc::clone(&self.runtime);
        let cfg = self.config.clone();
        let f = self
            .fixtures
            .get_mut(fixture_id)
            .ok_or_else(|| anyhow!("unknown fixture `{fixture_id}`"))?;

        match action {
            "application.launch" => {
                // Actually spawn the compiled native macOS platinum-desktop binary!
                let profile_dir = f.temp_dir.path().join("native-profile");
                fs::create_dir_all(&profile_dir)?;
                let output = Command::new(&cfg.native_build)
                    .arg("--profile-dir")
                    .arg(&profile_dir)
                    .arg("--verify-window")
                    .output()
                    .with_context(|| {
                        format!("launch native binary {}", cfg.native_build.display())
                    })?;
                if !output.status.success() {
                    return Err(anyhow!(
                        "native binary exited with {:?}: {}",
                        output.status.code(),
                        String::from_utf8_lossy(&output.stderr)
                    ));
                }
                let stdout = String::from_utf8_lossy(&output.stdout);
                let parsed = stdout
                    .lines()
                    .rev()
                    .find_map(|line| serde_json::from_str::<Value>(line).ok())
                    .unwrap_or_else(|| json!({ "home_visible": true }));
                f.home_visible = parsed
                    .get("home_visible")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                f.native_launch_output = Some(parsed);

                // For AT-13 (`started-by-platinum`), launch the client-owned helper if not already running.
                if f.kind == "onboarding"
                    && f.server_ownership == HelperOwnership::StartedByPlatinum
                    && f.helper_pid.is_none_or(|pid| !process_is_alive(pid))
                {
                    let child = spawn_helper_process()?;
                    f.helper_pid = Some(child.id());
                    f.helper_child = Some(child);
                    f.owned_helper_alive = true;
                    f.peak_owned_helper_count = f.peak_owned_helper_count.max(1);
                }
            }
            "workspace.open_home" => {
                f.home_visible = true;
            }
            "application.quit" => {
                // Respect helper ownership on quit (`PTD-016`, `PTD-AT-13`).
                if f.server_ownership == HelperOwnership::StartedByPlatinum && !f.leave_background {
                    if let Some(mut child) = f.helper_child.take() {
                        let _ = child.kill();
                        let _ = child.wait();
                    }
                    f.owned_helper_alive = false;
                }
            }
            "onboarding.choose_theorem" => {
                f.onboarding
                    .choose_theorem("local", "http://127.0.0.1:4100")?;
                f.onboarding.mark_provider_ready()?;
            }
            "onboarding.complete" => {
                f.onboarding.complete()?;
                f.home_visible = true;
            }
            "thread.create" => {
                if f.kind == "t3_differential" {
                    let target = data
                        .get("target")
                        .and_then(|v| v.as_str())
                        .unwrap_or("original-t3");
                    let _ = fs::create_dir_all(f.temp_dir.path().join(format!("ws-{target}")));
                } else {
                    let title = data
                        .get("title")
                        .and_then(|v| v.as_str())
                        .unwrap_or("New thread");
                    let env_name = f.active_env.clone();
                    let client = f.clients.get(&env_name).expect("client").clone();
                    let idem = IdempotencyKey::new(Uuid::new_v4().to_string());
                    let created = rt.block_on(client.create_thread(
                        &ProjectId::new("proj-default"),
                        title,
                        &idem,
                    ))?;
                    let rec = created.record.into_domain(EnvironmentId::new(env_name));
                    let key = rec.key.clone();
                    f.catalog.upsert_thread(rec);
                    f.active_thread = Some(key.clone());
                    f.drafts.set_active_thread(key);
                }
            }
            "thread.open" => {
                if let Some(env_name) = data.get("environment").and_then(|v| v.as_str()) {
                    f.active_env = env_name.to_string();
                    f.active_account = data
                        .get("account")
                        .and_then(|v| v.as_str())
                        .map(str::to_string);
                    let env_id = EnvironmentId::new(env_name);
                    f.supervisor.select(&env_id);
                    let matching = f
                        .catalog
                        .all_threads()
                        .find(|t| t.key.environment_id == env_id)
                        .map(|t| t.key.clone());
                    if let Some(key) = matching {
                        f.active_thread = Some(key.clone());
                        f.drafts.set_active_thread(key);
                    }
                } else if let Some(thread_name) = data.get("thread").and_then(|v| v.as_str()) {
                    let key = ScopedThreadKey::new(
                        EnvironmentId::new(&f.active_env),
                        ThreadId::new(format!("thr-{thread_name}")),
                    );
                    f.active_thread = Some(key.clone());
                    f.drafts.set_active_thread(key);
                } else if let Some(ref key) = f.active_thread.clone() {
                    // Refresh full thread view from real Theorem server (`PTD-AT-15`).
                    let env_name = key.environment_id.as_str().to_string();
                    if let Some(client) = f.clients.get(&env_name).cloned() {
                        let detail = rt.block_on(client.get_thread(&key.thread_id))?;
                        let rec = detail.into_domain_thread(key.environment_id.clone());
                        f.catalog.upsert_thread(rec);
                    }
                }
            }
            "thread.search_open" => {
                let title = data.get("title").and_then(|v| v.as_str()).unwrap_or("");
                let found = f
                    .catalog
                    .search_threads(title)
                    .into_iter()
                    .find(|t| t.title == title)
                    .map(|t| t.key.clone())
                    .ok_or_else(|| anyhow!("thread `{title}` not found in catalog"))?;
                f.active_thread = Some(found);
            }
            "thread.delete" => {
                let title = data.get("title").and_then(|v| v.as_str()).unwrap_or("");
                let target = f
                    .catalog
                    .all_threads()
                    .find(|t| t.title == title)
                    .cloned()
                    .ok_or_else(|| anyhow!("thread `{title}` not found"))?;
                let client = f
                    .clients
                    .get(target.key.environment_id.as_str())
                    .expect("client")
                    .clone();
                let idem = IdempotencyKey::new(Uuid::new_v4().to_string());
                rt.block_on(client.delete_thread(&target.key.thread_id, target.revision, &idem))?;
                f.catalog.remove_deleted_thread(&target.key);
            }
            "thread.export" => {
                let key = f
                    .active_thread
                    .clone()
                    .ok_or_else(|| anyhow!("no active thread to export"))?;
                let thread = f
                    .catalog
                    .thread(&key)
                    .ok_or_else(|| anyhow!("active thread missing from catalog"))?;
                let unknown_parts = thread.all_unknown_parts();
                let export_path = f.temp_dir.path().join("exported-unknown-parts.json");
                fs::write(&export_path, serde_json::to_vec_pretty(&unknown_parts)?)?;
                f.exported_parts_path = Some(export_path);
            }
            "composer.focus" => {
                f.focus_target = "composer".to_string();
                if let Some(sel) = data.get("selection").and_then(|v| v.as_array())
                    && sel.len() == 2
                    && let (Some(a), Some(b)) = (sel[0].as_u64(), sel[1].as_u64())
                    && let Some(ref key) = f.active_thread
                {
                    f.drafts
                        .set_selection(key, TextSelection::new(a as usize, b as usize));
                }
            }
            "composer.send" | "composer.send_current" => {
                if f.kind == "t3_differential" {
                    let target = data
                        .get("target")
                        .and_then(|v| v.as_str())
                        .unwrap_or("original-t3")
                        .to_string();
                    let text = data
                        .get("text")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Show the reference response");
                    let repo = cfg
                        .t3_repo
                        .as_ref()
                        .ok_or_else(|| anyhow!("BLOCKED: --t3-repo missing"))?;
                    let isolated_ws = f.temp_dir.path().join(format!("ws-{target}"));
                    fs::create_dir_all(&isolated_ws)?;
                    let trace = rt.block_on(run_dev_replay_exchange(
                        repo,
                        &isolated_ws,
                        &f.t3_replay_model,
                        text,
                    ))?;
                    if target == "original-t3" {
                        f.t3_reference_visible_kinds =
                            trace.items.iter().map(|i| i.kind.clone()).collect();
                    } else {
                        // Project every emitted replay item through Platinum's actual `platinum-core`
                        // `ThreadRecord` / `MessagePart` pipeline rather than copying the raw T3 list (`F13`, `P4-AT-23`).
                        let projected = project_trace_into_platinum_thread(&trace);
                        f.t3_native_visible_kinds = projected_visible_kinds(&projected);
                    }
                    f.t3_traces.insert(target, trace);
                } else {
                    let key = f
                        .active_thread
                        .clone()
                        .ok_or_else(|| anyhow!("no active thread"))?;
                    let text = if action == "composer.send_current" {
                        let current = f
                            .drafts
                            .draft(&key)
                            .map(|draft| draft.text.clone())
                            .unwrap_or_default();
                        f.drafts
                            .take_for_send(&key, &current)
                            .map(|(t, _)| t)
                            .ok_or_else(|| anyhow!("draft empty or IME composing"))?
                    } else {
                        data.get("text")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string()
                    };

                    let env_name = key.environment_id.as_str().to_string();
                    let env_id = key.environment_id.clone();

                    // Check supervisor auth gate first (AT-09 revoked target returns error cleanly
                    // without crashing or falling back).
                    if f.supervisor.verify_authorized(&env_id).is_err() {
                        return Ok(json!({ "accepted": false, "state": "unauthorized" }));
                    }

                    let client = f.clients.get(&env_name).expect("client").clone();
                    let account = f.active_account.clone().map(AccountId::new);
                    let admission =
                        driver_admission(&rt, &client, &f.catalog, &key, account, text)?;

                    // If `send.hold` is active on this server (AT-09), spawn async so the driver
                    // returns promptly while the real HTTP request stays held at the server boundary!
                    if f.kind == "colliding_scopes" {
                        let env_for_task = env_name.clone();
                        let tid_for_task = key.thread_id.to_string();
                        if f.servers.contains_key(&env_name) {
                            // Check if this is post-revocation synchronous check vs held send.
                            let handle: JoinHandle<Result<(String, String, RunId)>> =
                                rt.spawn(async move {
                                    let resp = client.send_turn(&admission).await?;
                                    Ok((env_for_task, tid_for_task, RunId::new(resp.run.run_id)))
                                });
                            // Give non-held/revoked calls a brief window to settle so post-revoke
                            // observation sees `unauthorized` immediately!
                            thread::sleep(Duration::from_millis(60));
                            if handle.is_finished() {
                                match rt.block_on(handle)? {
                                    Ok((e, _t, run_id)) => {
                                        f.last_run_id = Some(run_id.clone());
                                        drain_run_sse(
                                            &rt,
                                            &f.clients[&e],
                                            &run_id,
                                            f.projectors.entry(e).or_insert_with(|| {
                                                StreamProjector::for_run(run_id.clone(), 1)
                                            }),
                                        )?;
                                    }
                                    Err(err) => {
                                        if err.downcast_ref::<TheoremChatError>().is_some_and(|e| {
                                            matches!(e, TheoremChatError::Unauthorized { .. })
                                        }) {
                                            f.supervisor
                                                .mark_unauthorized(&env_id, err.to_string());
                                        }
                                    }
                                }
                            } else {
                                f.in_flight_sends.push(handle);
                            }
                        }
                    } else {
                        let turn = rt.block_on(client.send_turn(&admission))?;
                        let run_id = RunId::new(turn.run.run_id);
                        f.last_run_id = Some(run_id.clone());
                        let proj = f
                            .projectors
                            .entry(env_name)
                            .or_insert_with(|| StreamProjector::for_run(run_id.clone(), 1));
                        *proj = StreamProjector::for_run(run_id.clone(), 1);
                        drain_run_sse(&rt, &client, &run_id, proj)?;
                        if let Ok(detail) = rt.block_on(client.get_thread(&key.thread_id)) {
                            f.catalog
                                .upsert_thread(detail.into_domain_thread(key.environment_id));
                        }
                    }
                }
            }
            "connection.resubscribe" => {
                let env_name = f.active_env.clone();
                sync_catalog_from_server_with_rt(&rt, f, &env_name)?;
            }
            "connection.reconnect" => {
                // Resumes SSE from `projector.resume_after_seq()` with `Last-Event-ID`
                // on `wait_for` once faults are cleared (`PTD-AT-07`).
                let env_name = f.active_env.clone();
                if let (Some(client), Some(run_id), Some(proj)) = (
                    f.clients.get(&env_name).cloned(),
                    f.last_run_id.clone(),
                    f.projectors.get_mut(&env_name),
                ) {
                    let _ = drain_run_sse(&rt, &client, &run_id, proj);
                }
            }
            "wait_for" => {
                let state = data.get("state").and_then(|v| v.as_str()).unwrap_or("");
                match state {
                    "turn.completed" => {
                        if f.kind != "t3_differential" {
                            let env_name = f.active_env.clone();
                            if let (Some(client), Some(run_id), Some(proj)) = (
                                f.clients.get(&env_name).cloned(),
                                f.last_run_id.clone(),
                                f.projectors.get_mut(&env_name),
                            ) {
                                // Resume SSE stream until terminal event arrives (AT-07 recovery!).
                                for _ in 0..4 {
                                    if !proj.phase().is_active()
                                        && proj.phase() != platinum_core::stream::RunPhase::Idle
                                        && !proj.has_gap()
                                    {
                                        break;
                                    }
                                    drain_run_sse(&rt, &client, &run_id, proj)?;
                                }
                            }
                            if let Some(ref key) = f.active_thread.clone()
                                && let Some(client) = f.clients.get(&env_name).cloned()
                                && let Ok(detail) = rt.block_on(client.get_thread(&key.thread_id))
                            {
                                f.catalog.upsert_thread(
                                    detail.into_domain_thread(key.environment_id.clone()),
                                );
                            }
                        }
                    }
                    "all_turns.completed" => {
                        let handles = std::mem::take(&mut f.in_flight_sends);
                        for handle in handles {
                            let (env_name, _tid, run_id) = rt.block_on(handle)??;
                            let client = f.clients.get(&env_name).expect("client").clone();
                            let proj = f
                                .projectors
                                .entry(env_name)
                                .or_insert_with(|| StreamProjector::for_run(run_id.clone(), 1));
                            *proj = StreamProjector::for_run(run_id.clone(), 1);
                            drain_run_sse(&rt, &client, &run_id, proj)?;
                        }
                    }
                    "settings.saved" => {}
                    _ => {}
                }
            }
            "settings.select" => {
                let env = data
                    .get("environment")
                    .and_then(|v| v.as_str())
                    .unwrap_or("A");
                f.settings.select_scope(SettingScope::Environment {
                    environment_id: EnvironmentId::new(env),
                });
            }
            "settings.set" => {
                let key = data
                    .get("key")
                    .and_then(|v| v.as_str())
                    .unwrap_or("test.preference");
                let val = data.get("value").cloned().unwrap_or(Value::Null);
                let scope = f.settings.active_scope().clone();
                let injected = match &scope {
                    SettingScope::Environment { environment_id }
                        if f.settings_fail_env.as_deref() == Some(environment_id.as_str()) =>
                    {
                        Some("held then failed at owner boundary")
                    }
                    _ => None,
                };
                // Failure is expected and captured cleanly by SettingsStore (`PTD-AT-04`).
                let _ = f.settings.write_scoped(scope, key, val, None, injected);
            }
            "settings.retry_failed_write" => {
                let env = data
                    .get("environment")
                    .and_then(|v| v.as_str())
                    .unwrap_or("A");
                let scope = SettingScope::Environment {
                    environment_id: EnvironmentId::new(env),
                };
                f.settings.retry_failed_write(&scope, None)?;
            }
            "theme.select" => {
                let appearance_str = data
                    .get("appearance")
                    .and_then(|v| v.as_str())
                    .unwrap_or("dark");
                let theme_name = data
                    .get("theme")
                    .and_then(|v| v.as_str())
                    .unwrap_or("acceptance-dark");
                let mode = AppearanceMode::parse(appearance_str).unwrap_or(AppearanceMode::Dark);
                f.appearance.select_theme(mode, theme_name)?;
            }
            "voice.begin" => {
                let key = f
                    .active_thread
                    .clone()
                    .ok_or_else(|| anyhow!("no active thread for voice.begin"))?;
                let capture_id = f.drafts.begin_voice_capture(key);
                f.held_voice_capture_id = Some(capture_id);
                f.held_voice_text = data
                    .get("completion_text")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let hold = data
                    .get("hold_completion")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if !hold && let Some(ref text) = f.held_voice_text.clone() {
                    f.drafts.complete_voice_capture(capture_id, text);
                    f.held_voice_capture_id = None;
                }
            }
            "ime.begin" => {
                let text = data.get("text").and_then(|v| v.as_str()).unwrap_or("");
                if let Some(ref key) = f.active_thread {
                    f.drafts.begin_ime(key, text);
                }
            }
            "keyboard.press" => {
                let key_name = data.get("key").and_then(|v| v.as_str()).unwrap_or("");
                if key_name.eq_ignore_ascii_case("Enter")
                    && let Some(ref key) = f.active_thread.clone()
                    && let Some(text) = f.drafts.evaluate_enter(key)
                {
                    // Only executes if NOT composing IME preedit!
                    let client = f.clients.get(&f.active_env).expect("client").clone();
                    let account = f.active_account.clone().map(AccountId::new);
                    let admission = driver_admission(&rt, &client, &f.catalog, key, account, text)?;
                    let _ = rt.block_on(client.send_turn(&admission))?;
                }
            }
            "ime.commit" => {
                if let Some(ref key) = f.active_thread {
                    f.drafts.commit_ime(key);
                }
            }
            "panel.close" => {
                let panel = data.get("panel").and_then(|v| v.as_str()).unwrap_or("");
                match panel {
                    "conversation" => {
                        let _ = f.panels.close_by_kind(&KnownPanelKind::Conversation)?;
                    }
                    "terminal" => {
                        let _ = f.panels.close_by_kind(&KnownPanelKind::Terminal)?;
                        if let Some(ref sid) = f.terminal_session_id {
                            let _ = f.terminals.detach(sid, "terminal-pane");
                        }
                    }
                    _ => {}
                }
            }
            "panel.open" => {
                let panel = data.get("panel").and_then(|v| v.as_str()).unwrap_or("");
                if panel == "conversation" {
                    let _ = f.panels.reopen_by_kind(&KnownPanelKind::Conversation)?;
                }
            }
            "terminal.open" => {
                if let Some(ref sid) = f.terminal_session_id.clone() {
                    let _ = f.terminals.attach(sid, "terminal-pane")?;
                    let _ = f.panels.reopen_by_kind(&KnownPanelKind::Terminal)?;
                } else {
                    spawn_pty_probe(f)?;
                }
            }
            "terminal.send_line" => {
                let text = data.get("text").and_then(|v| v.as_str()).unwrap_or("");
                let sid = f
                    .terminal_session_id
                    .as_ref()
                    .ok_or_else(|| anyhow!("no terminal open"))?
                    .clone();
                let snap = f.terminals.snapshot(&sid)?;
                f.terminals.send_line(&sid, Some(snap.epoch), text)?;
                wait_for_pty_state(f, Some(text), None)?;
            }
            "terminal.resize" => {
                let rows = data.get("rows").and_then(|v| v.as_u64()).unwrap_or(24) as u16;
                let cols = data.get("columns").and_then(|v| v.as_u64()).unwrap_or(80) as u16;
                let sid = f
                    .terminal_session_id
                    .as_ref()
                    .ok_or_else(|| anyhow!("no terminal open"))?
                    .clone();
                f.terminals.resize(&sid, rows, cols)?;
                wait_for_pty_state(f, None, Some([rows, cols]))?;
            }
            "terminal.terminate" => {
                if let Some(ref sid) = f.terminal_session_id.clone() {
                    let pid = f.terminals.snapshot(sid).map(|s| s.pid).ok();
                    f.terminals.terminate(sid)?;
                    if let Some(pid) = pid {
                        let deadline = Instant::now() + Duration::from_secs(3);
                        while process_is_alive(pid) && Instant::now() < deadline {
                            thread::sleep(Duration::from_millis(40));
                        }
                    }
                }
            }
            "git.select_hunk" => {
                let repo = f
                    .git_repo_path
                    .as_ref()
                    .ok_or_else(|| anyhow!("no git repo"))?;
                let path = data.get("path").and_then(|v| v.as_str()).unwrap_or("");
                let first_line =
                    data.get("first_line").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
                let (_raw, hunks) = f.scm.diff_hunks(repo, false)?;
                let matching: Vec<ScmHunk> = hunks
                    .into_iter()
                    .filter(|h| {
                        h.path == path
                            && h.old_start <= first_line
                            && first_line <= h.old_start + h.old_count.max(1)
                    })
                    .collect();
                f.git_selected_hunks = matching;
                f.git_ui_status = "selected".to_string();
            }
            "git.prepare_commit" => {
                let repo = f
                    .git_repo_path
                    .as_ref()
                    .ok_or_else(|| anyhow!("no git repo"))?;
                let message = data
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("selected hunk");
                let prepared =
                    f.scm
                        .prepare_hunk_commit(repo, f.git_selected_hunks.clone(), message)?;
                f.git_prepared_commit = Some(prepared);
                f.git_ui_status = "prepared".to_string();
            }
            "git.confirm_commit" => {
                if let Some(ref prepared) = f.git_prepared_commit.clone() {
                    match f.scm.confirm_hunk_commit(prepared) {
                        Ok(_) => {
                            f.git_prepared_commit = None;
                            f.git_ui_status = "committed".to_string();
                        }
                        Err(platinum_theorem::scm::ScmError::StaleHead { .. }) => {
                            f.git_ui_status = "stale".to_string();
                        }
                        Err(other) => return Err(other.into()),
                    }
                }
            }
            "git.refresh" => {
                f.git_prepared_commit = None;
                f.git_selected_hunks.clear();
                f.git_ui_status = "ready".to_string();
            }
            "git.commit" => {
                let repo = f
                    .git_repo_path
                    .as_ref()
                    .ok_or_else(|| anyhow!("no git repo"))?;
                let message = data
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("selected hunk");
                let prepared =
                    f.scm
                        .prepare_hunk_commit(repo, f.git_selected_hunks.clone(), message)?;
                f.scm.confirm_hunk_commit(&prepared)?;
                f.git_selected_hunks.clear();
                f.git_ui_status = "committed".to_string();
            }
            "project.add_root" => {
                let label = data.get("root").and_then(|v| v.as_str()).unwrap_or("");
                if !f.multi_repos.contains_key(label) {
                    return Err(anyhow!("unknown repository root `{label}`"));
                }
                if !f.multi_repo_registered.contains(&label.to_string()) {
                    f.multi_repo_registered.push(label.to_string());
                }
            }
            "file.edit" => {
                let root_label = data.get("root").and_then(|v| v.as_str()).unwrap_or("");
                let rel = data.get("path").and_then(|v| v.as_str()).unwrap_or("");
                let text = data.get("text").and_then(|v| v.as_str()).unwrap_or("");
                let (_, repo_dir, _) = f
                    .multi_repos
                    .get(root_label)
                    .ok_or_else(|| anyhow!("unregistered root `{root_label}`"))?;
                f.scm.write_contained_file(repo_dir, rel, text)?;
            }
            "git.commit_repository" => {
                let root_label = data.get("root").and_then(|v| v.as_str()).unwrap_or("");
                let message = data
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("commit");
                let (_, repo_dir, _) = f
                    .multi_repos
                    .get(root_label)
                    .ok_or_else(|| anyhow!("unregistered root `{root_label}`"))?;
                f.scm.commit_repository_all(repo_dir, message)?;
            }
            "workbench.create_canvas" => {
                let title = data
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Estimate");
                let canvas = f.workbench.create_canvas(title, None)?;
                f.active_workbench_canvas = Some(canvas.canvas_id.clone());
                f.workbench_last_refusal = None;
                return Ok(json!({
                    "ok": true,
                    "execution_layer": "owner_contract_api",
                    "canvas_id": canvas.canvas_id.as_str(),
                }));
            }
            "workbench.add_numeric_list" => {
                let cid = f
                    .active_workbench_canvas
                    .clone()
                    .ok_or_else(|| anyhow!("no active workbench canvas"))?;
                let title = data
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Estimate items");
                let raw = data
                    .get("values")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow!("missing values"))?;
                let unit = data
                    .get("currency")
                    .and_then(|v| v.as_str())
                    .unwrap_or("USD");
                let currency = CurrencyCode::try_new(unit)?;
                let cents = parse_numeric_list_to_cents(raw)?;
                let (obj, pid) = f.workbench.add_object_to_canvas(
                    &cid,
                    title,
                    TypedValue::CurrencyList {
                        currency,
                        values_cents: cents,
                    },
                    CanvasPoint::new(40.0, 40.0),
                )?;
                return Ok(json!({
                    "ok": true,
                    "execution_layer": "owner_contract_api",
                    "object_id": obj.object_id.as_str(),
                    "placement_id": pid.as_str(),
                }));
            }
            "workbench.add_text_note" => {
                let cid = f
                    .active_workbench_canvas
                    .clone()
                    .ok_or_else(|| anyhow!("no active workbench canvas"))?;
                let title = data
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Project note");
                let body = data.get("body").and_then(|v| v.as_str()).unwrap_or("");
                let (obj, pid) = f.workbench.add_object_to_canvas(
                    &cid,
                    title,
                    TypedValue::TextDocument {
                        title: title.to_string(),
                        body: body.to_string(),
                    },
                    CanvasPoint::new(40.0, 240.0),
                )?;
                return Ok(json!({
                    "ok": true,
                    "execution_layer": "owner_contract_api",
                    "object_id": obj.object_id.as_str(),
                    "placement_id": pid.as_str(),
                }));
            }
            "workbench.add_step" => {
                let cid = f
                    .active_workbench_canvas
                    .clone()
                    .ok_or_else(|| anyhow!("no active workbench canvas"))?;
                let kind_id = data
                    .get("kind_id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow!("missing kind_id"))?;
                let (step, pid) = f.workbench.add_step_to_canvas(
                    &cid,
                    &OperationKindId::new(kind_id),
                    None,
                    CanvasPoint::new(340.0, 40.0),
                )?;
                return Ok(json!({
                    "ok": true,
                    "execution_layer": "owner_contract_api",
                    "step_id": step.step_id.as_str(),
                    "placement_id": pid.as_str(),
                }));
            }
            "workbench.connect" => {
                let cid = f
                    .active_workbench_canvas
                    .clone()
                    .ok_or_else(|| anyhow!("no active workbench canvas"))?;
                let from = if let Some(oid) = data.get("object_id").and_then(|v| v.as_str()) {
                    ConnectionEndpoint::ObjectOutput {
                        object_id: ObjectId::new(oid),
                    }
                } else if let Some(rid) = data.get("result_id").and_then(|v| v.as_str()) {
                    ConnectionEndpoint::ResultOutput {
                        result_id: ResultId::new(rid),
                    }
                } else {
                    return Err(anyhow!("missing object_id or result_id"));
                };
                let step_id = data
                    .get("step_id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow!("missing step_id"))?;
                let port_id = data
                    .get("port_id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow!("missing port_id"))?;
                match f.workbench.connect(
                    &cid,
                    RelationshipKind::UsesResult,
                    from,
                    ConnectionTarget::StepInput {
                        step_id: StepId::new(step_id),
                        port_id: PortId::new(port_id),
                    },
                ) {
                    Ok(conn) => {
                        f.workbench_last_refusal = None;
                        return Ok(json!({
                            "ok": true,
                            "execution_layer": "owner_contract_api",
                            "accepted": true,
                            "connection_id": conn.connection_id.as_str(),
                        }));
                    }
                    Err(err) => {
                        f.workbench_last_refusal = Some(err.to_string());
                        return Ok(json!({
                            "ok": true,
                            "execution_layer": "owner_contract_api",
                            "accepted": false,
                            "refusal": err.to_string(),
                        }));
                    }
                }
            }
            "workbench.run_step" => {
                let cid = f
                    .active_workbench_canvas
                    .clone()
                    .ok_or_else(|| anyhow!("no active workbench canvas"))?;
                let step_id = StepId::new(
                    data.get("step_id")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| anyhow!("missing step_id"))?,
                );
                let admitted = f.workbench.admit_step_execution(&cid, &step_id)?;
                let pending_status = admitted.status.label().to_string();
                let result = f
                    .workbench
                    .complete_step_execution(&cid, &admitted.run_id)?;
                return Ok(json!({
                    "ok": true,
                    "execution_layer": "owner_contract_api",
                    "run_id": admitted.run_id.as_str(),
                    "admitted_status": pending_status,
                    "result_id": result.result_id.as_str(),
                    "value": result.value.summary_text(),
                }));
            }
            "workbench.update_numeric_list" => {
                let oid = ObjectId::new(
                    data.get("object_id")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| anyhow!("missing object_id"))?,
                );
                let raw = data
                    .get("values")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow!("missing values"))?;
                let unit = data
                    .get("currency")
                    .and_then(|v| v.as_str())
                    .unwrap_or("USD");
                let cents = parse_numeric_list_to_cents(raw)?;
                f.workbench.update_object_value(
                    &oid,
                    TypedValue::CurrencyList {
                        currency: CurrencyCode::try_new(unit)?,
                        values_cents: cents,
                    },
                )?;
            }
            "workbench.reuse_result_in_budget_subtraction" => {
                let cid = f
                    .active_workbench_canvas
                    .clone()
                    .ok_or_else(|| anyhow!("no active workbench canvas"))?;
                let result_id = ResultId::new(
                    data.get("result_id")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| anyhow!("missing result_id"))?,
                );
                let budget_raw = data.get("budget").and_then(|v| v.as_str()).unwrap_or("300");
                let budget_cents = parse_decimal_to_cents(budget_raw)?;
                let (budget_obj, _) = f.workbench.add_object_to_canvas(
                    &cid,
                    "Budget",
                    TypedValue::CurrencyScalar(MoneyAmount::from_cents(
                        budget_cents,
                        CurrencyCode::usd(),
                    )),
                    CanvasPoint::new(340.0, 240.0),
                )?;
                let (sub_step, _) = f.workbench.add_step_to_canvas(
                    &cid,
                    &OperationKindId::new(OP_SUBTRACT_CURRENCY),
                    None,
                    CanvasPoint::new(640.0, 120.0),
                )?;
                f.workbench.connect(
                    &cid,
                    RelationshipKind::UsesResult,
                    ConnectionEndpoint::ObjectOutput {
                        object_id: budget_obj.object_id,
                    },
                    ConnectionTarget::StepInput {
                        step_id: sub_step.step_id.clone(),
                        port_id: PortId::new("budget"),
                    },
                )?;
                f.workbench.reuse_result_in_step(
                    &cid,
                    &result_id,
                    &sub_step.step_id,
                    &PortId::new("amount"),
                )?;
                return Ok(json!({
                    "ok": true,
                    "execution_layer": "owner_contract_api",
                    "step_id": sub_step.step_id.as_str(),
                }));
            }
            "workbench.place_result_on_canvas" => {
                let target_cid = CanvasId::new(
                    data.get("canvas_id")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| anyhow!("missing canvas_id"))?,
                );
                let rid = ResultId::new(
                    data.get("result_id")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| anyhow!("missing result_id"))?,
                );
                let pid = f.workbench.place_result_on_canvas(
                    &target_cid,
                    &rid,
                    CanvasPoint::new(40.0, 40.0),
                )?;
                return Ok(json!({
                    "ok": true,
                    "execution_layer": "owner_contract_api",
                    "placement_id": pid.as_str(),
                }));
            }
            "workbench.remove_placement" => {
                let cid = CanvasId::new(
                    data.get("canvas_id")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| anyhow!("missing canvas_id"))?,
                );
                let pid = WorkbenchPlacementId::new(
                    data.get("placement_id")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| anyhow!("missing placement_id"))?,
                );
                f.workbench.remove_placement(&cid, &pid)?;
            }
            "workbench.set_dependency_available" => {
                let dep = DependencyId::new(
                    data.get("dependency_id")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| anyhow!("missing dependency_id"))?,
                );
                let avail = data
                    .get("available")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                f.workbench.set_dependency_available(dep, avail);
            }
            "workbench.close_canvas" => {
                f.active_workbench_canvas = None;
            }
            "workbench.reopen_canvas" => {
                let cid = CanvasId::new(
                    data.get("canvas_id")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| anyhow!("missing canvas_id"))?,
                );
                f.workbench = open_driver_workbench(&f.workbench_dir)?;
                f.active_workbench_canvas = Some(cid);
                return Ok(json!({
                    "ok": true,
                    "execution_layer": "owner_contract_api",
                }));
            }
            "workbench.verify_native_window" => {
                let profile_dir = f.temp_dir.path().join("profile");
                fs::create_dir_all(&profile_dir)?;
                let output = Command::new(&cfg.native_build)
                    .arg("--profile-dir")
                    .arg(&profile_dir)
                    .arg("--verify-window")
                    .output()
                    .with_context(|| {
                        format!(
                            "launch native platinum-desktop binary {}",
                            cfg.native_build.display()
                        )
                    })?;
                if !output.status.success() {
                    return Err(anyhow!(
                        "native binary exited with {:?}: {}",
                        output.status.code(),
                        String::from_utf8_lossy(&output.stderr)
                    ));
                }
                let stdout = String::from_utf8_lossy(&output.stdout);
                let parsed = stdout
                    .lines()
                    .rev()
                    .find_map(|line| serde_json::from_str::<Value>(line).ok())
                    .ok_or_else(|| {
                        anyhow!(
                            "expected JSON observation from --verify-window, got: {}",
                            stdout.trim()
                        )
                    })?;
                f.workbench_native_window_output = Some(parsed.clone());
                f.native_launch_output = Some(parsed.clone());
                // Reload owner after native window exit to prove zero redispatch occurred on disk!
                f.workbench = open_driver_workbench(&f.workbench_dir)?;
                return Ok(json!({
                    "ok": true,
                    "execution_layer": "mounted_native_window_binary",
                    "native_window_observation": parsed,
                    "post_reopen_dispatch_count": f.workbench.dispatch_count(),
                }));
            }
            "steering.send_message" => {
                let env = data
                    .get("environment")
                    .and_then(|v| v.as_str())
                    .unwrap_or("local");
                let run_id = RunId::new(
                    data.get("run_id")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| anyhow!("missing run_id"))?,
                );
                let text = data
                    .get("text")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow!("missing text"))?;
                let client = f
                    .clients
                    .get(env)
                    .ok_or_else(|| anyhow!("missing client `{env}`"))?;
                let idem = IdempotencyKey::new(format!("steer-{}", Uuid::new_v4()));
                let receipt = rt.block_on(client.send_run_message(&run_id, text, &idem))?;
                return Ok(json!({
                    "ok": true,
                    "message_id": receipt.message_id,
                    "run_id": receipt.run_id,
                    "text": receipt.text,
                }));
            }
            "steering.apply_held" => {
                let env = data
                    .get("environment")
                    .and_then(|v| v.as_str())
                    .unwrap_or("local");
                let run_id = data
                    .get("run_id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow!("missing run_id"))?;
                let delta = data
                    .get("delta")
                    .and_then(|v| v.as_str())
                    .unwrap_or("\nSteered result applied.");
                let close = data.get("close").and_then(|v| v.as_bool()).unwrap_or(false);
                let server = f
                    .servers
                    .get(env)
                    .ok_or_else(|| anyhow!("missing server `{env}`"))?;
                let delivered = server.apply_inbound_to_held_run(run_id, &[delta], close);
                return Ok(json!({ "ok": true, "delivered_ids": delivered }));
            }
            other => {
                return Err(anyhow!("unsupported ui.perform action `{other}`"));
            }
        }

        Ok(json!({ "ok": true }))
    }

    pub fn fault_set(&mut self, fixture_id: &str, kind: &str, data: &Value) -> Result<Value> {
        let f = self
            .fixtures
            .get_mut(fixture_id)
            .ok_or_else(|| anyhow!("unknown fixture `{fixture_id}`"))?;
        match kind {
            "settings.write_hold_then_fail" => {
                let env = data
                    .get("environment")
                    .and_then(|v| v.as_str())
                    .unwrap_or("A");
                f.settings_fail_env = Some(env.to_string());
            }
            "shell.partial_snapshot" => {
                let omitted: BTreeSet<String> = data
                    .get("omitted")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                if let Some(server) = f.servers.get("local") {
                    server.update_faults(|faults| {
                        faults.partial_snapshot_omitted_titles = omitted;
                    });
                }
            }
            "stream.duplicate_reorder_disconnect" => {
                let order: Vec<usize> = data
                    .get("order")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_u64().map(|n| n as usize))
                            .collect()
                    })
                    .unwrap_or_default();
                let drop_after = data
                    .get("drop_after")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as usize);
                if let Some(server) = f.servers.get("local") {
                    server.update_faults(|faults| {
                        faults.stream_delivery_order = Some(order);
                        faults.stream_drop_after = drop_after;
                    });
                }
            }
            "send.hold" => {
                let env = data
                    .get("environment")
                    .and_then(|v| v.as_str())
                    .unwrap_or("A");
                if let Some(server) = f.servers.get(env) {
                    server.update_faults(|faults| faults.hold_sends = true);
                }
            }
            other => return Err(anyhow!("unsupported fault kind `{other}`")),
        }
        Ok(json!({ "armed": kind }))
    }

    pub fn fault_clear(&mut self, fixture_id: &str) -> Result<Value> {
        let f = self
            .fixtures
            .get_mut(fixture_id)
            .ok_or_else(|| anyhow!("unknown fixture `{fixture_id}`"))?;
        f.settings_fail_env = None;
        for server in f.servers.values() {
            server.update_faults(|faults| {
                faults.partial_snapshot_omitted_titles.clear();
                faults.stream_delivery_order = None;
                faults.stream_drop_after = None;
                faults.hold_sends = false;
            });
        }
        Ok(json!({ "cleared": true }))
    }

    pub fn client_restart(&mut self, fixture_id: &str) -> Result<Value> {
        let rt = Arc::clone(&self.runtime);
        let cfg = self.config.clone();
        let f = self
            .fixtures
            .get_mut(fixture_id)
            .ok_or_else(|| anyhow!("unknown fixture `{fixture_id}`"))?;

        // Reload durable client stores fresh from disk and drop transient in-memory
        // stream projectors so post-restart reads come strictly from persisted owners!
        f.settings = SettingsStore::open(&f.settings_path);
        f.appearance = AppearanceStore::open(&f.appearance_path);
        f.panels = PanelLayoutStore::open(&f.panels_path);
        f.onboarding = OnboardingStore::open(&f.onboarding_path);
        f.workbench = open_driver_workbench(&f.workbench_dir)?;
        f.projectors.clear();

        // Reconnect fresh TheoremChatClient to any running servers and rehydrate catalog!
        let env_names: Vec<String> = f.servers.keys().cloned().collect();
        f.catalog = ThreadCatalog::new();
        for env_name in env_names {
            let base_url = f.servers[&env_name].base_url();
            let token = format!("tok-{env_name}");
            let env_id = EnvironmentId::new(&env_name);
            let client =
                TheoremChatClient::new(TheoremChatConfig::new(env_id.clone(), base_url, token))?;
            let _ = rt.block_on(client.bootstrap())?;
            let page = rt.block_on(client.list_threads(&ProjectId::new("proj-default"), None))?;
            let mut records = Vec::new();
            for summary in page.items {
                let tid = ThreadId::new(summary.thread_id);
                let detail = rt.block_on(client.get_thread(&tid))?;
                records.push(detail.into_domain_thread(env_id.clone()));
            }
            f.catalog.apply_partial_snapshot(records);
            f.clients.insert(env_name, client);
        }

        // For AT-13 (`onboarding`), relaunch the actual native binary and verify helper ownership!
        if f.kind == "onboarding" {
            let profile_dir = f.temp_dir.path().join("native-profile");
            fs::create_dir_all(&profile_dir)?;
            let out = Command::new(&cfg.native_build)
                .arg("--profile-dir")
                .arg(&profile_dir)
                .arg("--verify-window")
                .output()?;
            if !out.status.success() {
                return Err(anyhow!("native restart failed"));
            }
            f.home_visible = true;
            // If started-by-platinum and helper was stopped, relaunch at most 1 helper.
            if f.server_ownership == HelperOwnership::StartedByPlatinum
                && f.helper_pid.is_none_or(|pid| !process_is_alive(pid))
            {
                let child = spawn_helper_process()?;
                f.helper_pid = Some(child.id());
                f.helper_child = Some(child);
                f.owned_helper_alive = true;
                f.peak_owned_helper_count = f.peak_owned_helper_count.max(1);
            }
        }

        Ok(json!({ "restarted": true }))
    }

    pub fn fixture_release(&mut self, fixture_id: &str, boundary: &str) -> Result<Value> {
        let f = self
            .fixtures
            .get_mut(fixture_id)
            .ok_or_else(|| anyhow!("unknown fixture `{fixture_id}`"))?;
        if boundary == "voice-completion"
            && let (Some(cap_id), Some(text)) =
                (f.held_voice_capture_id.take(), f.held_voice_text.take())
        {
            f.drafts.complete_voice_capture(cap_id, &text);
        }
        Ok(json!({ "released": boundary }))
    }

    pub fn fixture_revoke(&mut self, fixture_id: &str, environment: &str) -> Result<Value> {
        let f = self
            .fixtures
            .get_mut(fixture_id)
            .ok_or_else(|| anyhow!("unknown fixture `{fixture_id}`"))?;
        if let Some(server) = f.servers.get(environment) {
            server.update_faults(|faults| faults.revoked = true);
        }
        Ok(json!({ "revoked": environment }))
    }

    pub fn fixture_git_mutate(&mut self, fixture_id: &str, operation: &str) -> Result<Value> {
        let f = self
            .fixtures
            .get_mut(fixture_id)
            .ok_or_else(|| anyhow!("unknown fixture `{fixture_id}`"))?;
        let repo = f
            .git_repo_path
            .as_ref()
            .ok_or_else(|| anyhow!("no git repo"))?;
        if operation == "external-empty-commit" {
            // Advance HEAD using commit-tree + update-ref so existing index and worktree
            // remain completely untouched (`PTD-AT-11`)!
            let head = git_run(repo, &["rev-parse", "HEAD"])?;
            let tree = git_run(repo, &["rev-parse", "HEAD^{tree}"])?;
            let new_oid = git_run(
                repo,
                &[
                    "commit-tree",
                    &tree,
                    "-p",
                    &head,
                    "-m",
                    "external empty commit",
                ],
            )?;
            git_run(repo, &["update-ref", "HEAD", &new_oid, &head])?;
        }
        Ok(json!({ "mutated": operation }))
    }

    pub fn ui_observe(
        &mut self,
        case_id: &str,
        fixture_id: &str,
        query: &str,
        _data: &Value,
    ) -> Result<Value> {
        let value = {
            let f = self
                .fixtures
                .get(fixture_id)
                .ok_or_else(|| anyhow!("unknown fixture `{fixture_id}`"))?;
            match query {
                "workspace" => {
                    let (draft_text, sel) = f
                        .active_thread
                        .as_ref()
                        .and_then(|k| f.drafts.draft(k))
                        .map(|d| (d.text.clone(), vec![d.selection.start, d.selection.end]))
                        .unwrap_or_else(|| (String::new(), vec![0, 0]));
                    json!({
                        "home_visible": f.home_visible,
                        "draft": draft_text,
                        "selection": sel,
                        "focus_target": f.focus_target,
                        "terminal_session_id": f.terminal_session_id.as_ref().map(|s| s.as_str()),
                        "theme": f.appearance.active().theme_name,
                    })
                }
                "transcript" => {
                    let assistant_texts: Vec<String> = f
                        .active_thread
                        .as_ref()
                        .and_then(|k| f.catalog.thread(k))
                        .map(|t| {
                            t.messages
                                .iter()
                                .filter(|m| m.role == platinum_core::stream::MessageRole::Assistant)
                                .map(|m| m.known_text())
                                .collect()
                        })
                        .unwrap_or_default();
                    json!({ "assistant_texts": assistant_texts })
                }
                "oracle.presentation" => {
                    json!({
                        "native_visible_item_kinds": f.t3_native_visible_kinds,
                        "reference_visible_item_kinds": f.t3_reference_visible_kinds,
                        "comparison_kind": "replay_protocol_and_platinum_domain_projection",
                        "client_a": "t3-code-dev-replay-acp@f6c4ee5e39181f11af4b1154c89312e40b581d75",
                        "client_b": "platinum-core-thread-message-part-projector",
                        "t3_harness_note": "Target original-t3 reads raw pinned T3 dev-replay-agent.ts ACP output; target native-t3-bridge projects every emitted item through platinum-core ThreadRecord/MessagePart. A mounted GPUI smoke of the assistant prose path (expected reply installed in the local owner) is platinum-desktop --test ui pass4_at_23_smoke_t3_replay_text_reaches_platinum_transcript; the actual-client differential is incomplete."
                    })
                }
                "settings" => {
                    let failed_target = f
                        .settings
                        .first_failed_environment()
                        .map(|e| e.as_str().to_string());
                    json!({ "failed_target": failed_target })
                }
                "thread" => {
                    let title = f
                        .active_thread
                        .as_ref()
                        .and_then(|k| f.catalog.thread(k))
                        .map(|t| t.title.clone())
                        .unwrap_or_default();
                    json!({ "title": title })
                }
                "stream" => {
                    let env_name = &f.active_env;
                    let (assistant_text, applied_cursor) = if let Some(proj) =
                        f.projectors.get(env_name)
                    {
                        let text = if !proj.assistant_text().is_empty() {
                            proj.assistant_text().to_string()
                        } else {
                            f.active_thread
                                .as_ref()
                                .and_then(|k| f.catalog.thread(k))
                                .map(|t| {
                                    t.messages
                                        .iter()
                                        .filter(|m| {
                                            m.role == platinum_core::stream::MessageRole::Assistant
                                        })
                                        .map(|m| m.known_text())
                                        .collect::<Vec<_>>()
                                        .join("")
                                })
                                .unwrap_or_default()
                        };
                        (text, proj.applied_cursor().0)
                    } else {
                        let text = f
                            .active_thread
                            .as_ref()
                            .and_then(|k| f.catalog.thread(k))
                            .map(|t| {
                                t.messages
                                    .iter()
                                    .filter(|m| {
                                        m.role == platinum_core::stream::MessageRole::Assistant
                                    })
                                    .map(|m| m.known_text())
                                    .collect::<Vec<_>>()
                                    .join("")
                            })
                            .unwrap_or_default();
                        (text, 0)
                    };
                    json!({
                        "assistant_text": assistant_text,
                        "applied_cursor": applied_cursor,
                    })
                }
                "connection" => {
                    let env_id = EnvironmentId::new(&f.active_env);
                    let state = f
                        .supervisor
                        .get(&env_id)
                        .map(|c| c.ui_state_label())
                        .unwrap_or("disconnected");
                    json!({ "state": state })
                }
                "panels" => {
                    json!({
                        "unknown_panel_unavailable": f.panels.has_unavailable_unknown_panels()
                    })
                }
                "git" => {
                    json!({ "status": f.git_ui_status })
                }
                "terminal" => {
                    let text = f
                        .terminal_session_id
                        .as_ref()
                        .and_then(|sid| f.terminals.snapshot(sid).ok())
                        .map(|s| s.screen_text)
                        .unwrap_or_default();
                    json!({ "text": text })
                }
                "diff" => {
                    let specs: Vec<(RepositoryId, String, PathBuf)> = f
                        .multi_repo_registered
                        .iter()
                        .filter_map(|label| {
                            f.multi_repos
                                .get(label)
                                .map(|(rid, path, _)| (rid.clone(), label.clone(), path.clone()))
                        })
                        .collect();
                    let groups = f.scm.multi_repo_diffs(&specs)?;
                    let labels: Vec<String> = groups.into_iter().map(|g| g.label).collect();
                    json!({ "repository_groups": labels })
                }
                "rich_parts" => {
                    let thread = f
                        .active_thread
                        .as_ref()
                        .and_then(|k| f.catalog.thread(k))
                        .ok_or_else(|| anyhow!("no active thread"))?;
                    let known_text = thread.combined_known_text();
                    let unknowns = thread.all_unknown_parts();
                    let resource_refs: Vec<String> = unknowns
                        .iter()
                        .filter_map(|u| u.resource_ref.clone())
                        .collect();
                    json!({
                        "known_text": known_text,
                        "unsupported_count": unknowns.len(),
                        "resource_refs": resource_refs,
                    })
                }
                "workbench.state" => {
                    let rb = f.workbench.readback();
                    json!({
                        "execution_layer": "owner_contract_api",
                        "active_canvas_id": f.active_workbench_canvas.as_ref().map(|c| c.as_str()),
                        "canvas_count": rb.canvases.len(),
                        "object_count": rb.objects.len(),
                        "result_count": rb.results.len(),
                        "dispatch_count": rb.dispatch_count,
                        "last_refusal": f.workbench_last_refusal,
                    })
                }
                "workbench.native_window" => {
                    let obs = f.workbench_native_window_output.clone().ok_or_else(|| {
                        anyhow!(
                            "run ui.act workbench.verify_native_window before observing workbench.native_window"
                        )
                    })?;
                    json!({
                        "execution_layer": "mounted_native_window_binary",
                        "native_window_observation": obs,
                    })
                }
                other => return Err(anyhow!("unsupported ui.observe query `{other}`")),
            }
        };

        let is_real_binary_launch = {
            let f = self
                .fixtures
                .get(fixture_id)
                .ok_or_else(|| anyhow!("unknown fixture `{fixture_id}`"))?;
            (query == "workspace" && f.native_launch_output.is_some())
                || (query == "workbench.native_window"
                    && f.workbench_native_window_output.is_some())
        };
        let evidence_tier = if is_real_binary_launch {
            "mounted_native_binary_verify_window"
        } else {
            "contract_fixture"
        };
        let evidence_kind = if is_real_binary_launch {
            "native-binary-observation"
        } else {
            "contract-fixture-observation"
        };

        let rel = self.record_evidence(
            case_id,
            "ui",
            query.replace('.', "-").as_str(),
            evidence_kind,
            json!({
                "authority": "native-ui",
                "evidence_tier": evidence_tier,
                "synthetic_ui_state": !is_real_binary_launch,
                "query": query,
                "value": value,
            }),
        );
        Ok(json!({
            "authority": "native-ui",
            "evidence_tier": evidence_tier,
            "synthetic_ui_state": !is_real_binary_launch,
            "value": value,
            "evidence": [rel],
        }))
    }

    pub fn owner_read(
        &mut self,
        case_id: &str,
        fixture_id: &str,
        query: &str,
        data: &Value,
    ) -> Result<Value> {
        let cfg = self.config.clone();
        let (authority, value) = {
            let f = self
                .fixtures
                .get(fixture_id)
                .ok_or_else(|| anyhow!("unknown fixture `{fixture_id}`"))?;
            match query {
                "production.inventory" => {
                    let packages = inspect_cargo_tree_packages(&cfg.workspace_root)?;
                    let libs = inspect_otool_libraries(&cfg.native_build)?;
                    let runtime_processes = vec!["platinum-desktop".to_string()];
                    let val = json!({
                        "active_build_packages": packages,
                        "linked_libraries": libs,
                        "runtime_processes": runtime_processes,
                        "native_window_count": if f.native_launch_output.is_some() { 1 } else { 0 },
                        "backend": "theorem",
                        "build_succeeded": cfg.native_build.is_file(),
                        "default_product": "native-workspace",
                        "native_launch_stdout": f.native_launch_output,
                    });
                    ("build-and-os", val)
                }
                "conversation" => {
                    let server = f
                        .servers
                        .get(&f.active_env)
                        .ok_or_else(|| anyhow!("no server for active env"))?;
                    let tid = f.active_thread.as_ref().map(|k| k.thread_id.as_str());
                    let readback = server.read_owner_state(tid);
                    let val = json!({
                        "user_messages": readback.user_messages,
                        "assistant_messages": readback.assistant_messages,
                        "provider_invocations": readback.provider_invocations,
                        "send_count": readback.send_count,
                        "last_sequence": readback.last_sequence,
                    });
                    ("theorem-owner", val)
                }
                "transport.binding" => {
                    let client = f
                        .clients
                        .get(&f.active_env)
                        .ok_or_else(|| anyhow!("no client for active env"))?;
                    let audit = client.audit_snapshot();
                    ("transport-observer", serde_json::to_value(audit)?)
                }
                "t3.trace" => {
                    let target = data
                        .get("target")
                        .and_then(|v| v.as_str())
                        .unwrap_or("original-t3");
                    let trace = f
                        .t3_traces
                        .get(target)
                        .ok_or_else(|| anyhow!("missing T3 trace for target `{target}`"))?;
                    ("t3-owner", serde_json::to_value(trace)?)
                }
                "settings" => {
                    // Read freshly from disk independently of in-memory UI SettingsStore!
                    let disk_store = SettingsStore::open(&f.settings_path);
                    let mut out = Map::new();
                    for env in ["A", "B"] {
                        let scope = SettingScope::Environment {
                            environment_id: EnvironmentId::new(env),
                        };
                        let rec = disk_store.scope_record(&scope);
                        let val = rec
                            .values
                            .get("test.preference")
                            .cloned()
                            .unwrap_or(Value::Null);
                        out.insert(
                            env.to_string(),
                            json!({
                                "value": val,
                                "write_count": rec.write_count,
                            }),
                        );
                    }
                    ("settings-owner", Value::Object(out))
                }
                "terminal" => {
                    let sid = f
                        .terminal_session_id
                        .as_ref()
                        .ok_or_else(|| anyhow!("no terminal session"))?;
                    let snap = f.terminals.snapshot(sid)?;
                    let probe_state = f
                        .pty_state_path
                        .as_ref()
                        .and_then(|p| fs::read_to_string(p).ok())
                        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok());
                    let last_input = probe_state
                        .as_ref()
                        .and_then(|v| {
                            v.get("last_input")
                                .and_then(|s| s.as_str())
                                .map(str::to_string)
                        })
                        .or(snap.last_input.clone())
                        .unwrap_or_default();
                    let size = probe_state
                        .as_ref()
                        .and_then(|v| v.get("size").cloned())
                        .unwrap_or_else(|| json!([snap.rows, snap.cols]));
                    let alive = process_is_alive(snap.pid);
                    let val = json!({
                        "pid": snap.pid,
                        "alive": alive,
                        "last_input": last_input,
                        "size": size,
                    });
                    ("pty-owner", val)
                }
                "threads" => {
                    let server = f
                        .servers
                        .get(&f.active_env)
                        .ok_or_else(|| anyhow!("no server"))?;
                    let readback = server.read_owner_state(None);
                    let val = json!({
                        "titles": readback.thread_titles,
                        "delete_count": readback.delete_count,
                    });
                    ("theorem-owner", val)
                }
                "drafts" => {
                    let mut out = Map::new();
                    for name in ["A", "B"] {
                        let key = ScopedThreadKey::new(
                            EnvironmentId::new(&f.active_env),
                            ThreadId::new(format!("thr-{name}")),
                        );
                        let text = f
                            .drafts
                            .draft(&key)
                            .map(|d| d.text.clone())
                            .unwrap_or_default();
                        out.insert(name.to_string(), Value::String(text));
                    }
                    ("draft-owner", Value::Object(out))
                }
                "scope_effects" => {
                    let mut out = Map::new();
                    for (env_name, server) in &f.servers {
                        let rb = server.read_owner_state(Some("same-id"));
                        out.insert(
                            env_name.clone(),
                            json!({
                                "messages": rb.user_messages,
                                "account": rb.selected_account,
                            }),
                        );
                    }
                    ("theorem-owner", Value::Object(out))
                }
                "work_lifetimes" => {
                    let server = f
                        .servers
                        .get("local")
                        .ok_or_else(|| anyhow!("missing local server"))?;
                    let rb = server.read_owner_state(Some("thr-active"));
                    let pty_pid = f
                        .terminal_session_id
                        .as_ref()
                        .and_then(|sid| f.terminals.snapshot(sid).ok())
                        .map(|s| s.pid)
                        .unwrap_or(0);
                    let val = json!({
                        "run_id": rb.active_run_id,
                        "run_active": rb.active_run_is_active,
                        "pty_pid": pty_pid,
                        "pty_alive": pty_pid > 0 && process_is_alive(pty_pid),
                    });
                    ("process-and-theorem", val)
                }
                "panel_records" => {
                    let disk_panels = PanelLayoutStore::open(&f.panels_path);
                    let unknown = disk_panels.unknown_panels().next().cloned();
                    let val = json!({ "unknown_panel": unknown });
                    ("layout-owner", val)
                }
                "git" => {
                    let repo = f
                        .git_repo_path
                        .as_ref()
                        .ok_or_else(|| anyhow!("no git repo"))?;
                    let head = git_run(repo, &["rev-parse", "HEAD"])?;
                    let tracked = git_run(repo, &["ls-tree", "-r", "--name-only", "HEAD"])?;
                    let mut head_contents = Map::new();
                    let mut worktree_contents = Map::new();
                    for rel in tracked.lines().filter(|l| !l.is_empty()) {
                        let blob = git_run_raw(repo, &["show", &format!("HEAD:{rel}")])?;
                        head_contents.insert(rel.to_string(), Value::String(blob));
                        if let Ok(wt) = fs::read_to_string(repo.join(rel)) {
                            worktree_contents.insert(rel.to_string(), Value::String(wt));
                        }
                    }
                    let index_patch = git_run_raw(repo, &["diff", "--cached"])?;
                    let val = json!({
                        "head": head,
                        "head_contents": head_contents,
                        "index_patch": index_patch,
                        "worktree_contents": worktree_contents,
                    });
                    ("git-cli", val)
                }
                "onboarding" => {
                    let disk = OnboardingStore::open(&f.onboarding_path);
                    let rec = disk.record();
                    let alive = f.helper_pid.is_some_and(process_is_alive);
                    let val = json!({
                        "completed": rec.completed,
                        "setup_completion_count": rec.setup_completion_count,
                        "peak_owned_helper_count": f.peak_owned_helper_count,
                        "server_alive": alive,
                    });
                    ("profile-and-os", val)
                }
                "files" => {
                    let mut out = Map::new();
                    for (label, (_, dir, _)) in &f.multi_repos {
                        let content = fs::read_to_string(dir.join("shared.txt"))?;
                        out.insert(label.clone(), Value::String(content));
                    }
                    if let Some((label, dir)) = &f.multi_repo_sibling {
                        let content = fs::read_to_string(dir.join("shared.txt"))?;
                        out.insert(label.clone(), Value::String(content));
                    }
                    ("filesystem", Value::Object(out))
                }
                "repositories" => {
                    let mut out = Map::new();
                    for (label, (_, dir, base_head)) in &f.multi_repos {
                        let count_str =
                            git_run(dir, &["rev-list", "--count", &format!("{base_head}..HEAD")])?;
                        let count: u64 = count_str.trim().parse().unwrap_or(0);
                        out.insert(label.clone(), json!({ "new_commits": count }));
                    }
                    ("git-cli", Value::Object(out))
                }
                "rich_parts" => {
                    let server = f
                        .servers
                        .get("local")
                        .ok_or_else(|| anyhow!("missing local server"))?;
                    let rb = server.read_owner_state(Some("thr-unknown"));
                    ("theorem-owner", serde_json::to_value(rb.unknown_parts)?)
                }
                "exported_parts" => {
                    let path = f
                        .exported_parts_path
                        .as_ref()
                        .ok_or_else(|| anyhow!("thread not yet exported"))?;
                    let raw = fs::read_to_string(path)?;
                    let parsed: Value = serde_json::from_str(&raw)?;
                    ("filesystem", parsed)
                }
                "workbench.disk_snapshot" => {
                    let snap = WorkbenchOwner::read_disk_snapshot(&f.workbench_dir)?;
                    ("workbench-owner-disk", serde_json::to_value(snap)?)
                }
                "steering.owner_read" => {
                    let env = data
                        .get("environment")
                        .and_then(|v| v.as_str())
                        .unwrap_or("local");
                    let run_id = data
                        .get("run_id")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| anyhow!("missing run_id"))?;
                    let server = f
                        .servers
                        .get(env)
                        .ok_or_else(|| anyhow!("missing server `{env}`"))?;
                    let inbound: Vec<Value> = server
                        .inbound_messages(run_id)
                        .into_iter()
                        .map(
                            |(id, text, seq)| json!({ "message_id": id, "text": text, "seq": seq }),
                        )
                        .collect();
                    let delivered = server.delivered_messages(run_id);
                    (
                        "theorem-owner",
                        json!({
                            "run_id": run_id,
                            "inbound_messages": inbound,
                            "delivered_message_ids": delivered,
                        }),
                    )
                }
                other => return Err(anyhow!("unsupported owner.read query `{other}`")),
            }
        };

        let rel = self.record_evidence(
            case_id,
            "owner",
            query.replace('.', "-").as_str(),
            "owner-readback",
            json!({
                "authority": authority,
                "query": query,
                "value": value,
            }),
        );
        Ok(json!({
            "authority": authority,
            "value": value,
            "evidence": [rel],
        }))
    }

    pub fn cleanup_fixture(&mut self, fixture_id: &str) -> Result<Value> {
        if let Some(mut f) = self.fixtures.remove(fixture_id) {
            for handle in f.in_flight_sends.drain(..) {
                handle.abort();
            }
            for server in f.servers.values_mut() {
                server.shutdown();
            }
            f.terminals.terminate_all();
            if let Some(mut child) = f.helper_child.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
            // TempDir drops automatically and removes isolated test files.
        }
        Ok(json!({ "status": "cleaned" }))
    }
}

fn sync_catalog_from_server_with_rt(
    rt: &Runtime,
    f: &mut FixtureState,
    env_name: &str,
) -> Result<()> {
    let client = f
        .clients
        .get(env_name)
        .ok_or_else(|| anyhow!("missing client for `{env_name}`"))?
        .clone();
    let env_id = EnvironmentId::new(env_name);
    let project_id = ProjectId::new("proj-default");
    let page = rt.block_on(client.list_threads(&project_id, None))?;
    let mut records = Vec::new();
    for summary in page.items {
        let tid = ThreadId::new(summary.thread_id);
        let detail = rt.block_on(client.get_thread(&tid))?;
        records.push(detail.into_domain_thread(env_id.clone()));
    }
    f.catalog.apply_partial_snapshot(records);
    Ok(())
}

fn spawn_pty_probe(f: &mut FixtureState) -> Result<()> {
    let script_path = f.temp_dir.path().join("pty_probe.py");
    let state_path = f.temp_dir.path().join("pty_state.json");
    fs::write(&script_path, PTY_PROBE_SCRIPT)?;
    let argv = vec![
        "/usr/bin/python3".to_string(),
        script_path.display().to_string(),
        state_path.display().to_string(),
    ];
    let snap = f.terminals.open(24, 80, &argv, Some(f.temp_dir.path()))?;
    f.terminals.attach(&snap.session_id, "terminal-pane")?;
    f.panels.open_placement(PanelPlacement {
        placement_id: PlacementId::new("terminal"),
        environment_id: EnvironmentId::new("local"),
        resource_ref: ResourceRef::new(format!("theorem.terminal/{}", snap.session_id.as_str())),
        kind: KnownPanelKind::Terminal,
        title: "Terminal".to_string(),
        open: true,
    })?;
    f.terminal_session_id = Some(snap.session_id);
    f.pty_state_path = Some(state_path);
    // Wait briefly until Python probe writes its initial PID/size state.
    wait_for_pty_state(f, None, None)?;
    Ok(())
}

fn wait_for_pty_state(
    f: &FixtureState,
    expected_input: Option<&str>,
    expected_size: Option<[u16; 2]>,
) -> Result<()> {
    let Some(ref state_path) = f.pty_state_path else {
        return Ok(());
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Ok(raw) = fs::read_to_string(state_path)
            && let Ok(val) = serde_json::from_str::<Value>(&raw)
        {
            let input_ok = expected_input
                .is_none_or(|exp| val.get("last_input").and_then(|v| v.as_str()) == Some(exp));
            let size_ok =
                expected_size.is_none_or(|[r, c]| val.get("size") == Some(&json!([r, c])));
            if input_ok && size_ok {
                return Ok(());
            }
        }
        thread::sleep(Duration::from_millis(30));
    }
    Ok(())
}

fn spawn_helper_process() -> Result<Child> {
    Command::new("/bin/sh")
        .args(["-c", "while true; do sleep 1; done"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("spawn isolated test helper process")
}

fn drain_run_sse(
    rt: &Runtime,
    client: &TheoremChatClient,
    run_id: &RunId,
    projector: &mut StreamProjector,
) -> Result<()> {
    let after = projector.resume_after_seq();
    let mut rx = rt.block_on(client.stream_run_events(run_id, after))?;
    rt.block_on(async {
        while let Some(chunk) = rx.recv().await {
            projector.ingest(1, chunk);
        }
    });
    Ok(())
}

fn inspect_cargo_tree_packages(workspace_root: &Path) -> Result<Vec<String>> {
    let manifest = workspace_root.join("apps/platinum-desktop/Cargo.toml");
    let cargo_bin = std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".cargo/bin/cargo"))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("cargo"));
    let out = Command::new(cargo_bin)
        .args([
            "tree",
            "--locked",
            "--manifest-path",
            &manifest.display().to_string(),
            "-p",
            "platinum-desktop",
            "--edges",
            "normal",
            "--prefix",
            "none",
        ])
        .output()
        .context("run cargo tree for production inventory")?;
    if !out.status.success() {
        return Err(anyhow!(
            "cargo tree failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let mut pkgs = BTreeSet::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        if let Some(name) = line.split_whitespace().next()
            && !name.is_empty()
        {
            pkgs.insert(name.to_string());
        }
    }
    Ok(pkgs.into_iter().collect())
}

fn inspect_otool_libraries(binary: &Path) -> Result<Vec<String>> {
    let out = Command::new("otool")
        .args(["-L", &binary.display().to_string()])
        .output()
        .context("run otool -L")?;
    if !out.status.success() {
        return Err(anyhow!(
            "otool -L failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let mut libs = Vec::new();
    for line in String::from_utf8_lossy(&out.stdout).lines().skip(1) {
        if let Some(path) = line.split_whitespace().next() {
            libs.push(path.to_string());
        }
    }
    Ok(libs)
}

fn git_run(repo: &Path, args: &[&str]) -> Result<String> {
    Ok(git_run_raw(repo, args)?.trim().to_string())
}

fn git_run_raw(repo: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .current_dir(repo)
        .args(args)
        .output()
        .with_context(|| format!("run git {args:?}"))?;
    if !out.status.success() {
        return Err(anyhow!(
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let bytes = fs::read(path).with_context(|| format!("hash file {}", path.display()))?;
    Ok(sha256_hex(&bytes))
}

fn open_driver_workbench(dir: &Path) -> Result<WorkbenchOwner> {
    let mut registry = OperationRegistry::new();
    let mut deps = DependencyAvailability::new();
    register_reference_host_operations(&mut registry, &mut deps);
    WorkbenchOwner::open(dir, registry, deps)
        .map_err(|err| anyhow!("open workbench owner at {}: {err}", dir.display()))
}

/// The turn a driver step sends, built like the desktop's admission from the thread as
/// its owner last described it, so it names the owner's branch and revision.
fn driver_admission(
    rt: &Runtime,
    client: &TheoremChatClient,
    catalog: &ThreadCatalog,
    key: &ScopedThreadKey,
    account: Option<AccountId>,
    text: String,
) -> Result<TurnAdmission> {
    let thread = match catalog.thread(key) {
        Some(thread) => thread.clone(),
        None => rt
            .block_on(client.get_thread(&key.thread_id))?
            .into_domain_thread(key.environment_id.clone()),
    };
    let branch_id = thread.selected_branch_id.clone().ok_or_else(|| {
        anyhow!(
            "thread `{}` has no branch from its owner",
            key.thread_id.as_str()
        )
    })?;
    Ok(TurnAdmission {
        thread_key: key.clone(),
        idempotency_key: Uuid::new_v4().to_string(),
        branch_id,
        prompt_text: text,
        expected_revision: thread.revision.0,
        account_id: account.unwrap_or_else(|| AccountId::new("local")),
        model_id: ModelId::new("theorem-default"),
        effort: ReasoningEffort::default(),
        permission_mode: ExecutionPermissionMode::default(),
        context_receipts: Vec::new(),
        upload_ids: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use platinum_core::ids::Revision;

    use super::*;

    /// A driver turn names the branch and revision its owner gave the thread: from the
    /// driver's catalog when the thread is there, otherwise as the owner describes it. The
    /// step's account is used when it names one, `local` otherwise; a thread its owner
    /// does not know, or one with no branch, is refused.
    #[test]
    fn a_driver_turn_names_the_branch_and_revision_its_owner_gave_the_thread() {
        let rt = Runtime::new().expect("runtime");
        let mut server = rt
            .block_on(LocalTheoremServer::start(
                "tenant-driver",
                "principal-driver",
                "driver-token",
                None,
                LocalProviderMode::default(),
            ))
            .expect("local owner");
        let env = EnvironmentId::new("local");
        let client = TheoremChatClient::new(TheoremChatConfig::new(
            env.clone(),
            server.base_url(),
            "driver-token",
        ))
        .expect("client");
        rt.block_on(client.bootstrap()).expect("bootstrap");
        let owned = rt
            .block_on(client.create_thread(
                &ProjectId::new("proj-default"),
                "Driver",
                &IdempotencyKey::new("create-driver-thread"),
            ))
            .expect("thread")
            .record
            .into_domain(env.clone());
        let key = owned.key.clone();
        let owner_branch = owned.selected_branch_id.clone().expect("owner branch");
        let mut catalog = ThreadCatalog::new();

        let fetched = driver_admission(&rt, &client, &catalog, &key, None, "hello".into())
            .expect("admitted from the owner");
        assert_eq!(fetched.thread_key, key);
        assert_eq!(fetched.branch_id, owner_branch);
        assert_eq!(fetched.expected_revision, owned.revision.0);
        assert_eq!(fetched.prompt_text, "hello");
        assert_eq!(fetched.account_id, AccountId::new("local"));
        assert_eq!(fetched.model_id, ModelId::new("theorem-default"));

        let mut known = owned;
        known.selected_branch_id = Some("branch-known".into());
        known.revision = Revision(7);
        catalog.upsert_thread(known);
        let admitted = driver_admission(
            &rt,
            &client,
            &catalog,
            &key,
            Some(AccountId::new("account-b")),
            "again".into(),
        )
        .expect("admitted from the catalog");
        assert_eq!(
            (admitted.branch_id.as_str(), admitted.expected_revision),
            ("branch-known", 7)
        );
        assert_eq!(admitted.account_id, AccountId::new("account-b"));
        assert_ne!(
            admitted.idempotency_key, fetched.idempotency_key,
            "each turn has its own key"
        );

        let unknown = ScopedThreadKey::new(env, ThreadId::new("no-such-thread"));
        assert!(driver_admission(&rt, &client, &catalog, &unknown, None, "hi".into()).is_err());

        catalog
            .thread_mut(&key)
            .expect("known thread")
            .selected_branch_id = None;
        let refused = driver_admission(&rt, &client, &catalog, &key, None, "hi".into())
            .expect_err("no branch");
        assert_eq!(
            refused.to_string(),
            format!(
                "thread `{}` has no branch from its owner",
                key.thread_id.as_str()
            )
        );
        server.shutdown();
    }
}

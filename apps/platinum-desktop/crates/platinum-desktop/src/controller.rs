use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow};
use gpui_graph_workbench::{
    CanvasId, CanvasLayoutResolver, CanvasPoint, ConnectionEndpoint, ConnectionRefusal,
    ConnectionTarget, CurrencyCode, DependencyAvailability, DependencyId, DesignProfile,
    ExecutionRefusal, MeasuredCanvasMetrics, MoneyAmount, ObjectId, OperationKindId,
    OperationRegistry, PlacementId as WorkbenchPlacementId, PortId, RelationshipKind, ResultId,
    RunId as WorkbenchRunId, SpaceId, StepId, TypedValue, WorkbenchContextMode, WorkbenchError,
    WorkbenchOwner,
    builtins::{OP_SUBTRACT_CURRENCY, register_reference_host_operations},
    types::{parse_decimal_to_cents, parse_numeric_list_to_cents},
};
use gpui_kit::{App, Context, Task, Window};
use platinum_core::appearance::{
    AppearanceConfig, AppearanceMode, AppearanceStore, DensityTier, SemanticTokenOverrides,
    ThemeImportOutcome, builtin_preset_for_side,
};
use platinum_core::connections::{
    ActiveRunAttachment, AdmissionRefused, SavedEnvironmentDescriptor, TurnAdmission,
    WorkspaceConnectionsStore,
};
use platinum_core::design::{
    ActivationAuthority, ActivationReceipt, ApplyReceipt, AuthorizedDesign, DesignRefusal,
    PreviewScope, dl,
};
use platinum_core::drafts::{
    DraftAttachment, DraftStore, ExecutionPermissionMode, QueuedPrompt, TextSelection,
    VoiceDeliveryOutcome,
};
use platinum_core::file_context::{
    AdmittedContextReceipt, AdmittedRoot, FileContextMode, FileLineRange, FileRootDomain, RootId,
};
use platinum_core::ids::{
    AccountId, EnvironmentId, IdempotencyKey, IntentScope, ModelId, PlacementId, PrincipalId,
    ProjectId, ProviderDriverId, RepositoryId, RequestId, ResourceRef, Revision, RunId,
    ScopedThreadKey, TenantId, TerminalSessionId, ThreadId,
};
use platinum_core::keybindings::{BindingContext, KeybindingStore};
use platinum_core::migration::{MigrationOutcome, migrate_legacy_preferences};
use platinum_core::notifications::{
    NotificationCategory, NotificationCenter, NotificationDispatch, NotificationEventKey,
    NotificationTarget,
};
use platinum_core::onboarding::{HelperOwnership, OnboardingStore};
use platinum_core::panels::{KnownPanelKind, PanelLayoutStore, PanelPlacement, UnknownPanelRecord};
use platinum_core::profile_file::QuarantinedFile;
use platinum_core::settings::{BulkWriteReport, FailedSettingWrite, SettingScope, SettingsStore};
use platinum_core::stream::{
    MessagePart, ProjectRecord, RepositoryRoot, RequestDeliveryState, RunPhase, RunSteeringRecord,
    StreamProjector, ThreadCatalog, ThreadFindMatch, ThreadLifecycleState, ThreadMessage,
    ThreadRecord, begin_steering_submission, has_in_flight_steering,
    reconcile_owner_steering_projection, reconcile_steering_failure,
    reconcile_steering_http_receipt, retry_steering_idempotency_key,
};
use platinum_core::topology::{
    FlyVmState, ObservationState, ResourceNodeId, ResourceOperationState, RouteKind,
    RouteVerification, RuntimeNode, RuntimeNodeKind, TopologyEdge, TopologyEdgeKind, TopologyGraph,
    TopologyLayoutStore, TopologyScope, TopologyViewMode, TransportRoute,
};
use platinum_theorem::auth::{
    AuthCancellationToken, AuthFlowState, AuthenticatedSession, CredentialStore, TheoremAuthClient,
};
use platinum_theorem::chat_client::{
    DecisionChoice, DecisionReceipt, EnvironmentSnapshot, TheoremChatClient, TheoremChatConfig,
    TheoremChatError, TransportAuditSnapshot, WireBootstrapResponse,
};
use platinum_theorem::cloud::{CloudResourceAdapter, UnavailableCloudAdapter};
use platinum_theorem::connection::{ConnectionSupervisor, EnvironmentConnection, TransportHealth};
use platinum_theorem::files::{
    ConflictResolution, DeleteMode, DocumentKey, FileContentKind, SaveReceipt, SearchOutcome,
    WorkspaceFileOwner,
};
use platinum_theorem::pattern_language::PatternLanguageClient;
use platinum_theorem::resources::TheoremResourcesClient;
use platinum_theorem::scm::{
    AnchoredReviewDraft, BranchInfo, PreparedFileCommit, PreparedHunkCommit, RepositoryDiffGroup,
    ReviewSide, ScmError, ScmHunk, ScmService, ScmStatus,
};
use platinum_theorem::terminal::{
    DEFAULT_PASTE_CHUNK_BYTES, TerminalRegistry, TerminalSessionSnapshot,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::actions::bind_keys_from_store;
use crate::icons::IconRegistry;
use crate::theme_bridge::apply_appearance_to_theme;

/// Which top-level center surface is active in the workbench.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActiveSurface {
    Home,
    Onboarding,
    Thread,
    Workbench,
    Devices,
    Settings,
    /// The Design Lab (SPEC-THEOREM-DESIGN-LAB-1.0 section 6).
    DesignLab,
}

/// Human-friendly display name for known setting keys (keeps raw storage keys
/// out of everyday recovery banners).
pub fn setting_display_name(key: &str) -> &str {
    match key {
        "composer.send_on_enter" => "Send on Enter",
        "threads.confirm_delete" => "Confirm Thread Delete",
        other => other,
    }
}

pub use platinum_core::drafts::ReasoningEffort;

/// Curated native theme presets exposed in Settings -> Appearance (`PTD-013`, `P4-02`).
pub type ThemePresetSpec = platinum_core::appearance::BuiltinThemePreset;

/// Canonical list of built-in Platinum Desktop themes backed by resolved semantic palettes.
pub fn builtin_theme_presets() -> Vec<ThemePresetSpec> {
    platinum_core::appearance::builtin_theme_presets()
}

/// Where a Pattern Language call goes: the Theorem environment, the server it is connected
/// to, and the connection generation (see [`DesktopController::pattern_language_destination`]).
/// Another environment becoming active, a connection to another server, a newer connect
/// attempt or a revoked session each make it a different destination, so an answer can be
/// checked against the destination it was asked of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatternLanguageDestination {
    pub environment_id: EnvironmentId,
    /// The environment's name, as shown in the Lab.
    pub label: String,
    pub base_url: String,
    generation: u64,
}

/// Live Theorem environment client & stream state.
pub struct EnvironmentClientEntry {
    pub environment_id: EnvironmentId,
    pub label: String,
    pub base_url: String,
    pub client: TheoremChatClient,
    pub resources: TheoremResourcesClient,
    pub active_streams: BTreeMap<RunId, StreamProjector>,
    pub available_models: Vec<ModelId>,
    pub selected_model: ModelId,
    /// True when the saved/selected model is no longer in the owner's advertised catalog (`P4-AT-20`).
    pub selected_model_unavailable: bool,
    /// Why the owner's model directory gave no usable choice, when it did not.
    pub catalog_notice: Option<String>,
    pub available_accounts: Vec<AccountId>,
    pub selected_account: AccountId,
    pub selected_provider: ProviderDriverId,
    pub reasoning_effort: ReasoningEffort,
}

/// Configuration for initializing [`DesktopController`].
#[derive(Debug, Clone)]
pub struct DesktopLaunchConfig {
    pub profile_dir: PathBuf,
    pub legacy_profile_dir: Option<PathBuf>,
    pub workspace_roots: Vec<PathBuf>,
}

/// Where a launch gets its Theorem connections.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchConnection {
    /// `--theorem-url` (with an optional `--token`) names the one server for this launch.
    CommandLine { url: String, token: Option<String> },
    /// A normal launch: reconnect the environments the profile saved (`F09`, `P4-AT-18`).
    Saved,
}

/// Observable summary of the live desktop UI state for inspection and tests.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkbenchObservation {
    pub active_surface: ActiveSurface,
    pub home_visible: bool,
    pub onboarding_completed: bool,
    pub setup_completion_count: u64,
    pub active_environment: Option<EnvironmentId>,
    pub active_project: Option<ProjectId>,
    pub active_thread: Option<ScopedThreadKey>,
    pub theme_mode: AppearanceMode,
    pub theme_name: String,
    pub font_size_px: f32,
    pub settings_scope: SettingScope,
    pub failed_setting_writes: Vec<FailedSettingWrite>,
    pub active_run_phase: Option<RunPhase>,
    pub active_terminal_id: Option<TerminalSessionId>,
    pub terminal_drawer_open: bool,
    pub diff_panel_open: bool,
    pub command_palette_open: bool,
    pub unknown_panel_count: usize,
    pub thread_count: usize,
    pub active_thread_message_count: usize,
    pub active_draft_text: String,
    pub active_draft_composing: bool,
    pub last_error: Option<String>,
    pub last_git_error: Option<String>,
    pub transport_audits: Vec<TransportAuditSnapshot>,
    pub active_workbench_canvas: Option<String>,
    pub workbench_canvas_count: usize,
    pub workbench_dispatch_count: u64,
    pub workbench_compact_mode: bool,
    pub workbench_steering_run_id: Option<String>,
}

/// Single-owner GPUI entity coordinating Platinum Desktop state, Theorem HTTP+SSE
/// streams, persistent OS PTY sessions, and multi-repository Git/review operations.
pub struct DesktopController {
    runtime: Arc<tokio::runtime::Runtime>,
    profile_dir: PathBuf,

    pub settings: SettingsStore,
    pub appearance: AppearanceStore,
    pub onboarding: OnboardingStore,
    pub drafts: DraftStore,
    pub panels: PanelLayoutStore,
    pub keybindings: KeybindingStore,
    pub notifications: NotificationCenter,
    pub files: WorkspaceFileOwner,
    pub active_file_root: Option<RootId>,
    pub active_document_key: Option<DocumentKey>,
    pub active_file_preview: Option<(DocumentKey, FileContentKind)>,
    pub expanded_file_dirs: BTreeSet<(RootId, String)>,
    pub files_show_hidden: bool,
    pub files_search_query: String,
    pub files_search_content_mode: bool,
    pub files_search_outcome: SearchOutcome,
    pub files_last_error: Option<String>,
    pub icons: IconRegistry,
    pub catalog: ThreadCatalog,
    pub supervisor: ConnectionSupervisor,
    pub migration_outcome: Option<MigrationOutcome>,

    pub auth_client: TheoremAuthClient,
    pub auth_state: AuthFlowState,
    active_auth_cancel: Option<AuthCancellationToken>,
    active_auth_attempt: Option<(EnvironmentId, String)>,
    pub authenticated_sessions: BTreeMap<EnvironmentId, AuthenticatedSession>,
    pub connections: WorkspaceConnectionsStore,
    /// Profile files that could not be read at launch, kept aside for diagnosis.
    pub profile_recoveries: Vec<QuarantinedFile>,
    pub connecting_environments: BTreeSet<EnvironmentId>,
    connect_request_gens: BTreeMap<EnvironmentId, u64>,
    git_refresh_gen: u64,

    pub environments: BTreeMap<EnvironmentId, EnvironmentClientEntry>,
    pub active_environment: Option<EnvironmentId>,
    pub active_project: Option<ProjectId>,
    pub active_thread: Option<ScopedThreadKey>,

    pub active_surface: ActiveSurface,
    pub sidebar_visible: bool,
    pub sidebar_search: String,
    pub show_archived: bool,
    pub show_settled: bool,
    pub pinned_projects: BTreeSet<ProjectId>,
    pub files_panel_open: bool,
    pub notifications_open: bool,
    pub thread_find_open: bool,
    pub thread_find_query: String,
    pub thread_find_match_ix: usize,
    pub thread_scroll_locked: bool,
    pub window_focused: bool,
    pub permission_mode_ceiling: ExecutionPermissionMode,
    pub terminal_drawer_open: bool,
    pub terminal_details_open: bool,
    pub terminal_processes_open: bool,
    pub terminal_search_open: bool,
    pub terminal_search_query: String,
    pub terminal_search_matches: Vec<String>,
    pub terminal_cwd_label: String,
    pub diff_panel_open: bool,
    pub diff_panel_expanded: bool,
    pub command_palette_open: bool,
    pub expanded_parts: BTreeSet<String>,

    pub topology: TopologyGraph,
    pub topology_layout: TopologyLayoutStore,
    pub topology_scope: TopologyScope,
    pub selected_resource_id: Option<ResourceNodeId>,
    pub selected_edge_id: Option<String>,
    pub topology_search: String,
    pub topology_show_technical: bool,
    pub cloud_adapter: Arc<dyn CloudResourceAdapter>,

    /// Standalone Graph Workbench owner (durable saved canvases, typed objects, and deterministic executions).
    pub workbench: WorkbenchOwner,
    pub active_workbench_canvas: Option<CanvasId>,
    pub workbench_context_mode: WorkbenchContextMode,
    pub workbench_compact_mode: bool,
    pub workbench_selected_placement: Option<WorkbenchPlacementId>,
    pub workbench_pending_connect_source: Option<ConnectionEndpoint>,
    pub workbench_last_connection_refusal: Option<ConnectionRefusal>,
    pub workbench_last_execution_refusal: Option<ExecutionRefusal>,
    pub workbench_pending_runs: BTreeMap<StepId, (CanvasId, WorkbenchRunId)>,
    /// When true, deterministic step executions pause after admitting `Pending` until
    /// explicitly completed via [`Self::complete_pending_workbench_run`] so tests can assert
    /// `Pending` vs `Completed` without timing races.
    pub workbench_hold_execution_phase: bool,
    /// Explicitly targeted active Theorem run for Graph Workbench steering (never silently retargeted).
    pub workbench_steering_target: Option<(ScopedThreadKey, RunId)>,
    /// Unsent steering drafts keyed by target thread so collapse/reopen and selection changes retain them.
    pub workbench_steering_drafts: BTreeMap<ScopedThreadKey, String>,
    pub workbench_steering_error: Option<String>,
    pub workbench_steering_in_flight: Option<String>,

    pub terminals: Arc<TerminalRegistry>,
    pub active_terminal: Option<TerminalSessionId>,
    pub terminal_placement: Option<PlacementId>,
    _terminal_poll_task: Option<Task<()>>,
    _active_stream_tasks: Vec<Task<()>>,

    pub scm: ScmService,
    pub workspace_repos: Vec<RepositoryRoot>,
    pub selected_repo_id: Option<RepositoryId>,
    pub repo_diffs: BTreeMap<RepositoryId, RepositoryDiffGroup>,
    pub repo_statuses: BTreeMap<RepositoryId, ScmStatus>,
    pub repo_branches: BTreeMap<RepositoryId, Vec<BranchInfo>>,
    pub selected_hunk_keys: BTreeSet<String>,
    pub selected_file_keys: BTreeSet<String>,
    pub prepared_commit: Option<PreparedHunkCommit>,
    pub commit_message: String,
    pub last_git_error: Option<String>,
    pub last_git_status: Option<String>,

    pub active_voice_capture_id: Option<u64>,
    pub last_error: Option<String>,
    pub last_notice: Option<String>,
    pub last_import_outcome: Option<ThemeImportOutcome>,
    pub last_bulk_report: Option<BulkWriteReport>,
    pub last_export_path: Option<PathBuf>,

    settings_fail_once_reason: Option<String>,
}

impl DesktopController {
    /// Load durable stores from `config.profile_dir` (running idempotent legacy
    /// migration if a legacy browser profile directory is provided).
    pub fn load(config: DesktopLaunchConfig) -> Result<Self> {
        Self::load_with_auth_client(config, TheoremAuthClient::with_macos_keychain())
    }

    /// Load durable stores with an explicit [`CredentialStore`] (used by tests to avoid
    /// modifying the host macOS login Keychain while exercising real token persistence/recovery).
    pub fn load_with_credentials(
        config: DesktopLaunchConfig,
        credentials: Arc<dyn CredentialStore>,
    ) -> Result<Self> {
        Self::load_with_auth_client(config, TheoremAuthClient::new(credentials))
    }

    fn load_with_auth_client(
        config: DesktopLaunchConfig,
        auth_client: TheoremAuthClient,
    ) -> Result<Self> {
        std::fs::create_dir_all(&config.profile_dir).with_context(|| {
            format!(
                "create platinum desktop profile dir {}",
                config.profile_dir.display()
            )
        })?;

        let migration_outcome = if let Some(ref legacy) = config.legacy_profile_dir {
            Some(migrate_legacy_preferences(legacy)?)
        } else {
            None
        };

        let settings = SettingsStore::open(config.profile_dir.join("settings.json"));
        let appearance = AppearanceStore::open(config.profile_dir.join("appearance.json"));
        let onboarding = OnboardingStore::open(config.profile_dir.join("onboarding.json"));
        let panels = PanelLayoutStore::open(config.profile_dir.join("panels.json"));
        let drafts = DraftStore::open(config.profile_dir.join("drafts.json"));
        let keybindings = KeybindingStore::open(config.profile_dir.join("keybindings.json"));
        let notifications = NotificationCenter::open(config.profile_dir.join("notifications.json"));
        let files = WorkspaceFileOwner::open(&config.profile_dir);
        let initial_file_root = files
            .catalog
            .active_roots()
            .first()
            .map(|r| r.root_id.clone());
        let topology_layout =
            TopologyLayoutStore::open(config.profile_dir.join("topology_layout.json"));
        let connections =
            WorkspaceConnectionsStore::open(config.profile_dir.join("connections.json"));
        let icons = IconRegistry::load_from_dir(config.profile_dir.join("icons"));
        let scm = ScmService::open(config.profile_dir.join("review_drafts.json"));
        let mut workbench_registry = OperationRegistry::new();
        let mut workbench_deps = DependencyAvailability::new();
        register_reference_host_operations(&mut workbench_registry, &mut workbench_deps);
        let workbench = WorkbenchOwner::open(
            config.profile_dir.join("workbench"),
            workbench_registry,
            workbench_deps,
        )
        .context("open graph workbench owner store")?;
        let profile_recoveries: Vec<QuarantinedFile> = [
            settings.quarantined(),
            appearance.quarantined(),
            appearance.design_library_quarantined(),
            onboarding.quarantined(),
            panels.quarantined(),
            drafts.quarantined(),
            keybindings.quarantined(),
            notifications.quarantined(),
            topology_layout.quarantined(),
            connections.quarantined(),
            scm.quarantined(),
        ]
        .into_iter()
        .flatten()
        .chain(files.quarantined())
        .cloned()
        .collect();

        let runtime = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .thread_name("platinum-io")
                .build()
                .context("start platinum desktop tokio runtime")?,
        );

        let mut controller = Self {
            runtime,
            profile_dir: config.profile_dir,
            settings,
            appearance,
            onboarding,
            drafts,
            panels,
            keybindings,
            notifications,
            files,
            active_file_root: initial_file_root,
            active_document_key: None,
            active_file_preview: None,
            expanded_file_dirs: BTreeSet::new(),
            files_show_hidden: false,
            files_search_query: String::new(),
            files_search_content_mode: false,
            files_search_outcome: SearchOutcome::default(),
            files_last_error: None,
            icons,
            catalog: ThreadCatalog::new(),
            supervisor: ConnectionSupervisor::new(),
            migration_outcome,
            auth_client,
            auth_state: AuthFlowState::Idle,
            active_auth_cancel: None,
            active_auth_attempt: None,
            authenticated_sessions: BTreeMap::new(),
            connections,
            profile_recoveries,
            connecting_environments: BTreeSet::new(),
            connect_request_gens: BTreeMap::new(),
            git_refresh_gen: 0,
            environments: BTreeMap::new(),
            active_environment: None,
            active_project: None,
            active_thread: None,
            active_surface: ActiveSurface::Home,
            sidebar_visible: true,
            sidebar_search: String::new(),
            show_archived: false,
            show_settled: false,
            pinned_projects: BTreeSet::new(),
            files_panel_open: false,
            notifications_open: false,
            thread_find_open: false,
            thread_find_query: String::new(),
            thread_find_match_ix: 0,
            thread_scroll_locked: false,
            window_focused: true,
            permission_mode_ceiling: ExecutionPermissionMode::FullAccess,
            terminal_drawer_open: false,
            terminal_details_open: false,
            terminal_processes_open: false,
            terminal_search_open: false,
            terminal_search_query: String::new(),
            terminal_search_matches: Vec::new(),
            terminal_cwd_label: "workspace".to_string(),
            diff_panel_open: false,
            diff_panel_expanded: false,
            command_palette_open: false,
            expanded_parts: BTreeSet::new(),
            topology: TopologyGraph::default(),
            topology_layout,
            topology_scope: TopologyScope::SupportingCurrentWork,
            selected_resource_id: None,
            selected_edge_id: None,
            topology_search: String::new(),
            topology_show_technical: false,
            cloud_adapter: Arc::new(UnavailableCloudAdapter),
            workbench,
            active_workbench_canvas: None,
            workbench_context_mode: WorkbenchContextMode::Plan,
            workbench_compact_mode: false,
            workbench_selected_placement: None,
            workbench_pending_connect_source: None,
            workbench_last_connection_refusal: None,
            workbench_last_execution_refusal: None,
            workbench_pending_runs: BTreeMap::new(),
            workbench_hold_execution_phase: false,
            workbench_steering_target: None,
            workbench_steering_drafts: BTreeMap::new(),
            workbench_steering_error: None,
            workbench_steering_in_flight: None,
            terminals: Arc::new(TerminalRegistry::new()),
            active_terminal: None,
            terminal_placement: None,
            _terminal_poll_task: None,
            _active_stream_tasks: Vec::new(),
            scm,
            workspace_repos: Vec::new(),
            selected_repo_id: None,
            repo_diffs: BTreeMap::new(),
            repo_statuses: BTreeMap::new(),
            repo_branches: BTreeMap::new(),
            selected_hunk_keys: BTreeSet::new(),
            selected_file_keys: BTreeSet::new(),
            prepared_commit: None,
            commit_message: String::new(),
            last_git_error: None,
            last_git_status: None,
            active_voice_capture_id: None,
            last_error: None,
            last_notice: None,
            last_import_outcome: None,
            last_bulk_report: None,
            last_export_path: None,
            settings_fail_once_reason: None,
        };

        if !config.workspace_roots.is_empty() {
            let _ = controller.register_workspace_paths(&config.workspace_roots);
        }
        controller.rebuild_live_topology();

        Ok(controller)
    }

    pub fn profile_dir(&self) -> &Path {
        &self.profile_dir
    }

    pub fn runtime_handle(&self) -> tokio::runtime::Handle {
        self.runtime.handle().clone()
    }

    pub fn toggle_command_palette(&mut self, cx: &mut Context<Self>) {
        self.command_palette_open = !self.command_palette_open;
        cx.notify();
    }

    pub fn toggle_part_expanded(&mut self, part_key: &str, cx: &mut Context<Self>) {
        if !self.expanded_parts.remove(part_key) {
            self.expanded_parts.insert(part_key.to_string());
        }
        cx.notify();
    }

    pub fn is_part_expanded(&self, part_key: &str) -> bool {
        self.expanded_parts.contains(part_key)
    }

    /// Persist non-secret descriptor for a connected environment (`F09`, `P4-AT-18`).
    fn persist_environment_descriptor(&mut self, env_id: &EnvironmentId) {
        if let Some(env) = self.environments.get(env_id) {
            let conn = self.supervisor.get(env_id);
            let (tenant, principal_id) = match conn.map(|c| &c.auth) {
                Some(platinum_theorem::connection::AuthState::Authenticated {
                    tenant_id,
                    principal_id,
                }) => (
                    Some(tenant_id.as_str().to_string()),
                    Some(principal_id.as_str().to_string()),
                ),
                _ => (None, None),
            };
            let saved = self
                .connections
                .upsert_environment(SavedEnvironmentDescriptor {
                    environment_id: env.environment_id.clone(),
                    label: env.label.clone(),
                    base_url: env.base_url.clone(),
                    selected_account: env.selected_account.clone(),
                    selected_model: env.selected_model.clone(),
                    tenant,
                    principal_id,
                });
            self.report_unsaved("it will not reconnect on the next launch", saved);
        }
    }

    fn persist_active_selection(&mut self) {
        let saved = self.connections.set_active_selection(
            self.active_environment.clone(),
            self.active_project.clone(),
            self.active_thread.clone(),
        );
        self.report_unsaved("the next launch may open another thread", saved);
    }

    /// Tell the user a workspace record was not saved, and what that costs them.
    fn report_unsaved(&mut self, consequence: &str, saved: std::io::Result<()>) {
        if let Err(err) = saved {
            self.last_error = Some(format!(
                "Platinum could not save its workspace record ({err}), so {consequence}. \
                 Make sure the profile folder is writable and the disk has space."
            ));
        }
    }

    /// Directly select a model by ID from the composer picker (`PTD-011`, `P4-AT-20`).
    pub fn select_active_model(&mut self, model: ModelId, cx: &mut Context<Self>) {
        if let Some(env_id) = self.active_environment.clone()
            && let Some(env) = self.environments.get_mut(&env_id)
        {
            env.selected_model_unavailable = !env.available_models.contains(&model);
            env.selected_model = model;
            self.persist_environment_descriptor(&env_id);
            cx.notify();
        }
    }

    /// Directly select reasoning effort (`Low` / `Medium` / `High`) from the picker.
    pub fn select_reasoning_effort(&mut self, effort: ReasoningEffort, cx: &mut Context<Self>) {
        if let Some(ref env_id) = self.active_environment
            && let Some(env) = self.environments.get_mut(env_id)
        {
            env.reasoning_effort = effort;
            cx.notify();
        }
    }

    /// Directly select an account by ID for the active environment (`PTD-014`).
    pub fn select_active_account(&mut self, account: AccountId, cx: &mut Context<Self>) {
        if let Some(env_id) = self.active_environment.clone()
            && let Some(env) = self.environments.get_mut(&env_id)
        {
            env.selected_account = account;
            self.persist_environment_descriptor(&env_id);
            cx.notify();
        }
    }

    /// Pin or unpin a project on Home.
    pub fn toggle_project_pinned(&mut self, project_id: &ProjectId, cx: &mut Context<Self>) {
        if !self.pinned_projects.remove(project_id) {
            self.pinned_projects.insert(project_id.clone());
        }
        cx.notify();
    }

    /// Cycle active model for the currently selected environment (`PTD-011`).
    pub fn cycle_active_model(&mut self, cx: &mut Context<Self>) {
        if let Some(ref env_id) = self.active_environment
            && let Some(env) = self.environments.get_mut(env_id)
            && !env.available_models.is_empty()
        {
            let cur_ix = env
                .available_models
                .iter()
                .position(|m| m == &env.selected_model)
                .unwrap_or(0);
            let next_ix = (cur_ix + 1) % env.available_models.len();
            env.selected_model = env.available_models[next_ix].clone();
            cx.notify();
        }
    }

    /// Cycle reasoning effort (`Low` -> `Medium` -> `High`) for active environment.
    pub fn cycle_reasoning_effort(&mut self, cx: &mut Context<Self>) {
        if let Some(ref env_id) = self.active_environment
            && let Some(env) = self.environments.get_mut(env_id)
        {
            env.reasoning_effort = env.reasoning_effort.next();
            cx.notify();
        }
    }

    /// Cycle active provider account for the selected environment (`PTD-014`).
    pub fn cycle_active_account(&mut self, cx: &mut Context<Self>) {
        if let Some(ref env_id) = self.active_environment
            && let Some(env) = self.environments.get_mut(env_id)
            && env.available_accounts.len() > 1
        {
            let cur_ix = env
                .available_accounts
                .iter()
                .position(|a| a == &env.selected_account)
                .unwrap_or(0);
            let next_ix = (cur_ix + 1) % env.available_accounts.len();
            env.selected_account = env.available_accounts[next_ix].clone();
            cx.notify();
        }
    }

    /// Apply a bootstrapped owner response & fetched threads cleanly to controller state (`F09`, `F10`, `P4-AT-18`, `P4-AT-20`).
    #[allow(clippy::too_many_arguments)]
    fn apply_bootstrap_result(
        &mut self,
        environment_id: EnvironmentId,
        label: String,
        base_url: String,
        token_str: String,
        client: TheoremChatClient,
        resources: TheoremResourcesClient,
        snapshot: EnvironmentSnapshot,
        restore_saved_selection: bool,
        cx: &mut Context<Self>,
    ) {
        let EnvironmentSnapshot {
            bootstrap: resp,
            catalog,
            threads: fetched_threads,
        } = snapshot;
        let tenant = TenantId::new(resp.tenant_id.clone());
        let principal = PrincipalId::new(resp.principal_id.clone());
        let default_account = AccountId::new(resp.principal_id.clone());
        let driver = ProviderDriverId::new("theorem");

        self.supervisor
            .mark_authenticated(&environment_id, tenant, principal);

        // The owner's model directory (`GET /api/chat/v1/models`, `P4-AT-20`). An outage or an
        // unconfigured default is a notice on the environment, not a failed connection.
        let (available_models, default_model, catalog_notice) = match catalog {
            Ok(catalog) => {
                let notice = catalog
                    .default_error
                    .as_ref()
                    .map(|notice| notice.message.clone());
                let default_model = catalog.default_ref.clone().map(ModelId::new);
                (catalog.model_ids(), default_model, notice)
            }
            Err(err) => (
                Vec::new(),
                None,
                Some(format!("The model directory is unavailable: {err}")),
            ),
        };
        // The owner has no account catalog: it acts as the bootstrap principal.
        let available_accounts = vec![default_account.clone()];

        let saved_desc = self
            .connections
            .state()
            .environments
            .get(&environment_id)
            .cloned();
        let prev_entry = self.environments.get(&environment_id);
        let preferred_model = prev_entry
            .map(|e| e.selected_model.clone())
            .or_else(|| saved_desc.as_ref().map(|d| d.selected_model.clone()));
        let (selected_model, selected_model_unavailable) = match preferred_model {
            Some(saved) => {
                let is_avail = available_models.contains(&saved);
                (saved, !is_avail)
            }
            None => match default_model.or_else(|| available_models.first().cloned()) {
                Some(model) => (model, false),
                None => (ModelId::new("unavailable"), true),
            },
        };
        let selected_account = prev_entry
            .map(|e| e.selected_account.clone())
            .or_else(|| saved_desc.as_ref().map(|d| d.selected_account.clone()))
            .filter(|a| available_accounts.contains(a))
            .unwrap_or(default_account);

        if !token_str.is_empty() {
            let _ = self
                .auth_client
                .save_raw_token(&environment_id, &selected_account, &token_str);
        }

        let entry = EnvironmentClientEntry {
            environment_id: environment_id.clone(),
            label,
            base_url,
            client,
            resources,
            active_streams: BTreeMap::new(),
            available_models,
            selected_model,
            selected_model_unavailable,
            catalog_notice,
            available_accounts,
            selected_account,
            selected_provider: driver,
            reasoning_effort: ReasoningEffort::Medium,
        };
        self.environments.insert(environment_id.clone(), entry);
        self.persist_environment_descriptor(&environment_id);

        if self.active_environment.is_none() {
            self.active_environment = Some(environment_id.clone());
            self.supervisor.select(&environment_id);
        }

        for project in &resp.projects.items {
            let pid = ProjectId::new(project.project_id.clone());
            self.catalog.upsert_project(ProjectRecord {
                project_id: pid.clone(),
                environment_id: environment_id.clone(),
                title: project.title.clone(),
                repositories: if environment_id.as_str() == "local" {
                    self.workspace_repos.clone()
                } else {
                    Vec::new()
                },
            });
            if self.active_project.is_none() {
                self.active_project = Some(pid);
            }
        }
        let owner_live_runs: Vec<(ScopedThreadKey, RunId)> = fetched_threads
            .iter()
            .filter_map(|thread| Some((thread.key.clone(), thread.active_run_id.clone()?)))
            .collect();
        if !fetched_threads.is_empty() {
            self.catalog.apply_partial_snapshot(fetched_threads);
        }

        // On normal startup recovery, restore the last selected project/thread by stable identity
        // if the user hasn't already navigated somewhere else (`P4-AT-18`).
        if restore_saved_selection {
            let saved_env = self.connections.state().active_environment.clone();
            let saved_proj = self.connections.state().active_project.clone();
            let saved_thr = self.connections.state().active_thread.clone();
            if saved_env.as_ref() == Some(&environment_id) {
                self.active_environment = Some(environment_id.clone());
                self.supervisor.select(&environment_id);
                if let Some(pid) = saved_proj
                    && self.catalog.project(&pid).is_some()
                {
                    self.active_project = Some(pid);
                }
            }
            if self.active_thread.is_none()
                && let Some(tk) = saved_thr
                && tk.environment_id == environment_id
                && self.catalog.thread(&tk).is_some()
            {
                self.active_thread = Some(tk.clone());
                self.drafts.set_active_thread(tk);
                self.active_surface = ActiveSurface::Thread;
            }
        }

        // Reconcile runs with their owner (`P4-AT-25`, R6). A thread follows the run its
        // owner reports live, saved or not; a thread the owner did not report live keeps its
        // saved attachment, which replays its run to the end. A thread whose last turn has
        // an unknown outcome waits for its retry instead: the owner answers the replayed
        // turn with that run, which resolves the turn and is followed from there.
        let mut runs_to_follow: BTreeMap<ScopedThreadKey, RunId> = self
            .connections
            .state()
            .active_runs
            .values()
            .filter(|a| a.thread_key.environment_id == environment_id)
            .map(|a| (a.thread_key.clone(), a.run_id.clone()))
            .collect();
        runs_to_follow.extend(
            owner_live_runs
                .into_iter()
                .filter(|(thread_key, _)| self.connections.pending_send(thread_key).is_none()),
        );
        for (thread_key, run_id) in runs_to_follow {
            self.reattach_active_run_async(thread_key, run_id, cx);
        }

        // Mark any persisted uncertain send admissions visibly so retry reuses the exact Idempotency-Key (`P4-AT-26`).
        let pending_keys: Vec<ScopedThreadKey> = self
            .connections
            .state()
            .pending_sends
            .values()
            .filter(|p| p.thread_key.environment_id == environment_id)
            .map(|p| p.thread_key.clone())
            .collect();
        for tk in pending_keys {
            if let Some(thread) = self.catalog.thread_mut(&tk) {
                thread.run_phase = RunPhase::UnknownOutcome;
            }
        }

        self.last_error = None;
        self.rebuild_live_topology();
        cx.notify();
    }

    /// Connect and bootstrap a Theorem environment asynchronously off the GPUI UI thread (`F11`, `P4-AT-21`).
    ///
    /// Stale completions from superseded connection attempts for the same `environment_id`
    /// are fenced by a monotonic generation counter so they cannot clobber newer state.
    pub fn connect_environment_async(
        &mut self,
        environment_id: EnvironmentId,
        label: impl Into<String>,
        base_url: impl Into<String>,
        bearer_token: Option<String>,
        restore_saved_selection: bool,
        cx: &mut Context<Self>,
    ) {
        let base_url = base_url.into();
        let label = label.into();
        let token_str = bearer_token.unwrap_or_default();
        let cfg =
            TheoremChatConfig::new(environment_id.clone(), base_url.clone(), token_str.clone());
        let Ok(client) = TheoremChatClient::new(cfg) else {
            self.last_error = Some(format!(
                "Failed to build HTTP client for `{}`.",
                environment_id.as_str()
            ));
            cx.notify();
            return;
        };
        let resources = TheoremResourcesClient::new(base_url.clone(), token_str.clone());

        self.supervisor.register(EnvironmentConnection::new(
            environment_id.clone(),
            label.clone(),
            base_url.clone(),
        ));
        let expected_gen = self.next_connect_generation(&environment_id);
        self.connecting_environments.insert(environment_id.clone());
        cx.notify();

        let (tx, rx) = std::sync::mpsc::channel();
        let env_bg = environment_id.clone();
        let client_bg = client.clone();
        self.runtime.spawn(async move {
            let _ = tx.send(client_bg.environment_snapshot(&env_bg).await);
        });

        let task = cx.spawn(async move |weak, cx| {
            let outcome = loop {
                match rx.try_recv() {
                    Ok(res) => break Some(res),
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => break None,
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        cx.background_executor()
                            .timer(Duration::from_millis(16))
                            .await;
                    }
                }
            };
            let _ = weak.update(cx, |ctrl, cx| {
                ctrl.connecting_environments.remove(&environment_id);
                if ctrl.connect_request_gens.get(&environment_id).copied() != Some(expected_gen) {
                    // Superseded by a newer connect attempt: drop stale result cleanly!
                    return;
                }
                match outcome {
                    Some(Ok(snapshot)) => {
                        ctrl.apply_bootstrap_result(
                            environment_id,
                            label,
                            base_url,
                            token_str,
                            client,
                            resources,
                            snapshot,
                            restore_saved_selection,
                            cx,
                        );
                    }
                    Some(Err(err)) => {
                        ctrl.handle_chat_error(&environment_id, &err);
                        let saved_desc = ctrl
                            .connections
                            .state()
                            .environments
                            .get(&environment_id)
                            .cloned();
                        let entry = EnvironmentClientEntry {
                            environment_id: environment_id.clone(),
                            label,
                            base_url,
                            client,
                            resources,
                            active_streams: BTreeMap::new(),
                            available_models: Vec::new(),
                            selected_model: saved_desc
                                .as_ref()
                                .map(|d| d.selected_model.clone())
                                .unwrap_or_else(|| ModelId::new("unavailable")),
                            selected_model_unavailable: true,
                            catalog_notice: None,
                            available_accounts: Vec::new(),
                            selected_account: saved_desc
                                .map(|d| d.selected_account)
                                .unwrap_or_else(|| AccountId::new("unauthenticated")),
                            selected_provider: ProviderDriverId::new("theorem"),
                            reasoning_effort: ReasoningEffort::Medium,
                        };
                        ctrl.environments.insert(environment_id.clone(), entry);
                        ctrl.last_error = Some(err.to_string());
                        ctrl.rebuild_live_topology();
                        cx.notify();
                    }
                    None => {
                        cx.notify();
                    }
                }
            });
        });
        self._active_stream_tasks.push(task);
    }

    /// Supersede any connect in flight for `environment_id`: when its bootstrap returns,
    /// the generation no longer matches and the result is dropped.
    fn next_connect_generation(&mut self, environment_id: &EnvironmentId) -> u64 {
        let generation = self
            .connect_request_gens
            .entry(environment_id.clone())
            .or_insert(0);
        *generation += 1;
        *generation
    }

    /// Start a launch's connections without blocking local drafts; returns how many began.
    pub fn connect_at_launch(&mut self, source: LaunchConnection, cx: &mut Context<Self>) -> usize {
        match source {
            LaunchConnection::CommandLine { url, token } => {
                self.connect_environment_async(
                    EnvironmentId::new("local"),
                    "Local Theorem",
                    url,
                    token,
                    false,
                    cx,
                );
                1
            }
            LaunchConnection::Saved => self.restore_saved_connections_async(cx),
        }
    }

    /// Normal app launch workspace recovery (`F09`, `P4-AT-18`, `P4-AT-19`):
    /// restores all non-secret saved environment descriptors from `<profile_dir>/connections.json`,
    /// reads credentials from `TheoremAuthClient::load_session_token`, and reconnects asynchronously
    /// without blocking local drafts or requiring CLI `--theorem-url`.
    fn restore_saved_connections_async(&mut self, cx: &mut Context<Self>) -> usize {
        let descriptors: Vec<SavedEnvironmentDescriptor> = self
            .connections
            .state()
            .environments
            .values()
            .cloned()
            .collect();
        let count = descriptors.len();
        for desc in descriptors {
            let token = match self
                .auth_client
                .load_session_token(&desc.environment_id, &desc.selected_account)
            {
                Ok(tok) => tok,
                Err(err) => {
                    self.supervisor.register(EnvironmentConnection::new(
                        desc.environment_id.clone(),
                        desc.label.clone(),
                        desc.base_url.clone(),
                    ));
                    self.supervisor
                        .mark_unauthorized(&desc.environment_id, err.to_string());
                    self.last_error = Some(err.to_string());
                    continue;
                }
            };
            self.connect_environment_async(
                desc.environment_id,
                desc.label,
                desc.base_url,
                token,
                true,
                cx,
            );
        }
        cx.notify();
        count
    }

    /// Connect and bootstrap a Theorem environment using the real typed HTTP
    /// `GET /api/chat/v1/bootstrap` endpoint (synchronous helper for deterministic test setup).
    pub fn connect_environment(
        &mut self,
        environment_id: EnvironmentId,
        label: impl Into<String>,
        base_url: impl Into<String>,
        bearer_token: Option<String>,
        cx: &mut Context<Self>,
    ) -> Result<WireBootstrapResponse> {
        let base_url = base_url.into();
        let label = label.into();
        let token_str = bearer_token.unwrap_or_default();
        let cfg =
            TheoremChatConfig::new(environment_id.clone(), base_url.clone(), token_str.clone());

        let client = TheoremChatClient::new(cfg)?;
        let resources = TheoremResourcesClient::new(base_url.clone(), token_str.clone());

        self.supervisor.register(EnvironmentConnection::new(
            environment_id.clone(),
            label.clone(),
            base_url.clone(),
        ));

        match self
            .runtime
            .block_on(client.environment_snapshot(&environment_id))
        {
            Ok(snapshot) => {
                let resp = snapshot.bootstrap.clone();
                self.apply_bootstrap_result(
                    environment_id,
                    label,
                    base_url,
                    token_str,
                    client,
                    resources,
                    snapshot,
                    false,
                    cx,
                );
                Ok(resp)
            }
            Err(err) => {
                self.handle_chat_error(&environment_id, &err);
                let entry = EnvironmentClientEntry {
                    environment_id: environment_id.clone(),
                    label,
                    base_url,
                    client,
                    resources,
                    active_streams: BTreeMap::new(),
                    available_models: Vec::new(),
                    selected_model: ModelId::new("unavailable"),
                    selected_model_unavailable: true,
                    catalog_notice: None,
                    available_accounts: vec![AccountId::new("unauthenticated")],
                    selected_account: AccountId::new("unauthenticated"),
                    selected_provider: ProviderDriverId::new("theorem"),
                    reasoning_effort: ReasoningEffort::Medium,
                };
                self.environments.insert(environment_id.clone(), entry);
                if self.active_environment.is_none() {
                    self.active_environment = Some(environment_id);
                }
                self.last_error = Some(err.to_string());
                cx.notify();
                Err(err.into())
            }
        }
    }

    fn handle_chat_error(&mut self, env_id: &EnvironmentId, err: &TheoremChatError) {
        if matches!(err, TheoremChatError::Unauthorized { .. }) {
            self.supervisor.mark_unauthorized(env_id, err.to_string());
        } else if let Some(conn) = self.supervisor.get_mut(env_id) {
            conn.transport = TransportHealth::Reconnecting;
        }
    }

    fn fresh_idempotency_key(env_id: &EnvironmentId) -> IdempotencyKey {
        IntentScope::capture(env_id.clone()).idempotency_key
    }

    /// Refresh threads for one project via `GET /api/chat/v1/projects/:id/threads`.
    /// Uses `ThreadCatalog::apply_partial_snapshot` so partial snapshots NEVER
    /// delete omitted threads (`PTD-008`, `PTD-AT-06`).
    pub fn refresh_project_threads(
        &mut self,
        environment_id: &EnvironmentId,
        project_id: &ProjectId,
    ) -> Result<usize> {
        let client = self
            .environments
            .get(environment_id)
            .ok_or_else(|| anyhow!("unknown environment `{environment_id}`"))?
            .client
            .clone();

        let page = match self.runtime.block_on(client.list_threads(project_id, None)) {
            Ok(page) => page,
            Err(err) => {
                self.handle_chat_error(environment_id, &err);
                return Err(err.into());
            }
        };

        let mut records = Vec::with_capacity(page.items.len());
        for summary in page.items {
            let thread_id = ThreadId::new(summary.thread_id.clone());
            let key = ScopedThreadKey::new(environment_id.clone(), thread_id.clone());
            let existing = self.catalog.thread(&key).cloned();
            let mut record = match self.runtime.block_on(client.get_thread(&thread_id)) {
                Ok(detail) => detail.into_domain_thread(environment_id.clone()),
                Err(_) => {
                    let mut fallback = summary.into_domain(environment_id.clone());
                    if let Some(prev) = &existing {
                        fallback.messages = prev.messages.clone();
                        fallback.active_run_id = prev.active_run_id.clone();
                        fallback.run_phase = prev.run_phase;
                        fallback.applied_cursor = prev.applied_cursor;
                    }
                    fallback
                }
            };
            if let Some(prev) = existing {
                record.pinned = prev.pinned;
            }
            records.push(record);
        }

        let count = records.len();
        self.catalog.apply_partial_snapshot(records);
        Ok(count)
    }

    pub fn select_environment(
        &mut self,
        environment_id: EnvironmentId,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if !self.environments.contains_key(&environment_id) {
            return Err(anyhow!("unknown environment `{environment_id}`"));
        }
        self.active_environment = Some(environment_id.clone());
        self.supervisor.select(&environment_id);
        self.active_project = self
            .catalog
            .projects()
            .find(|p| p.environment_id == environment_id)
            .map(|p| p.project_id.clone());
        if let Some(ref active) = self.active_thread
            && active.environment_id != environment_id
        {
            self.active_thread = None;
            if self.active_surface == ActiveSurface::Thread {
                self.active_surface = ActiveSurface::Home;
            }
        }
        self.persist_active_selection();
        cx.notify();
        Ok(())
    }

    /// Create a project asynchronously off the GPUI UI thread (`F11`, `P4-AT-21`).
    pub fn create_project_async(
        &mut self,
        title: impl Into<String>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let env_id = self
            .active_environment
            .clone()
            .ok_or_else(|| anyhow!("no active environment"))?;
        self.supervisor
            .verify_authorized(&env_id)
            .map_err(|e| anyhow!(e))?;
        let client = self
            .environments
            .get(&env_id)
            .ok_or_else(|| anyhow!("missing environment `{env_id}`"))?
            .client
            .clone();
        let title = title.into();
        let key = Self::fresh_idempotency_key(&env_id);
        let (tx, rx) = std::sync::mpsc::channel();
        self.runtime.spawn(async move {
            let res = client.create_project(&title, &key).await;
            let _ = tx.send(res);
        });
        let task = cx.spawn(async move |weak, cx| {
            let outcome = loop {
                match rx.try_recv() {
                    Ok(res) => break Some(res),
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => break None,
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        cx.background_executor()
                            .timer(Duration::from_millis(16))
                            .await;
                    }
                }
            };
            let _ = weak.update(cx, |ctrl, cx| match outcome {
                Some(Ok(created)) => {
                    let project_id = ProjectId::new(created.record.project_id);
                    ctrl.catalog.upsert_project(ProjectRecord {
                        project_id: project_id.clone(),
                        environment_id: env_id.clone(),
                        title: created.record.title,
                        repositories: ctrl.workspace_repos.clone(),
                    });
                    if ctrl.active_environment.as_ref() == Some(&env_id) {
                        ctrl.active_project = Some(project_id);
                        ctrl.persist_active_selection();
                    }
                    cx.notify();
                }
                Some(Err(err)) => {
                    ctrl.handle_chat_error(&env_id, &err);
                    ctrl.last_error = Some(err.to_string());
                    cx.notify();
                }
                None => {}
            });
        });
        self._active_stream_tasks.push(task);
        Ok(())
    }

    pub fn create_project(
        &mut self,
        title: impl Into<String>,
        cx: &mut Context<Self>,
    ) -> Result<ProjectId> {
        let env_id = self
            .active_environment
            .clone()
            .ok_or_else(|| anyhow!("no active environment"))?;
        self.supervisor
            .verify_authorized(&env_id)
            .map_err(|e| anyhow!(e))?;
        let client = self
            .environments
            .get(&env_id)
            .ok_or_else(|| anyhow!("missing environment `{env_id}`"))?
            .client
            .clone();
        let title = title.into();
        let key = Self::fresh_idempotency_key(&env_id);
        let created = self
            .runtime
            .block_on(client.create_project(&title, &key))
            .inspect_err(|err| {
                self.handle_chat_error(&env_id, err);
            })?;
        let project_id = ProjectId::new(created.record.project_id);
        self.catalog.upsert_project(ProjectRecord {
            project_id: project_id.clone(),
            environment_id: env_id,
            title: created.record.title,
            repositories: self.workspace_repos.clone(),
        });
        self.active_project = Some(project_id.clone());
        cx.notify();
        Ok(project_id)
    }

    pub fn create_thread(
        &mut self,
        title: Option<String>,
        cx: &mut Context<Self>,
    ) -> Result<ScopedThreadKey> {
        let env_id = self
            .active_environment
            .clone()
            .ok_or_else(|| anyhow!("no active environment"))?;
        let project_id = match self.active_project.clone() {
            Some(pid) => pid,
            None => self.create_project("Default Workspace", cx)?,
        };
        if let Err(reason) = self.supervisor.verify_authorized(&env_id) {
            self.last_error = Some(reason.clone());
            cx.notify();
            return Err(anyhow!(reason));
        }
        let client = self
            .environments
            .get(&env_id)
            .ok_or_else(|| anyhow!("missing environment `{env_id}`"))?
            .client
            .clone();

        let thread_title = title.unwrap_or_else(|| "New thread".to_string());
        let idem = Self::fresh_idempotency_key(&env_id);
        let created = self
            .runtime
            .block_on(client.create_thread(&project_id, &thread_title, &idem))
            .inspect_err(|err| {
                self.handle_chat_error(&env_id, err);
            })?;

        // The owner's record carries the thread's branch, which every send names.
        let record = created.record.into_domain(env_id);
        let key = record.key.clone();
        self.catalog.upsert_thread(record);

        self.active_thread = Some(key.clone());
        self.drafts.set_active_thread(key.clone());
        self.active_surface = ActiveSurface::Thread;
        self.last_error = None;
        self.persist_active_selection();
        cx.notify();
        Ok(key)
    }

    /// Create a new thread asynchronously off the GPUI UI thread (`F11`, `P4-AT-21`).
    ///
    /// Captures the originating `(environment_id, project_id)` and only activates the new
    /// thread if the user did not explicitly navigate to a different thread while waiting.
    pub fn create_thread_async(
        &mut self,
        title: Option<String>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let env_id = self
            .active_environment
            .clone()
            .ok_or_else(|| anyhow!("no active environment"))?;
        if let Err(reason) = self.supervisor.verify_authorized(&env_id) {
            self.last_error = Some(reason.clone());
            cx.notify();
            return Err(anyhow!(reason));
        }
        let client = self
            .environments
            .get(&env_id)
            .ok_or_else(|| anyhow!("missing environment `{env_id}`"))?
            .client
            .clone();
        let initial_project = self.active_project.clone();
        let initial_thread = self.active_thread.clone();
        let thread_title = title.unwrap_or_else(|| "New thread".to_string());
        let proj_idem = Self::fresh_idempotency_key(&env_id);
        let thr_idem = Self::fresh_idempotency_key(&env_id);

        let (tx, rx) = std::sync::mpsc::channel();
        self.runtime.spawn(async move {
            let (project_id, created_project_title) = match initial_project {
                Some(pid) => (pid, None),
                None => match client.create_project("Default Workspace", &proj_idem).await {
                    Ok(p) => (ProjectId::new(p.record.project_id), Some(p.record.title)),
                    Err(err) => {
                        let _ = tx.send(Err(err));
                        return;
                    }
                },
            };
            let res = client
                .create_thread(&project_id, &thread_title, &thr_idem)
                .await
                .map(|m| (project_id, created_project_title, m));
            let _ = tx.send(res);
        });

        let task = cx.spawn(async move |weak, cx| {
            let outcome = loop {
                match rx.try_recv() {
                    Ok(res) => break Some(res),
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => break None,
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        cx.background_executor()
                            .timer(Duration::from_millis(16))
                            .await;
                    }
                }
            };
            let _ = weak.update(cx, |ctrl, cx| match outcome {
                Some(Ok((project_id, created_proj_title, created))) => {
                    if let Some(pt) = created_proj_title {
                        ctrl.catalog.upsert_project(ProjectRecord {
                            project_id: project_id.clone(),
                            environment_id: env_id.clone(),
                            title: pt,
                            repositories: ctrl.workspace_repos.clone(),
                        });
                    }
                    let record = created.record.into_domain(env_id.clone());
                    let key = record.key.clone();
                    ctrl.catalog.upsert_thread(record);

                    // Stale-selection guard (`P4-AT-21`): if user switched to another thread while
                    // waiting on a slow server, keep the created thread in sidebar without stealing focus!
                    if ctrl.active_thread == initial_thread
                        && ctrl.active_environment.as_ref() == Some(&env_id)
                    {
                        ctrl.active_project = Some(project_id);
                        ctrl.active_thread = Some(key.clone());
                        ctrl.drafts.set_active_thread(key);
                        ctrl.active_surface = ActiveSurface::Thread;
                        ctrl.persist_active_selection();
                    }
                    ctrl.last_error = None;
                    cx.notify();
                }
                Some(Err(err)) => {
                    ctrl.handle_chat_error(&env_id, &err);
                    ctrl.last_error = Some(err.to_string());
                    cx.notify();
                }
                None => {}
            });
        });
        self._active_stream_tasks.push(task);
        Ok(())
    }

    pub fn select_thread(&mut self, key: ScopedThreadKey, cx: &mut Context<Self>) {
        self.active_environment = Some(key.environment_id.clone());
        self.supervisor.select(&key.environment_id);
        if let Some(thread) = self.catalog.thread(&key) {
            self.active_project = Some(thread.project_id.clone());
        }
        self.active_thread = Some(key.clone());
        self.drafts.set_active_thread(key.clone());
        self.notifications.mark_thread_read(&key);
        self.thread_scroll_locked = false;
        self.active_surface = ActiveSurface::Thread;
        self.persist_active_selection();
        cx.notify();
    }

    pub fn set_thread_archived(
        &mut self,
        key: &ScopedThreadKey,
        archived: bool,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if !self.catalog.set_archived(key, archived) {
            return Err(anyhow!("thread `{key:?}` not found"));
        }
        cx.notify();
        Ok(())
    }

    pub fn set_thread_settled(
        &mut self,
        key: &ScopedThreadKey,
        settled: bool,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if !self.catalog.set_settled(key, settled) {
            return Err(anyhow!("thread `{key:?}` not found or currently archived"));
        }
        cx.notify();
        Ok(())
    }

    pub fn rename_thread(
        &mut self,
        key: &ScopedThreadKey,
        title: impl Into<String>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if !self.catalog.rename_thread(key, title) {
            return Err(anyhow!("could not rename thread `{key:?}`"));
        }
        cx.notify();
        Ok(())
    }

    pub fn rename_project(
        &mut self,
        project_id: &ProjectId,
        title: impl Into<String>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if !self.catalog.rename_project(project_id, title) {
            return Err(anyhow!("could not rename project `{project_id}`"));
        }
        cx.notify();
        Ok(())
    }

    /// Set execution/permission mode for a specific thread, clamped to policy ceiling (`P3-05 #10`).
    pub fn set_thread_permission_mode(
        &mut self,
        key: &ScopedThreadKey,
        requested: ExecutionPermissionMode,
        cx: &mut Context<Self>,
    ) -> ExecutionPermissionMode {
        let effective = requested.clamp_to_ceiling(self.permission_mode_ceiling);
        if let Some(thread) = self.catalog.thread_mut(key) {
            thread.permission_mode = effective;
        }
        cx.notify();
        effective
    }

    /// Cycle active thread permission mode cleanly (`⇧⌘A`).
    pub fn cycle_active_permission_mode(&mut self, cx: &mut Context<Self>) {
        if let Some(key) = self.active_thread.clone() {
            let current = self
                .catalog
                .thread(&key)
                .map(|t| t.permission_mode)
                .unwrap_or_default();
            let mut next = current.next();
            if next > self.permission_mode_ceiling {
                next = ExecutionPermissionMode::Supervised;
            }
            self.set_thread_permission_mode(&key, next, cx);
        }
    }

    /// Return current in-thread search matches for `thread_find_query` (`P3-AT-10`).
    pub fn active_thread_find_matches(&self) -> Vec<ThreadFindMatch> {
        let Some(ref key) = self.active_thread else {
            return Vec::new();
        };
        let Some(thread) = self.catalog.thread(key) else {
            return Vec::new();
        };
        thread.find_matches(&self.thread_find_query)
    }

    pub fn toggle_thread_find(&mut self, cx: &mut Context<Self>) {
        self.thread_find_open = !self.thread_find_open;
        if !self.thread_find_open {
            self.thread_find_query.clear();
            self.thread_find_match_ix = 0;
        }
        cx.notify();
    }

    pub fn set_thread_find_query(&mut self, query: String, cx: &mut Context<Self>) {
        self.thread_find_query = query;
        self.thread_find_match_ix = 0;
        cx.notify();
    }

    pub fn step_thread_find(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self.active_thread_find_matches().len();
        if len == 0 {
            self.thread_find_match_ix = 0;
        } else {
            let cur = self.thread_find_match_ix as isize;
            self.thread_find_match_ix = ((cur + delta).rem_euclid(len as isize)) as usize;
        }
        cx.notify();
    }

    /// Enqueue current draft as a follow-up prompt preserving captured target/model/account/mode (`P3-05 #9`).
    pub fn enqueue_active_draft(
        &mut self,
        target: &ScopedThreadKey,
        explicit_text: Option<String>,
        cx: &mut Context<Self>,
    ) -> Result<String> {
        let text = explicit_text
            .or_else(|| self.drafts.draft(target).map(|d| d.text.clone()))
            .unwrap_or_default();
        if text.trim().is_empty() {
            return Err(anyhow!("queued prompt cannot be empty"));
        }
        let thread = self
            .catalog
            .thread(target)
            .ok_or_else(|| anyhow!("thread `{target:?}` not found"))?;
        if !thread.accepts_new_sends() {
            return Err(anyhow!(
                "thread is archived; restore it before queueing new prompts"
            ));
        }
        let env = self
            .environments
            .get(&target.environment_id)
            .ok_or_else(|| anyhow!("environment `{}` not connected", target.environment_id))?;
        let attachments = self
            .drafts
            .draft(target)
            .map(|d| d.attachments.clone())
            .unwrap_or_default();
        let queue_id = format!(
            "q-{}",
            Self::fresh_idempotency_key(&target.environment_id).as_str()
        );
        let _ = self.drafts.take_for_send(target, &text);
        let queued = QueuedPrompt {
            queue_id: queue_id.clone(),
            text,
            attachments,
            target_environment: target.environment_id.clone(),
            model_id: env.selected_model.clone(),
            account_id: env.selected_account.clone(),
            permission_mode: thread.permission_mode,
            created_at_unix_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as i64),
        };
        self.drafts.enqueue_prompt(target, queued);
        cx.notify();
        Ok(queue_id)
    }

    pub fn edit_queued_prompt(
        &mut self,
        target: &ScopedThreadKey,
        queue_id: &str,
        new_text: impl Into<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let ok = self.drafts.edit_queued_prompt(target, queue_id, new_text);
        if ok {
            cx.notify();
        }
        ok
    }

    pub fn remove_queued_prompt(
        &mut self,
        target: &ScopedThreadKey,
        queue_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let ok = self.drafts.remove_queued_prompt(target, queue_id).is_some();
        if ok {
            cx.notify();
        }
        ok
    }

    /// Remove an attachment chip without modifying source files (`P3-05 #2`, `P3-08 #5`).
    pub fn remove_draft_attachment(
        &mut self,
        target: &ScopedThreadKey,
        attachment_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let removed = self.drafts.remove_attachment(target, attachment_id);
        if removed {
            cx.notify();
        }
        removed
    }

    /// Recall previous prompt text when the composer is empty (`P3-05 #9`).
    pub fn recall_previous_prompt(
        &mut self,
        target: &ScopedThreadKey,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let recalled = self.drafts.recall_previous_prompt(target);
        if recalled.is_some() {
            cx.notify();
        }
        recalled
    }

    pub fn toggle_thread_pinned(&mut self, key: &ScopedThreadKey, cx: &mut Context<Self>) {
        if let Some(thread) = self.catalog.thread_mut(key) {
            thread.pinned = !thread.pinned;
            cx.notify();
        }
    }

    pub fn delete_thread(&mut self, key: &ScopedThreadKey, cx: &mut Context<Self>) -> Result<()> {
        if let Some(env) = self.environments.get(&key.environment_id) {
            let client = env.client.clone();
            let revision = self.catalog.thread(key).map_or(Revision(1), |t| t.revision);
            let idem = Self::fresh_idempotency_key(&key.environment_id);
            self.runtime
                .block_on(client.delete_thread(&key.thread_id, revision, &idem))?;
        }
        self.catalog.remove_deleted_thread(key);
        if self.active_thread.as_ref() == Some(key) {
            self.active_thread = None;
            self.active_surface = ActiveSurface::Home;
        }
        cx.notify();
        Ok(())
    }

    /// Send the composer's message off the UI thread and follow its run (`DOD-008`, `CON-001`, `PTD-022`).
    ///
    /// The turn is admitted on the UI thread (see [`Self::admit_turn`]); sending it and
    /// following its run happen on the Tokio runtime, and their updates are applied back
    /// on the GPUI entity.
    pub fn send_prompt_async(
        &mut self,
        target: ScopedThreadKey,
        explicit_text: Option<String>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let admission = self.admit_turn(&target, explicit_text, cx)?;
        self.spawn_turn(admission, cx)
    }

    /// Resend a turn whose outcome is unknown with exactly the envelope it was admitted
    /// with, so its owner deduplicates it instead of starting a second run (`P4-AT-26`).
    pub fn retry_pending_send_async(
        &mut self,
        target: &ScopedThreadKey,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let admission = self
            .connections
            .pending_send(target)
            .cloned()
            .ok_or_else(|| anyhow!("no uncertain pending send for `{target:?}`"))?;
        self.spawn_turn(admission, cx)
    }

    /// Validate a send and seal the envelope that every attempt of it replays.
    ///
    /// The admission is persisted before anything is posted. A thread holds one unresolved
    /// admission at a time, and a refused send leaves the draft as it was.
    fn admit_turn(
        &mut self,
        target: &ScopedThreadKey,
        explicit_text: Option<String>,
        cx: &mut Context<Self>,
    ) -> Result<TurnAdmission> {
        let text = self.prompt_text(target, explicit_text)?;
        let (thread, branch_id) = self.sendable_thread(target, cx)?;
        let env = self
            .environments
            .get(&target.environment_id)
            .ok_or_else(|| anyhow!("environment `{}` not connected", target.environment_id))?;
        let (account_id, model_id, effort) = (
            env.selected_account.clone(),
            env.selected_model.clone(),
            env.reasoning_effort,
        );
        // Revision-bound file context, resolved strictly against the thread's environment
        // (`P3-08`, `P3-AT-18`, `P3-AT-20`: mismatched environments and revoked roots refuse).
        let context_receipts = self
            .resolve_draft_file_context_receipts(target)
            .map_err(|err| self.refuse_send(err, cx))?;
        let admission = TurnAdmission {
            thread_key: target.clone(),
            idempotency_key: Self::fresh_idempotency_key(&target.environment_id)
                .as_str()
                .to_string(),
            branch_id,
            prompt_text: text,
            expected_revision: thread.revision.0,
            account_id,
            model_id,
            effort,
            permission_mode: thread
                .permission_mode
                .clamp_to_ceiling(self.permission_mode_ceiling),
            context_receipts,
            upload_ids: Vec::new(),
        };
        self.connections
            .record_pending_send(admission.clone())
            .map_err(|unresolved| self.refuse_send(unresolved.into(), cx))?;
        Ok(admission)
    }

    /// The text a send carries: the explicit text, or else the thread's draft. A draft still
    /// composing (IME preedit) cannot be sent, and neither can blank text.
    fn prompt_text(
        &self,
        target: &ScopedThreadKey,
        explicit_text: Option<String>,
    ) -> Result<String> {
        let draft = self.drafts.draft(target);
        if draft.is_some_and(|draft| draft.ime_preedit.is_some()) {
            return Err(anyhow!(
                "cannot send while IME composition preedit is active"
            ));
        }
        let text = explicit_text
            .unwrap_or_else(|| draft.map(|draft| draft.text.clone()).unwrap_or_default());
        if text.trim().is_empty() {
            return Err(anyhow!("message cannot be empty"));
        }
        Ok(text)
    }

    /// The thread a send goes to and the branch it extends. A missing thread refuses the
    /// send; an archived or unauthorized thread, or one with no branch from its owner yet,
    /// refuses it and says why.
    fn sendable_thread(
        &mut self,
        target: &ScopedThreadKey,
        cx: &mut Context<Self>,
    ) -> Result<(ThreadRecord, String)> {
        let thread = self
            .catalog
            .thread(target)
            .cloned()
            .ok_or_else(|| anyhow!("thread `{target:?}` not found"))?;
        if !thread.accepts_new_sends() {
            return Err(self.refuse_send(
                anyhow!("Thread is archived. Restore it before sending new messages."),
                cx,
            ));
        }
        if let Err(reason) = self.supervisor.verify_authorized(&target.environment_id) {
            return Err(self.refuse_send(anyhow!(reason), cx));
        }
        let Some(branch_id) = thread.selected_branch_id.clone() else {
            return Err(self.refuse_send(
                anyhow!("This thread has no branch from its owner yet. Refresh it, then send."),
                cx,
            ));
        };
        Ok((thread, branch_id))
    }

    /// The thread's admitted turn was refused: drop its record (see [`Self::pending_send_resolved`]).
    fn resolve_pending_send(&mut self, target: &ScopedThreadKey) {
        let saved = self.connections.clear_pending_send(target);
        self.pending_send_resolved(
            saved,
            "a relaunch may offer to retry the last message, which is safe",
        );
    }

    /// The thread's admitted turn now has a known outcome, so the refusal notice it caused
    /// no longer holds. `saved` is whether its record's removal reached the disk.
    fn pending_send_resolved(&mut self, saved: std::io::Result<()>, consequence: &str) {
        if self.last_error.as_deref() == Some(AdmissionRefused::UNRESOLVED_MESSAGE) {
            self.last_error = None;
        }
        self.report_unsaved(consequence, saved);
    }

    /// Show why a send was refused and hand the refusal back to the caller.
    fn refuse_send(&mut self, err: anyhow::Error, cx: &mut Context<Self>) -> anyhow::Error {
        self.last_error = Some(err.to_string());
        cx.notify();
        err
    }

    fn connected_client(&self, environment_id: &EnvironmentId) -> Result<TheoremChatClient> {
        self.environments
            .get(environment_id)
            .map(|env| env.client.clone())
            .ok_or_else(|| anyhow!("environment `{environment_id}` not connected"))
    }

    fn mark_turn_accepted(&mut self, target: &ScopedThreadKey) {
        if let Some(thread) = self.catalog.thread_mut(target) {
            thread.run_phase = RunPhase::Accepted;
            if thread.lifecycle == ThreadLifecycleState::Settled {
                thread.lifecycle = ThreadLifecycleState::Active;
            }
        }
    }

    /// Send an admitted turn and follow its run on the Tokio runtime.
    fn spawn_turn(&mut self, admission: TurnAdmission, cx: &mut Context<Self>) -> Result<()> {
        let client = self.connected_client(&admission.thread_key.environment_id)?;
        self.mark_turn_accepted(&admission.thread_key);
        cx.notify();
        let (updates, rx) = self.stream_updates(&admission.thread_key);
        self.runtime.spawn(run_turn(client, admission, updates));
        self.consume_stream_updates(rx, cx);
        Ok(())
    }

    /// The environment's current connection generation (see [`Self::next_connect_generation`]).
    fn connection_generation(&self, environment_id: &EnvironmentId) -> u64 {
        self.connect_request_gens
            .get(environment_id)
            .copied()
            .unwrap_or(0)
    }

    /// A channel for one run task's updates on `target`, stamped with the connection
    /// generation it starts under.
    fn stream_updates(
        &self,
        target: &ScopedThreadKey,
    ) -> (StreamUpdates, std::sync::mpsc::Receiver<StreamUpdate>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let updates = StreamUpdates {
            target: target.clone(),
            generation: self.connection_generation(&target.environment_id),
            tx,
        };
        (updates, rx)
    }

    /// Whether an update still speaks for its thread: the connection it started under is
    /// still current (no newer connect, no revoked session), and an update about a run is
    /// about the run the thread follows. Which thread is open plays no part.
    fn speaks_for_now(&self, update: &StreamUpdate) -> bool {
        self.connection_generation(&update.target.environment_id) == update.generation
            && update.msg.run_id().is_none_or(|run_id| {
                self.connections
                    .active_run(&update.target)
                    .is_some_and(|attached| &attached.run_id == run_id)
            })
    }

    /// Apply a background run's updates on the UI thread until it reports its end.
    fn consume_stream_updates(
        &mut self,
        rx: std::sync::mpsc::Receiver<StreamUpdate>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            loop {
                let mut drained_any = false;
                loop {
                    match rx.try_recv() {
                        Ok(update) => {
                            drained_any = true;
                            let ends = update.msg.ends_stream();
                            let applied =
                                this.update(cx, |ctrl, cx| ctrl.apply_stream_update(update, cx));
                            if ends || applied.is_err() {
                                return;
                            }
                        }
                        Err(std::sync::mpsc::TryRecvError::Empty) => break,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
                    }
                }
                let delay = if drained_any { 16 } else { 25 };
                cx.background_executor()
                    .timer(Duration::from_millis(delay))
                    .await;
            }
        })
        .detach();
    }

    /// Follow an active run again after a disconnect or relaunch (`P4-AT-25`).
    ///
    /// A projector still in memory resumes after its last applied event. Otherwise the run
    /// is replayed from its first event: the owner's thread view carries none of a run's
    /// in-flight parts, so only the run's events can show them again.
    pub fn reattach_active_run_async(
        &mut self,
        target: ScopedThreadKey,
        run_id: RunId,
        cx: &mut Context<Self>,
    ) {
        let Some(env) = self.environments.get(&target.environment_id) else {
            return;
        };
        let client = env.client.clone();
        let projector = env
            .active_streams
            .get(&run_id)
            .cloned()
            .unwrap_or_else(|| StreamProjector::for_run(run_id.clone(), 1));
        if let Some(thread) = self.catalog.thread_mut(&target) {
            thread.active_run_id = Some(run_id.clone());
            thread.run_phase = RunPhase::ProviderActive;
        }
        let saved = self.connections.record_active_run(ActiveRunAttachment {
            thread_key: target.clone(),
            run_id: run_id.clone(),
        });
        self.report_unsaved(
            "this reply will not reattach if Platinum relaunches before it ends",
            saved,
        );
        cx.notify();
        let (updates, rx) = self.stream_updates(&target);
        self.runtime
            .spawn(follow_run(client, run_id, projector, updates));
        self.consume_stream_updates(rx, cx);
    }

    fn apply_stream_update(&mut self, update: StreamUpdate, cx: &mut Context<Self>) {
        if !self.speaks_for_now(&update) {
            return;
        }
        let StreamUpdate { target, msg, .. } = update;
        match msg {
            StreamUpdateMsg::Admitted {
                user_msg,
                run_id,
                thread_revision,
                sent_text,
            } => {
                let saved = self.connections.admit_active_run(ActiveRunAttachment {
                    thread_key: target.clone(),
                    run_id: run_id.clone(),
                });
                self.pending_send_resolved(
                    saved,
                    "this reply will not reattach if Platinum relaunches before it ends",
                );
                let _ = self.drafts.take_for_send(&target, &sent_text);
                if let Some(thread) = self.catalog.thread_mut(&target) {
                    if !thread
                        .messages
                        .iter()
                        .any(|m| m.message_id == user_msg.message_id)
                    {
                        thread.messages.push(user_msg);
                    }
                    thread.active_run_id = Some(run_id);
                    thread.run_phase = RunPhase::ProviderActive;
                    thread.revision = thread_revision;
                }
                cx.notify();
            }
            StreamUpdateMsg::Progress {
                run_id,
                assistant_text,
                live_parts,
                steering_records,
                phase,
                cursor,
            } => {
                if let Some(thread) = self.catalog.thread_mut(&target) {
                    thread.run_phase = phase;
                    thread.applied_cursor = cursor;
                    thread.show_in_flight(&run_id, &assistant_text, live_parts);
                    reconcile_owner_steering_projection(
                        &mut thread.steering_records,
                        &steering_records,
                    );
                }
                cx.notify();
            }
            StreamUpdateMsg::Finished {
                run_id,
                projector,
                authoritative_detail,
            } => {
                let projector = *projector;
                let projected_steering = projector.steering_records().to_vec();
                let is_terminal = projector.phase().is_settled();
                if is_terminal {
                    let saved = self.connections.clear_active_run(&target);
                    self.report_unsaved("a relaunch replays this finished reply once more", saved);
                }
                if let Some(detail) = authoritative_detail {
                    let mut updated = (*detail).into_domain_thread(target.environment_id.clone());
                    if let Some(prev) = self.catalog.thread(&target) {
                        updated.pinned = prev.pinned;
                        updated.steering_records = prev.steering_records.clone();
                    }
                    reconcile_owner_steering_projection(
                        &mut updated.steering_records,
                        &projected_steering,
                    );
                    updated.applied_cursor = projector.applied_cursor();
                    if is_terminal {
                        updated.run_phase = projector.phase();
                        updated.active_run_id = None;
                    } else {
                        // The run goes on at its owner, so it stays attached and in flight (`P4-AT-25`).
                        updated.run_phase = RunPhase::ProviderActive;
                        updated.active_run_id = Some(run_id.clone());
                    }
                    self.catalog.upsert_thread(updated);
                } else if let Some(thread) = self.catalog.thread_mut(&target) {
                    reconcile_owner_steering_projection(
                        &mut thread.steering_records,
                        &projected_steering,
                    );
                    thread.applied_cursor = projector.applied_cursor();
                    thread.run_phase = projector.phase();
                    if is_terminal {
                        thread.active_run_id = None;
                    }
                }
                if !is_terminal && let Some(thread) = self.catalog.thread_mut(&target) {
                    thread.show_in_flight(
                        &run_id,
                        projector.assistant_text(),
                        projector.live_parts(),
                    );
                }
                let final_phase = projector.phase();
                let final_title = self
                    .catalog
                    .thread(&target)
                    .map(|t| t.title.clone())
                    .unwrap_or_else(|| "Thread".to_string());
                let acct = self
                    .environments
                    .get(&target.environment_id)
                    .map(|e| e.selected_account.clone())
                    .unwrap_or_else(|| AccountId::new("local"));
                if let Some(env_mut) = self.environments.get_mut(&target.environment_id) {
                    env_mut.active_streams.insert(run_id.clone(), projector);
                }

                // Derive notifications strictly from settled owner events (`P3-11`, `P3-AT-28`).
                let notif_category = match final_phase {
                    RunPhase::Completed => Some(NotificationCategory::RunCompleted),
                    RunPhase::WaitingForUser => Some(NotificationCategory::NeedsInput),
                    RunPhase::Failed => Some(NotificationCategory::RunFailed),
                    _ => None,
                };
                if let Some(cat) = notif_category {
                    let event_key = NotificationEventKey {
                        environment_id: target.environment_id.clone(),
                        run_id: Some(run_id.clone()),
                        request_id: None,
                        event_id: format!("run:{}:{cat:?}", run_id.as_str()),
                    };
                    let dispatch = self.notifications.ingest_owner_event(
                        event_key,
                        cat,
                        NotificationTarget {
                            account_id: acct,
                            thread_key: target.clone(),
                            request_id: None,
                        },
                        final_title,
                        format!("{} on {}", cat.label(), target.environment_id.as_str()),
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map_or(0, |d| d.as_millis() as i64),
                        self.active_thread.as_ref(),
                        self.window_focused,
                    );
                    if let NotificationDispatch::DeliverOs {
                        os_title, os_body, ..
                    } = dispatch
                    {
                        self.dispatch_macos_notification(&os_title, &os_body);
                    }
                }

                // If a follow-up prompt was queued while this run executed, dispatch the next one.
                if final_phase == RunPhase::Completed
                    && let Some(next_q) = self.drafts.pop_next_queued(&target)
                {
                    if let Some(thread) = self.catalog.thread_mut(&target) {
                        thread.permission_mode = next_q.permission_mode;
                    }
                    let _ = self.send_prompt_async(target, Some(next_q.text), cx);
                    return;
                }
                cx.notify();
            }
            StreamUpdateMsg::SendFailed { err } => {
                self.handle_chat_error(&target.environment_id, &err);
                // Whether the owner admitted the turn is unknown: keep the admission so a
                // retry replays it exactly (`P4-AT-26`). An idempotency conflict means the
                // key is already bound on the owner, so the record must stay too.
                let outcome_unknown = self.connections.pending_send(&target).is_some()
                    && matches!(
                        &err,
                        TheoremChatError::Transport(_)
                            | TheoremChatError::IdempotencyConflict { .. }
                            | TheoremChatError::Problem {
                                status: 502..=504,
                                ..
                            }
                    );
                if !outcome_unknown {
                    self.resolve_pending_send(&target);
                }
                if let Some(thread) = self.catalog.thread_mut(&target) {
                    if outcome_unknown {
                        thread.run_phase = RunPhase::UnknownOutcome;
                    } else {
                        thread.run_phase = RunPhase::Failed;
                        thread.active_run_id = None;
                    }
                }
                self.last_error = Some(err.to_string());
                cx.notify();
            }
            StreamUpdateMsg::Interrupted { err, .. } => {
                self.handle_chat_error(&target.environment_id, &err);
                self.last_error = Some(format!(
                    "Lost the run's live updates; it continues on its owner and reattaches on reconnect: {err}"
                ));
                cx.notify();
            }
        }
    }

    /// Send a turn and follow its run to the end before returning, for deterministic tests.
    ///
    /// It runs the same pipeline as [`Self::send_prompt_async`] and applies every update
    /// through the same handler; only the waiting differs.
    pub fn send_prompt_for_thread(
        &mut self,
        target: &ScopedThreadKey,
        explicit_text: Option<String>,
        cx: &mut Context<Self>,
    ) -> Result<RunId> {
        let admission = self.admit_turn(target, explicit_text, cx)?;
        let client = self.connected_client(&target.environment_id)?;
        self.mark_turn_accepted(target);
        let (updates, rx) = self.stream_updates(target);
        self.runtime.block_on(run_turn(client, admission, updates));
        let mut admitted = None;
        let mut refusal = None;
        for update in rx.try_iter() {
            match &update.msg {
                StreamUpdateMsg::Admitted { run_id, .. } => admitted = Some(run_id.clone()),
                StreamUpdateMsg::SendFailed { err } => refusal = Some(err.to_string()),
                _ => {}
            }
            self.apply_stream_update(update, cx);
        }
        admitted.ok_or_else(|| {
            anyhow!(refusal.unwrap_or_else(|| "the owner did not admit the turn".into()))
        })
    }

    pub fn cancel_active_run(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let Some(target) = self.active_thread.clone() else {
            return Ok(());
        };
        let Some(run_id) = self
            .catalog
            .thread(&target)
            .and_then(|t| t.active_run_id.clone())
        else {
            return Ok(());
        };
        let client = self
            .environments
            .get(&target.environment_id)
            .ok_or_else(|| anyhow!("missing environment"))?
            .client
            .clone();
        let idem = Self::fresh_idempotency_key(&target.environment_id);
        self.runtime
            .block_on(client.cancel_run(&run_id, Some("user_requested"), &idem))?;
        if let Some(thread) = self.catalog.thread_mut(&target) {
            thread.run_phase = RunPhase::Cancelled;
            thread.active_run_id = None;
        }
        cx.notify();
        Ok(())
    }

    /// Replace the cloud control-plane adapter (for real Fly/Cloudflare providers or controlled tests, `P4-AT-08`).
    pub fn set_cloud_adapter(
        &mut self,
        adapter: Arc<dyn CloudResourceAdapter>,
        cx: &mut Context<Self>,
    ) {
        self.cloud_adapter = adapter;
        cx.notify();
    }

    /// Answer a run's decision request (an approval, or a question offering options) on
    /// its owner, off the UI thread (`P4-01`, `F06`, `F07`).
    ///
    /// The part shows the owner's answer only once the owner records it. A request already
    /// being submitted or answered is left alone; a failed attempt keeps its idempotency
    /// key, so retrying the same choice cannot record twice (`P4-AT-03`); and a late reply
    /// applies only to the attempt that sent it, in the account that sent it (`P4-AT-04`).
    pub fn submit_decision(
        &mut self,
        target: &ScopedThreadKey,
        request_id: &RequestId,
        choice: DecisionChoice,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let attempted_value = attempted_value(&choice);
        let connected = self
            .environments
            .get(&target.environment_id)
            .map(|env| (env.client.clone(), env.selected_account.clone()));
        let fresh_key = Self::fresh_idempotency_key(&target.environment_id);
        let thread = self
            .catalog
            .thread_mut(target)
            .ok_or_else(|| anyhow!("thread `{target:?}` not found"))?;
        let origin_account = thread
            .selected_account_id
            .clone()
            .or_else(|| connected.as_ref().map(|(_, account)| account.clone()));
        let thread_run = thread.active_run_id.clone();
        let Some((part, part_run)) = decision_part_mut(&mut thread.messages, request_id) else {
            return Err(anyhow!(
                "decision request `{}` not found",
                request_id.as_str()
            ));
        };
        let Some(delivery) = part.delivery_mut() else {
            return Err(anyhow!("`{}` asks no decision", request_id.as_str()));
        };
        if delivery.is_submitting() || delivery.is_resolved() {
            return Ok(());
        }
        let idempotency_key = delivery
            .retry_idempotency_key_for(&attempted_value)
            .map_or(fresh_key, IdempotencyKey::new);
        let attempt_count = delivery.failure_count() + 1;
        let route = decision_route(
            part_run.or(thread_run),
            connected.map(|(client, _)| client),
            &target.environment_id,
        );
        let (run_id, client) = match route {
            Ok(sendable) => sendable,
            Err(error) => {
                *delivery = RequestDeliveryState::RetryableFailure {
                    attempted_value,
                    error: error.clone(),
                    idempotency_key: idempotency_key.as_str().to_string(),
                    attempt_count,
                };
                self.last_error = Some(error.clone());
                cx.notify();
                return Err(anyhow!(error));
            }
        };
        *delivery = RequestDeliveryState::Submitting {
            submitted_value: attempted_value.clone(),
            idempotency_key: idempotency_key.as_str().to_string(),
        };
        let attempt = DecisionAttempt {
            target: target.clone(),
            request_id: request_id.clone(),
            origin_account,
            choice: choice.clone(),
            attempted_value,
            idempotency_key: idempotency_key.as_str().to_string(),
            attempt_count,
        };

        let (tx, rx) = std::sync::mpsc::channel();
        let wire_request = request_id.as_str().to_string();
        self.runtime.spawn(async move {
            let reply = client
                .decide_approval(&run_id, &wire_request, &choice, &idempotency_key)
                .await;
            let _ = tx.send(reply);
        });
        cx.spawn(async move |this, cx| {
            let reply = receive_polled(rx, cx).await.map_or_else(
                || Err("The decision was cancelled before its owner confirmed it.".to_string()),
                |reply| reply.map_err(|err| err.to_string()),
            );
            let _ = this.update(cx, |ctrl, cx| ctrl.apply_decision_reply(attempt, reply, cx));
        })
        .detach();
        cx.notify();
        Ok(())
    }

    /// Retry a decision whose last attempt failed, replaying that attempt's choice and so
    /// its idempotency key (`P4-AT-03`).
    pub fn retry_decision(
        &mut self,
        target: &ScopedThreadKey,
        request_id: &RequestId,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let choice = self
            .catalog
            .thread(target)
            .and_then(|thread| {
                thread
                    .messages
                    .iter()
                    .flat_map(|message| &message.parts)
                    .find(|part| part.request_id() == Some(request_id))
            })
            .and_then(replayed_choice)
            .ok_or_else(|| anyhow!("no failed decision to retry for `{}`", request_id.as_str()))?;
        self.submit_decision(target, request_id, choice, cx)
    }

    /// Apply an owner's reply to the decision attempt that sent it (`P4-AT-03`, `P4-AT-04`).
    fn apply_decision_reply(
        &mut self,
        attempt: DecisionAttempt,
        reply: Result<DecisionReceipt, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(part) = attempted_decision_part(&mut self.catalog, &attempt) else {
            return;
        };
        match reply {
            Ok(DecisionReceipt::Recorded {
                seq,
                part: Some(recorded),
            }) => {
                *part = part.fold(*recorded);
                part.record_receipt(seq);
            }
            Ok(DecisionReceipt::Recorded { seq, part: None }) => {
                let (approved, option_id) = chosen_outcome(&attempt.choice);
                part.acknowledge(approved, option_id, Some(seq));
            }
            Ok(DecisionReceipt::AlreadyDecided {
                approved,
                selected_option_id,
            }) => part.acknowledge(approved, selected_option_id.as_deref(), None),
            Err(error) => {
                if let Some(delivery) = part.delivery_mut() {
                    *delivery = RequestDeliveryState::RetryableFailure {
                        attempted_value: attempt.attempted_value,
                        error: error.clone(),
                        idempotency_key: attempt.idempotency_key,
                        attempt_count: attempt.attempt_count,
                    };
                }
                self.last_error = Some(error);
                cx.notify();
                return;
            }
        }
        self.last_error = None;
        self.last_notice = Some(format!(
            "The owner recorded the decision for {}",
            attempt.request_id.as_str()
        ));
        cx.notify();
    }

    /// Export a thread losslessly as JSON, preserving all unknown rich parts and
    /// typed `ResourceRef`s (`PTD-009`, `PTD-AT-15`).
    pub fn export_thread(&mut self, target: &ScopedThreadKey, out_path: &Path) -> Result<PathBuf> {
        let thread = self
            .catalog
            .thread(target)
            .ok_or_else(|| anyhow!("thread `{target:?}` not found"))?;
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let bytes = serde_json::to_vec_pretty(thread)?;
        std::fs::write(out_path, bytes)?;
        self.last_export_path = Some(out_path.to_path_buf());
        Ok(out_path.to_path_buf())
    }

    // ---- Drafts, IME & Voice (`PTD-011`, `PTD-AT-08`) ----

    pub fn sync_draft_from_editor(
        &mut self,
        target: &ScopedThreadKey,
        text: String,
        selection: std::ops::Range<usize>,
        composing: bool,
    ) {
        self.drafts.set_text(target, text);
        self.drafts
            .set_selection(target, TextSelection::new(selection.start, selection.end));
        if composing {
            self.drafts.begin_ime(target, "composing");
        } else {
            self.drafts.cancel_ime(target);
        }
    }

    pub fn add_draft_attachment(
        &mut self,
        target: &ScopedThreadKey,
        attachment: DraftAttachment,
        cx: &mut Context<Self>,
    ) {
        self.drafts.add_attachment(target, attachment);
        cx.notify();
    }

    pub fn start_voice_capture(&mut self, target: &ScopedThreadKey, cx: &mut Context<Self>) -> u64 {
        let id = self.drafts.begin_voice_capture(target.clone());
        self.active_voice_capture_id = Some(id);
        cx.notify();
        id
    }

    pub fn cancel_voice_capture(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some(id) = self.active_voice_capture_id.take() {
            let cancelled = self.drafts.cancel_voice_capture(id);
            cx.notify();
            return cancelled;
        }
        false
    }

    pub fn complete_voice_capture(
        &mut self,
        capture_id: u64,
        transcript: &str,
        cx: &mut Context<Self>,
    ) -> VoiceDeliveryOutcome {
        let outcome = self.drafts.complete_voice_capture(capture_id, transcript);
        if self.active_voice_capture_id == Some(capture_id) {
            self.active_voice_capture_id = None;
        }
        cx.notify();
        outcome
    }

    // ---- Scoped Settings (`PTD-012`, `PTD-AT-04`) ----

    pub fn set_settings_scope(&mut self, scope: SettingScope, cx: &mut Context<Self>) {
        self.settings.select_scope(scope);
        cx.notify();
    }

    pub fn inject_next_settings_write_failure(&mut self, reason: impl Into<String>) {
        self.settings_fail_once_reason = Some(reason.into());
    }

    pub fn write_setting_value(
        &mut self,
        key: impl Into<String>,
        value: Value,
        cx: &mut Context<Self>,
    ) -> Result<Revision> {
        let target_scope = self.settings.active_scope().clone();
        let injected = self.settings_fail_once_reason.take();
        match self
            .settings
            .write_scoped(target_scope, key, value, None, injected.as_deref())
        {
            Ok(rev) => {
                cx.notify();
                Ok(rev)
            }
            Err(err) => {
                cx.notify();
                Err(err.into())
            }
        }
    }

    pub fn write_setting_all_environments(
        &mut self,
        key: impl Into<String>,
        value: Value,
        cx: &mut Context<Self>,
    ) -> BulkWriteReport {
        let key = key.into();
        let targets: Vec<EnvironmentId> = self.environments.keys().cloned().collect();
        let report = self.settings.write_all_environments(&targets, &key, value);
        self.last_bulk_report = Some(report.clone());
        cx.notify();
        report
    }

    pub fn retry_failed_setting_write(
        &mut self,
        target_scope: &SettingScope,
        cx: &mut Context<Self>,
    ) -> Result<Revision> {
        let rev = self.settings.retry_failed_write(target_scope, None)?;
        self.last_error = None;
        self.last_notice = Some(format!(
            "Retried setting write for {}",
            target_scope.display_label()
        ));
        cx.notify();
        Ok(rev)
    }

    pub fn reset_setting_key(&mut self, key: &str, cx: &mut Context<Self>) -> Result<Revision> {
        let scope = self.settings.active_scope().clone();
        let rev = self.settings.reset_key(&scope, key)?;
        cx.notify();
        Ok(rev)
    }

    // ---- Appearance & Live Theme (`PTD-013`, `PTD-AT-05`) ----

    pub fn set_theme_mode(
        &mut self,
        mode: AppearanceMode,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let mut next = self.appearance.active().clone();
        // An explicit side names the theme shown on it; Match System keeps the choice and
        // resolves the side each time the theme is applied.
        next.theme_name = match mode {
            AppearanceMode::Dark => builtin_preset_for_side(&next.theme_name, true).to_string(),
            AppearanceMode::Light => builtin_preset_for_side(&next.theme_name, false).to_string(),
            AppearanceMode::System => next.theme_name,
        };
        next.mode = mode;
        next.semantic_overrides = SemanticTokenOverrides::default();
        self.appearance.commit(next.clone())?;
        apply_appearance_to_theme(&next, window, cx);
        cx.notify();
        Ok(())
    }

    pub fn apply_theme_preset(
        &mut self,
        preset: &ThemePresetSpec,
        preview_only: bool,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let mut candidate: AppearanceConfig = self.appearance.active().clone();
        candidate.mode = preset.mode;
        candidate.theme_name = preset.id.to_string();
        candidate.semantic_overrides = preset.to_overrides();
        // A preset is the built-in theme path: while a design is active its palette would
        // hide the preset, so the preview shows the theme path and committing restores it.
        candidate.design.active = None;
        if preview_only {
            self.appearance.begin_preview(candidate)?;
        } else {
            if let Some(active) = self.appearance.design_selection().active.clone() {
                self.appearance.restore_design(
                    None,
                    Some(&active),
                    ActivationAuthority::user("settings.theme-preset"),
                )?;
            }
            self.appearance.commit(candidate)?;
        }
        let active = self.appearance.active().clone();
        apply_appearance_to_theme(&active, window, cx);
        cx.notify();
        Ok(())
    }

    pub fn cancel_theme_preview(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        self.appearance.cancel_preview();
        let active = self.appearance.active().clone();
        apply_appearance_to_theme(&active, window, cx);
        cx.notify();
    }

    pub fn commit_theme_preview(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.appearance.commit_preview()?;
        let active = self.appearance.active().clone();
        apply_appearance_to_theme(&active, window, cx);
        cx.notify();
        Ok(())
    }

    pub fn reset_appearance_to_defaults(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.appearance.reset_to_defaults()?;
        let active = self.appearance.active().clone();
        apply_appearance_to_theme(&active, window, cx);
        cx.notify();
        Ok(())
    }

    pub fn set_font_size(
        &mut self,
        font_size_px: f32,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let mut next = self.appearance.active().clone();
        next.font_size_px = font_size_px;
        self.appearance.commit(next.clone())?;
        apply_appearance_to_theme(&next, window, cx);
        cx.notify();
        Ok(())
    }

    pub fn set_code_font_size(
        &mut self,
        mono_font_size_px: f32,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let mut next = self.appearance.active().clone();
        next.mono_font_size_px = mono_font_size_px;
        self.appearance.commit(next.clone())?;
        apply_appearance_to_theme(&next, window, cx);
        cx.notify();
        Ok(())
    }

    pub fn set_terminal_font_size(
        &mut self,
        terminal_font_size_px: f32,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let mut next = self.appearance.active().clone();
        next.terminal_font_size_px = terminal_font_size_px;
        self.appearance.commit(next.clone())?;
        apply_appearance_to_theme(&next, window, cx);
        cx.notify();
        Ok(())
    }

    // ---- Editable Keybindings (`P3-06 #7`) ----

    pub fn set_keybinding(
        &mut self,
        action_id: &str,
        chord: &str,
        context: Option<BindingContext>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.keybindings
            .set_binding(action_id, chord, context)
            .map_err(|e| anyhow!(e))?;
        bind_keys_from_store(cx, &self.keybindings);
        cx.notify();
        Ok(())
    }

    pub fn unassign_keybinding(&mut self, action_id: &str, cx: &mut Context<Self>) -> Result<()> {
        self.keybindings
            .unassign(action_id)
            .map_err(|e| anyhow!(e))?;
        bind_keys_from_store(cx, &self.keybindings);
        cx.notify();
        Ok(())
    }

    pub fn reset_keybinding(&mut self, action_id: &str, cx: &mut Context<Self>) -> Result<()> {
        self.keybindings
            .reset_action(action_id)
            .map_err(|e| anyhow!(e))?;
        bind_keys_from_store(cx, &self.keybindings);
        cx.notify();
        Ok(())
    }

    pub fn reset_all_keybindings(&mut self, cx: &mut Context<Self>) -> Result<()> {
        self.keybindings.reset_all().map_err(|e| anyhow!(e))?;
        bind_keys_from_store(cx, &self.keybindings);
        cx.notify();
        Ok(())
    }

    // ---- Native Theorem Auth & Account Isolation (`P3-03`, `P3-AT-07`, `P3-AT-08`) ----

    /// Start a cancellable off-UI-thread Theorem OAuth device sign-in flow scoped
    /// strictly to `(environment_id, origin)`.
    pub fn start_device_auth_flow(
        &mut self,
        environment_id: EnvironmentId,
        label: impl Into<String>,
        origin: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(prev_cancel) = self.active_auth_cancel.take() {
            prev_cancel.cancel();
        }
        let origin = origin.into();
        let label = label.into();
        let attempt_id = format!(
            "auth-{}",
            Self::fresh_idempotency_key(&environment_id).as_str()
        );
        let cancel = AuthCancellationToken::new();
        self.active_auth_cancel = Some(cancel.clone());
        self.active_auth_attempt = Some((environment_id.clone(), attempt_id.clone()));
        self.auth_state = AuthFlowState::RequestingCode {
            environment_id: environment_id.clone(),
            origin: origin.clone(),
            attempt_id: attempt_id.clone(),
        };
        cx.notify();

        let auth_client = self.auth_client.clone();
        let rt = Arc::clone(&self.runtime);
        let (tx, rx) = std::sync::mpsc::channel::<
            Result<AuthFlowEvent, (EnvironmentId, String, platinum_theorem::auth::AuthError)>,
        >();
        let env_bg = environment_id;
        let origin_bg = origin;
        let attempt_bg = attempt_id;

        rt.spawn(async move {
            let challenge = match auth_client.start_device_flow(&origin_bg).await {
                Ok(c) => c,
                Err(err) => {
                    let _ = tx.send(Err((env_bg, attempt_bg, err)));
                    return;
                }
            };
            let _ = tx.send(Ok(AuthFlowEvent::CodeIssued {
                environment_id: env_bg.clone(),
                origin: origin_bg.clone(),
                attempt_id: attempt_bg.clone(),
                user_code: challenge.user_code.clone(),
                verification_uri: challenge.verification_uri.clone(),
            }));
            match auth_client
                .poll_device_token(
                    env_bg.clone(),
                    &origin_bg,
                    attempt_bg.clone(),
                    &challenge,
                    &cancel,
                )
                .await
            {
                Ok(session) => {
                    let _ = tx.send(Ok(AuthFlowEvent::Completed { label, session }));
                }
                Err(err) => {
                    let _ = tx.send(Err((env_bg, attempt_bg, err)));
                }
            }
        });

        let task = cx.spawn(async move |this, cx| {
            loop {
                let mut done = false;
                while let Ok(ev) = rx.try_recv() {
                    let is_final = matches!(ev, Ok(AuthFlowEvent::Completed { .. }) | Err(_));
                    let _ = this.update(cx, |ctrl, cx| ctrl.apply_auth_event(ev, cx));
                    if is_final {
                        done = true;
                    }
                }
                if done {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(25))
                    .await;
            }
        });
        self._active_stream_tasks.push(task);
    }

    pub fn cancel_device_auth_flow(&mut self, cx: &mut Context<Self>) {
        if let Some(cancel) = self.active_auth_cancel.take() {
            cancel.cancel();
        }
        if let Some((env_id, _)) = self.active_auth_attempt.take() {
            self.auth_state = AuthFlowState::Cancelled {
                environment_id: env_id,
            };
        }
        cx.notify();
    }

    fn apply_auth_event(
        &mut self,
        event: Result<AuthFlowEvent, (EnvironmentId, String, platinum_theorem::auth::AuthError)>,
        cx: &mut Context<Self>,
    ) {
        match event {
            Ok(AuthFlowEvent::CodeIssued {
                environment_id,
                origin,
                attempt_id,
                user_code,
                verification_uri,
            }) => {
                if self.active_auth_attempt.as_ref()
                    == Some(&(environment_id.clone(), attempt_id.clone()))
                {
                    self.auth_state = AuthFlowState::AwaitingApproval {
                        environment_id,
                        origin,
                        attempt_id,
                        user_code,
                        verification_uri,
                    };
                    cx.notify();
                }
            }
            Ok(AuthFlowEvent::Completed { label, session }) => {
                // Only the attempt the user is waiting on may sign them in; a completion
                // from a cancelled or superseded attempt is dropped (`P3-AT-08`).
                if self.active_auth_attempt.as_ref()
                    != Some(&(session.environment_id.clone(), session.attempt_id.clone()))
                {
                    return;
                }
                self.active_auth_attempt = None;
                self.active_auth_cancel = None;
                // Scope isolation (`P3-AT-08`): the session is stored under its own environment.
                let env_id = session.environment_id.clone();
                let account_id = session.account_id.clone();
                let tenant = session.tenant.clone();
                let origin = session.origin.clone();
                let token = session.access_token.clone();
                self.authenticated_sessions.insert(env_id.clone(), session);
                let _ = self.onboarding.choose_theorem(env_id.as_str(), &origin);
                let _ = self.onboarding.mark_provider_ready();
                // The bootstrap runs off the UI thread (R5). It selects this environment only
                // when none is active, so a user who moved elsewhere meanwhile stays there.
                self.connect_environment_async(
                    env_id.clone(),
                    label,
                    origin,
                    Some(token),
                    false,
                    cx,
                );
                self.auth_state = AuthFlowState::Completed {
                    environment_id: env_id,
                    account_id,
                    tenant,
                };
                cx.notify();
            }
            Err((env_id, attempt_id, err)) => {
                if self.active_auth_attempt.as_ref() == Some(&(env_id.clone(), attempt_id)) {
                    self.active_auth_attempt = None;
                    self.active_auth_cancel = None;
                    self.auth_state = match err {
                        platinum_theorem::auth::AuthError::Cancelled => AuthFlowState::Cancelled {
                            environment_id: env_id,
                        },
                        platinum_theorem::auth::AuthError::Expired => AuthFlowState::Expired {
                            environment_id: env_id,
                        },
                        other => AuthFlowState::Failed {
                            environment_id: env_id,
                            message: other.to_string(),
                        },
                    };
                    cx.notify();
                }
            }
        }
    }

    pub fn revoke_account_session(
        &mut self,
        env_id: &EnvironmentId,
        account_id: &AccountId,
        cx: &mut Context<Self>,
    ) {
        let _ = self.auth_client.revoke_session_token(env_id, account_id);
        self.authenticated_sessions.remove(env_id);
        // A bootstrap still in flight for this environment belongs to the revoked session.
        self.next_connect_generation(env_id);
        self.notifications.clear_account(account_id);
        if let Some(env) = self.environments.get_mut(env_id) {
            env.available_accounts.retain(|a| a != account_id);
        }
        cx.notify();
    }

    // ---- Notifications & Native macOS Delivery (`P3-11`, `P3-AT-28`) ----

    pub fn active_account_id(&self) -> Option<AccountId> {
        self.active_environment
            .as_ref()
            .and_then(|eid| self.environments.get(eid))
            .map(|e| e.selected_account.clone())
    }

    pub fn activate_notification(&mut self, item_id: &str, cx: &mut Context<Self>) -> bool {
        let active_acct = self.active_account_id();
        let Some(target) = self
            .notifications
            .activate_item(item_id, active_acct.as_ref())
        else {
            return false;
        };
        self.notifications_open = false;
        self.select_thread(target.thread_key, cx);
        true
    }

    fn dispatch_macos_notification(&mut self, title: &str, body: &str) {
        // Non-blocking best-effort native macOS notification delivery when running outside unit tests.
        // Never fails an active run if notification permission is denied (`P3-11 #2`, `P3-AT-28`).
        if cfg!(test) || std::env::var_os("PLATINUM_DISABLE_OS_NOTIFICATIONS").is_some() {
            return;
        }
        let escaped_title = title.replace('\\', "\\\\").replace('"', "\\\"");
        let escaped_body = body.replace('\\', "\\\\").replace('"', "\\\"");
        let script =
            format!("display notification \"{escaped_body}\" with title \"{escaped_title}\"");
        self.runtime.spawn_blocking(move || {
            let _ = std::process::Command::new("/usr/bin/osascript")
                .args(["-e", &script])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        });
    }

    pub fn set_density(
        &mut self,
        density: DensityTier,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let mut next = self.appearance.active().clone();
        next.density = density;
        self.appearance.commit(next.clone())?;
        apply_appearance_to_theme(&next, window, cx);
        cx.notify();
        Ok(())
    }

    pub fn import_theme_json(
        &mut self,
        raw_json: &str,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> Result<ThemeImportOutcome> {
        let outcome = self.appearance.import_theme_json(raw_json)?;
        let cfg = self.appearance.active().clone();
        apply_appearance_to_theme(&cfg, window, cx);
        self.last_import_outcome = Some(outcome.clone());
        self.last_error = None;
        cx.notify();
        Ok(outcome)
    }

    pub fn export_theme_json(&self) -> Result<String> {
        Ok(self.appearance.export_theme_json()?)
    }

    // ---- Design recipes (SPEC-THEOREM-DESIGN-LAB-1.0 `DL-008`, `DL-010`) ----

    /// Theorem's Pattern Language service for the active environment (`PL-001`), with the
    /// destination its calls go to. The Lab calls the same registered operations an agent
    /// does, over the native tool route; with no connected environment there is no service
    /// to call, and the refusal says so.
    pub fn pattern_language_client(
        &self,
    ) -> Result<(PatternLanguageClient, PatternLanguageDestination)> {
        let environment_id = self.active_environment.as_ref().ok_or_else(|| {
            anyhow!("no Theorem environment is connected; Pattern Language runs in Theorem")
        })?;
        let client = PatternLanguageClient::new(self.connected_client(environment_id)?);
        let destination = self
            .pattern_language_destination()
            .ok_or_else(|| anyhow!("environment `{environment_id}` not connected"))?;
        Ok((client, destination))
    }

    /// Where Pattern Language calls go now: the active environment, its server and the
    /// connection generation. `None` with no connected environment.
    pub fn pattern_language_destination(&self) -> Option<PatternLanguageDestination> {
        let environment_id = self.active_environment.as_ref()?;
        let environment = self.environments.get(environment_id)?;
        Some(PatternLanguageDestination {
            environment_id: environment_id.clone(),
            label: environment.label.clone(),
            base_url: environment.base_url.clone(),
            generation: self.connection_generation(environment_id),
        })
    }

    /// Show the Design Lab. Every route (menu, keybinding, command palette, Settings) comes
    /// here. Panels, terminal processes and drafts stay as they are.
    pub fn open_design_lab(&mut self, cx: &mut Context<Self>) {
        self.notifications_open = false;
        self.command_palette_open = false;
        self.active_surface = ActiveSurface::DesignLab;
        cx.notify();
    }
    //
    // Staging, activation and restore change what the workbench may paint, so each one
    // re-applies the theme. Publishing, saving patterns and export/import change only the
    // library and are called on `self.appearance` directly.

    /// Validate and stage `recipe` as the Design Lab candidate. `Specimen` scope leaves the
    /// workbench as it is; `Workbench` scope previews the candidate on the real workbench.
    /// A refused recipe leaves the previous candidate and everything shown unchanged.
    pub fn stage_design(
        &mut self,
        name: &str,
        recipe: dl::Recipe,
        scope: PreviewScope,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> Result<(), DesignRefusal> {
        let was_workbench = self.workbench_preview_active();
        self.appearance.stage_design(name, recipe, scope)?;
        if was_workbench || scope == PreviewScope::Workbench {
            let active = self.appearance.active().clone();
            apply_appearance_to_theme(&active, window, cx);
        }
        cx.notify();
        Ok(())
    }

    /// Drop the Design Lab candidate and any workbench preview of it.
    pub fn cancel_design_preview(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let was_workbench = self.workbench_preview_active();
        self.appearance.cancel_design_preview();
        if was_workbench {
            let active = self.appearance.active().clone();
            apply_appearance_to_theme(&active, window, cx);
        }
        cx.notify();
    }

    /// Leave Settings, Devices or the Design Lab for the conversation (or Home). A workbench
    /// preview belongs to the Lab, so leaving the Lab keeps the candidate as a specimen
    /// preview and the workbench returns to the committed appearance.
    pub fn leave_focused_surface(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        if self.active_surface == ActiveSurface::DesignLab {
            self.end_lab_workbench_preview(window, cx);
        }
        self.active_surface = if self.active_thread.is_some() {
            ActiveSurface::Thread
        } else {
            ActiveSurface::Home
        };
        cx.notify();
    }

    /// The person left the Design Lab: a workbench preview chosen there goes back to the
    /// specimens and the workbench returns to the committed appearance. Every path out of
    /// the Lab ends here (Back and Escape directly; the menu, palette and sidebar through
    /// the workbench's surface observer). A preview staged on the workbench from outside
    /// the Lab, as an agent's late preview is, is not the Lab's and stays.
    pub fn end_lab_workbench_preview(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if self.workbench_preview_active()
            && let Some(candidate) = self.appearance.design_candidate().cloned()
        {
            let _ = self.stage_design(
                &candidate.design.name,
                candidate.design.recipe,
                PreviewScope::Specimen,
                window,
                cx,
            );
        }
    }

    /// True while a design candidate is previewed on the whole workbench.
    pub fn workbench_preview_active(&self) -> bool {
        self.appearance
            .design_candidate()
            .is_some_and(|c| c.scope == PreviewScope::Workbench)
    }

    /// Make a published revision active against the base the caller saw.
    pub fn activate_design(
        &mut self,
        revision: &str,
        expected_base: Option<&str>,
        authority: ActivationAuthority,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> Result<ActivationReceipt, DesignRefusal> {
        let receipt = self
            .appearance
            .activate_design(revision, expected_base, authority)?;
        let active = self.appearance.active().clone();
        apply_appearance_to_theme(&active, window, cx);
        cx.notify();
        Ok(receipt)
    }

    /// Return to a published revision, or to the built-in theme path with `None`. Works
    /// even when the active design no longer resolves.
    pub fn restore_design(
        &mut self,
        target: Option<&str>,
        expected_base: Option<&str>,
        authority: ActivationAuthority,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> Result<ActivationReceipt, DesignRefusal> {
        let receipt = self
            .appearance
            .restore_design(target, expected_base, authority)?;
        let active = self.appearance.active().clone();
        apply_appearance_to_theme(&active, window, cx);
        cx.notify();
        Ok(receipt)
    }

    /// Preview, on the whole workbench, the design a shared scope selected in Theorem. The
    /// store refuses it unless the recipe is the program that scope selected (closeout
    /// step 3); nothing is committed.
    pub fn preview_authorized_design(
        &mut self,
        desired: &AuthorizedDesign,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> Result<(), DesignRefusal> {
        self.appearance.stage_authorized(desired)?;
        let active = self.appearance.active().clone();
        apply_appearance_to_theme(&active, window, cx);
        cx.notify();
        Ok(())
    }

    /// Commit the design a shared scope selected, against the base the caller saw, and
    /// read it back from storage. The store stays the only presentation owner; the receipt
    /// says whether storage holds what was written.
    pub fn apply_authorized_design(
        &mut self,
        desired: &AuthorizedDesign,
        expected_base: Option<&str>,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> Result<ApplyReceipt, DesignRefusal> {
        let receipt = self.appearance.apply_authorized(desired, expected_base)?;
        let active = self.appearance.active().clone();
        apply_appearance_to_theme(&active, window, cx);
        cx.notify();
        Ok(receipt)
    }

    /// Tell the appearance owner which host capabilities designs can use (for example
    /// `backdrop`) and whether reduced transparency is on. Nothing is re-applied when
    /// both are unchanged, so the launcher can report the host as often as it checks it.
    pub fn set_design_environment(
        &mut self,
        capabilities: BTreeSet<String>,
        reduced_transparency: bool,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let current = self.appearance.design_options();
        if current.capabilities == capabilities
            && current.reduced_transparency == reduced_transparency
        {
            return;
        }
        self.appearance
            .set_design_environment(capabilities, reduced_transparency);
        let active = self.appearance.active().clone();
        apply_appearance_to_theme(&active, window, cx);
        cx.notify();
    }

    // ---- Onboarding (`PTD-016`, `PTD-AT-13`) ----

    pub fn configure_onboarding_helper(
        &mut self,
        ownership: HelperOwnership,
        leave_background: bool,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.onboarding
            .configure_helper(ownership, leave_background)?;
        cx.notify();
        Ok(())
    }

    pub fn complete_onboarding(&mut self, cx: &mut Context<Self>) -> Result<()> {
        self.onboarding.complete()?;
        self.active_surface = ActiveSurface::Home;
        cx.notify();
        Ok(())
    }

    // ---- Panels (`PTD-018`, `PTD-AT-10`) ----

    pub fn open_panel(
        &mut self,
        kind: KnownPanelKind,
        title: impl Into<String>,
        resource_ref: ResourceRef,
        cx: &mut Context<Self>,
    ) -> Result<PlacementId> {
        let env_id = self
            .active_environment
            .clone()
            .unwrap_or_else(|| EnvironmentId::new("local"));
        let placement_id = PlacementId::new(format!(
            "placement-{}",
            self.panels.placements().count() + 1
        ));
        self.panels.open_placement(PanelPlacement {
            placement_id: placement_id.clone(),
            environment_id: env_id,
            resource_ref,
            kind,
            title: title.into(),
            open: true,
        })?;
        cx.notify();
        Ok(placement_id)
    }

    pub fn close_panel(
        &mut self,
        placement_id: &PlacementId,
        cx: &mut Context<Self>,
    ) -> Result<bool> {
        let closed = self.panels.close_placement(placement_id)?;
        if self.terminal_placement.as_ref() == Some(placement_id) {
            self.terminal_drawer_open = false;
            self.terminal_placement = None;
            self._terminal_poll_task = None;
            if let Some(ref session_id) = self.active_terminal {
                let _ = self.terminals.detach(session_id, placement_id.as_str());
            }
        }
        cx.notify();
        Ok(closed)
    }

    pub fn unknown_panels(&self) -> Vec<UnknownPanelRecord> {
        self.panels.unknown_panels().cloned().collect()
    }

    // ---- Persistent OS PTY Terminal (`PTD-019`, `PTD-AT-12`) ----

    fn ensure_terminal_poll_task(&mut self, cx: &mut Context<Self>) {
        if self._terminal_poll_task.is_some() {
            return;
        }
        self._terminal_poll_task = Some(cx.spawn(async move |this, cx| {
            let mut last_offset = 0u64;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
                let keep_going = this
                    .update(cx, |ctrl, cx| {
                        if !ctrl.terminal_drawer_open {
                            return false;
                        }
                        if let Some(snap) = ctrl.active_terminal_snapshot()
                            && snap.offset_end != last_offset
                        {
                            last_offset = snap.offset_end;
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
    }

    pub fn open_terminal(
        &mut self,
        cwd: PathBuf,
        rows: u16,
        cols: u16,
        cx: &mut Context<Self>,
    ) -> Result<TerminalSessionSnapshot> {
        let snap = self.terminals.open(rows, cols, &[], Some(&cwd))?;
        let res = ResourceRef::new(format!("theorem.terminal/{}", snap.session_id.as_str()));
        let placement_id = self.open_panel(
            KnownPanelKind::Terminal,
            format!("Terminal ({})", cwd.display()),
            res,
            cx,
        )?;
        self.terminals
            .attach(&snap.session_id, placement_id.as_str())?;
        self.active_terminal = Some(snap.session_id.clone());
        self.terminal_placement = Some(placement_id);
        self.terminal_cwd_label = cwd
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("workspace")
            .to_string();
        self.terminal_drawer_open = true;
        self.ensure_terminal_poll_task(cx);
        self.rebuild_live_topology();
        cx.notify();
        Ok(snap)
    }

    /// Write raw keyboard bytes directly to the live OS PTY (direct terminal typing,
    /// Enter, Backspace, Ctrl+C, Paste) without a separate input box.
    pub fn send_terminal_bytes(&mut self, bytes: &[u8], cx: &mut Context<Self>) -> Result<()> {
        let Some(ref session_id) = self.active_terminal else {
            return Err(anyhow!("no active terminal session"));
        };
        let snap = self.terminals.snapshot(session_id)?;
        self.terminals
            .write_input(session_id, Some(snap.epoch), None, bytes)?;
        cx.notify();
        Ok(())
    }

    /// Resize the active OS PTY automatically when the terminal pane changes size.
    pub fn resize_terminal_for_pane(
        &mut self,
        width_px: f32,
        height_px: f32,
        cx: &mut Context<Self>,
    ) {
        let Some(ref session_id) = self.active_terminal else {
            return;
        };
        let cols = ((width_px - 24.0) / 7.8).floor().clamp(40.0, 220.0) as u16;
        let rows = ((height_px - 24.0) / 18.0).floor().clamp(6.0, 80.0) as u16;
        if let Ok(snap) = self.terminals.snapshot(session_id)
            && (snap.rows != rows || snap.cols != cols)
        {
            let _ = self.terminals.resize(session_id, rows, cols);
            cx.notify();
        }
    }

    pub fn send_terminal_command(&mut self, command: &str, cx: &mut Context<Self>) -> Result<()> {
        let Some(ref session_id) = self.active_terminal else {
            return Err(anyhow!("no active terminal session"));
        };
        let snap = self.terminals.snapshot(session_id)?;
        self.terminals
            .send_line(session_id, Some(snap.epoch), command)?;
        cx.notify();
        Ok(())
    }

    pub fn resize_active_terminal(
        &mut self,
        rows: u16,
        cols: u16,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let Some(ref session_id) = self.active_terminal else {
            return Err(anyhow!("no active terminal session"));
        };
        self.terminals.resize(session_id, rows, cols)?;
        cx.notify();
        Ok(())
    }

    pub fn detach_terminal_pane(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let attachment = self
            .terminal_placement
            .as_ref()
            .map(|p| p.as_str().to_string())
            .unwrap_or_else(|| "terminal-pane".to_string());
        if let Some(ref placement) = self.terminal_placement.clone() {
            let _ = self.panels.close_placement(placement);
        }
        if let Some(ref session_id) = self.active_terminal {
            self.terminals.detach(session_id, &attachment)?;
        }
        self.terminal_drawer_open = false;
        self.terminal_placement = None;
        self._terminal_poll_task = None;
        cx.notify();
        Ok(())
    }

    pub fn reattach_terminal_pane(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<TerminalSessionSnapshot> {
        let Some(ref session_id) = self.active_terminal.clone() else {
            return Err(anyhow!("no terminal session to reattach"));
        };
        let res = ResourceRef::new(format!("theorem.terminal/{}", session_id.as_str()));
        let placement_id = self.open_panel(KnownPanelKind::Terminal, "Terminal", res, cx)?;
        let snap = self.terminals.attach(session_id, placement_id.as_str())?;
        self.terminal_placement = Some(placement_id);
        self.terminal_drawer_open = true;
        self.ensure_terminal_poll_task(cx);
        cx.notify();
        Ok(snap)
    }

    pub fn terminate_terminal_process(&mut self, cx: &mut Context<Self>) -> Result<()> {
        if let Some(ref session_id) = self.active_terminal.clone() {
            self.terminals.terminate(session_id)?;
        }
        if let Some(ref placement) = self.terminal_placement.clone() {
            let _ = self.panels.close_placement(placement);
        }
        self.terminal_drawer_open = false;
        self.terminal_placement = None;
        self._terminal_poll_task = None;
        cx.notify();
        Ok(())
    }

    pub fn active_terminal_snapshot(&self) -> Option<TerminalSessionSnapshot> {
        self.active_terminal
            .as_ref()
            .and_then(|id| self.terminals.snapshot(id).ok())
    }

    // ---- Multi-Repository Git & Review (`PTD-017`, `PTD-020`, `PTD-021`, `PTD-AT-11`, `PTD-AT-14`) ----

    pub fn register_workspace_paths(&mut self, paths: &[PathBuf]) -> Result<()> {
        let mut repos = Vec::new();
        for (ix, path) in paths.iter().enumerate() {
            let label = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("repo")
                .to_string();
            let repo_id = RepositoryId::new(format!("repo-{ix}-{label}"));
            let root_id = self.files.admit_root(AdmittedRoot {
                root_id: RootId::new(format!("project-{ix}-{label}")),
                environment_id: EnvironmentId::new("local"),
                domain: FileRootDomain::ProjectCheckout,
                label: label.clone(),
                root_path: path.clone(),
                read_only: false,
                revoked: false,
            });
            if self.active_file_root.is_none() {
                self.active_file_root = Some(root_id);
            }
            repos.push(RepositoryRoot {
                repository_id: repo_id,
                label,
                path: path.clone(),
                is_primary: ix == 0,
            });
        }
        self.workspace_repos = repos;
        if self.selected_repo_id.is_none() {
            self.selected_repo_id = self
                .workspace_repos
                .first()
                .map(|r| r.repository_id.clone());
        }
        self.refresh_repo_diffs_sync()
    }

    /// Unregister a repository root without touching files on disk (`PTD-017`).
    pub fn unregister_workspace_repo(&mut self, repo_id: &RepositoryId, cx: &mut Context<Self>) {
        self.workspace_repos.retain(|r| &r.repository_id != repo_id);
        self.repo_diffs.remove(repo_id);
        if self.selected_repo_id.as_ref() == Some(repo_id) {
            self.selected_repo_id = self
                .workspace_repos
                .first()
                .map(|r| r.repository_id.clone());
        }
        cx.notify();
    }

    /// Refresh Git diffs, statuses, and branches asynchronously off the GPUI UI thread (`F11`, `P4-AT-21`).
    ///
    /// Uses a monotonic `git_refresh_gen` fence so slow stale refreshes cannot overwrite newer state.
    pub fn refresh_repo_diffs_async(&mut self, cx: &mut Context<Self>) {
        self.git_refresh_gen += 1;
        let expected_gen = self.git_refresh_gen;
        let specs: Vec<(RepositoryId, String, PathBuf)> = self
            .workspace_repos
            .iter()
            .map(|r| (r.repository_id.clone(), r.label.clone(), r.path.clone()))
            .collect();
        let (tx, rx) = std::sync::mpsc::channel();
        self.runtime.spawn_blocking(move || {
            // Git plumbing only: the review drafts file belongs to `self.scm`.
            let scm = ScmService::new();
            let groups = scm.multi_repo_diffs(&specs);
            let mut statuses = BTreeMap::new();
            let mut branches = BTreeMap::new();
            for (rid, _, path) in &specs {
                if let Ok(st) = scm.status(path) {
                    statuses.insert(rid.clone(), st);
                }
                if let Ok(br) = scm.list_branches(path) {
                    branches.insert(rid.clone(), br);
                }
            }
            let _ = tx.send((groups, statuses, branches));
        });

        let task = cx.spawn(async move |weak, cx| {
            let outcome = loop {
                match rx.try_recv() {
                    Ok(res) => break Some(res),
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => break None,
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        cx.background_executor()
                            .timer(Duration::from_millis(16))
                            .await;
                    }
                }
            };
            let _ = weak.update(cx, |ctrl, cx| {
                if ctrl.git_refresh_gen != expected_gen {
                    return;
                }
                if let Some((Ok(groups), statuses, branches)) = outcome {
                    let mut map = BTreeMap::new();
                    for group in groups {
                        map.insert(group.repository_id.clone(), group);
                    }
                    ctrl.repo_diffs = map;
                    ctrl.repo_statuses = statuses;
                    ctrl.repo_branches = branches;
                    cx.notify();
                }
            });
        });
        self._active_stream_tasks.push(task);
    }

    pub fn refresh_repo_diffs(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let res = self.refresh_repo_diffs_sync();
        cx.notify();
        res
    }

    fn refresh_repo_diffs_sync(&mut self) -> Result<()> {
        let specs: Vec<(RepositoryId, String, PathBuf)> = self
            .workspace_repos
            .iter()
            .map(|r| (r.repository_id.clone(), r.label.clone(), r.path.clone()))
            .collect();
        let groups = self.scm.multi_repo_diffs(&specs)?;
        let mut map = BTreeMap::new();
        for group in groups {
            map.insert(group.repository_id.clone(), group);
        }
        self.repo_diffs = map;

        let mut statuses = BTreeMap::new();
        let mut branches = BTreeMap::new();
        for (rid, _, path) in &specs {
            if let Ok(st) = self.scm.status(path) {
                statuses.insert(rid.clone(), st);
            }
            if let Ok(br) = self.scm.list_branches(path) {
                branches.insert(rid.clone(), br);
            }
        }
        self.repo_statuses = statuses;
        self.repo_branches = branches;
        Ok(())
    }

    pub fn toggle_file_selection(
        &mut self,
        repo_id: &RepositoryId,
        rel_path: &str,
        cx: &mut Context<Self>,
    ) {
        let prefix = format!("{}::", repo_id.as_str());
        let key = format!("{prefix}{rel_path}");
        if !self.selected_file_keys.remove(&key) {
            self.selected_hunk_keys.retain(|k| !k.starts_with(&prefix));
            self.selected_file_keys.insert(key);
        }
        cx.notify();
    }

    /// Commit ONLY selected whole files inside one repository while preserving
    /// excluded files' staged index patches AND unstaged worktree edits (`P3-AT-24`).
    pub fn commit_selected_files_direct(
        &mut self,
        repo_id: &RepositoryId,
        message: impl Into<String>,
        cx: &mut Context<Self>,
    ) -> Result<String> {
        let repo = self
            .workspace_repos
            .iter()
            .find(|r| &r.repository_id == repo_id)
            .ok_or_else(|| anyhow!("repository `{repo_id}` not registered"))?
            .clone();
        let prefix = format!("{}::", repo_id.as_str());
        let selected_paths: Vec<String> = self
            .selected_file_keys
            .iter()
            .filter_map(|k| k.strip_prefix(&prefix).map(str::to_string))
            .collect();
        if selected_paths.is_empty() {
            let msg = "Select at least one file to commit.".to_string();
            self.last_git_error = Some(msg.clone());
            cx.notify();
            return Err(anyhow!(msg));
        }
        let expected_head = self
            .repo_statuses
            .get(repo_id)
            .map(|s| s.head.clone())
            .or_else(|| self.repo_diffs.get(repo_id).map(|g| g.head.clone()))
            .unwrap_or_default();
        let msg_str = message.into();
        let prepared = PreparedFileCommit {
            repository_root: repo.path,
            expected_head,
            selected_paths,
            message: msg_str.clone(),
        };
        match self.scm.confirm_file_commit(&prepared) {
            Ok(commit_oid) => {
                self.selected_file_keys.retain(|k| !k.starts_with(&prefix));
                self.last_git_error = None;
                self.last_git_status = Some(format!(
                    "Committed {} ({msg_str})",
                    &commit_oid[..8.min(commit_oid.len())]
                ));
                let _ = self.refresh_repo_diffs_sync();
                cx.notify();
                Ok(commit_oid)
            }
            Err(err) => {
                self.last_git_error = Some(err.to_string());
                cx.notify();
                Err(err.into())
            }
        }
    }

    pub fn checkout_repo_branch(
        &mut self,
        repo_id: &RepositoryId,
        branch_name: &str,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let repo = self
            .workspace_repos
            .iter()
            .find(|r| &r.repository_id == repo_id)
            .ok_or_else(|| anyhow!("repository `{repo_id}` not registered"))?
            .clone();
        match self.scm.checkout_branch(&repo.path, branch_name) {
            Ok(()) => {
                self.last_git_error = None;
                self.last_git_status = Some(format!("Switched {} to `{branch_name}`", repo.label));
                let _ = self.refresh_repo_diffs_sync();
                cx.notify();
                Ok(())
            }
            Err(err) => {
                self.last_git_error = Some(err.to_string());
                cx.notify();
                Err(err.into())
            }
        }
    }

    /// Jump directly from a Git diff file/hunk into `FilesView` (`P3-10`).
    pub fn open_repo_file_in_files_view(
        &mut self,
        repo_id: &RepositoryId,
        rel_path: &str,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let repo = self
            .workspace_repos
            .iter()
            .find(|r| &r.repository_id == repo_id)
            .ok_or_else(|| anyhow!("repository `{repo_id}` not registered"))?
            .clone();
        let canon = std::fs::canonicalize(&repo.path).unwrap_or_else(|_| repo.path.clone());
        let root_id = self
            .files
            .catalog
            .active_roots()
            .into_iter()
            .find(|r| r.root_path == canon)
            .map(|r| r.root_id.clone())
            .unwrap_or_else(|| {
                self.admit_file_root(
                    EnvironmentId::new("local"),
                    FileRootDomain::ProjectCheckout,
                    repo.label.clone(),
                    repo.path.clone(),
                    false,
                    cx,
                )
            });
        self.open_file_in_editor(&root_id, rel_path, cx)
    }

    pub fn toggle_hunk_selection(
        &mut self,
        repo_id: &RepositoryId,
        hunk_idx: usize,
        cx: &mut Context<Self>,
    ) {
        let prefix = format!("{}::", repo_id.as_str());
        let key = format!("{prefix}{hunk_idx}");
        if !self.selected_hunk_keys.remove(&key) {
            self.selected_file_keys.retain(|k| !k.starts_with(&prefix));
            self.selected_hunk_keys.insert(key);
        }
        cx.notify();
    }

    pub fn prepare_selected_hunk_commit(
        &mut self,
        repo_id: &RepositoryId,
        message: impl Into<String>,
        cx: &mut Context<Self>,
    ) -> Result<PreparedHunkCommit> {
        let repo = self
            .workspace_repos
            .iter()
            .find(|r| &r.repository_id == repo_id)
            .ok_or_else(|| anyhow!("repository `{repo_id}` not registered"))?;
        let group = self
            .repo_diffs
            .get(repo_id)
            .ok_or_else(|| anyhow!("no diff loaded for `{repo_id}`"))?;

        let selected: Vec<ScmHunk> = group
            .hunks
            .iter()
            .enumerate()
            .filter(|(ix, _)| {
                let key = format!("{}::{ix}", repo_id.as_str());
                self.selected_hunk_keys.contains(&key)
            })
            .map(|(_, h)| h.clone())
            .collect();

        let prepared = self
            .scm
            .prepare_hunk_commit(&repo.path, selected, message)?;
        self.prepared_commit = Some(prepared.clone());
        self.last_git_error = None;
        cx.notify();
        Ok(prepared)
    }

    pub fn confirm_selected_hunk_commit(&mut self, cx: &mut Context<Self>) -> Result<String> {
        let Some(prepared) = self.prepared_commit.clone() else {
            return Err(anyhow!("no prepared hunk commit"));
        };
        let message = prepared.message.clone();
        match self.scm.confirm_hunk_commit(&prepared) {
            Ok(commit_oid) => {
                self.prepared_commit = None;
                self.selected_hunk_keys.clear();
                self.last_git_error = None;
                self.last_git_status = Some(format!(
                    "Committed {} ({message})",
                    &commit_oid[..8.min(commit_oid.len())]
                ));
                let _ = self.refresh_repo_diffs_sync();
                cx.notify();
                Ok(commit_oid)
            }
            Err(err) => {
                let msg = match &err {
                    ScmError::StaleHead {
                        repo,
                        expected,
                        actual,
                    } => {
                        format!(
                            "Stale HEAD detected on `{repo}` (expected {expected}, actual {actual}); refresh and re-prepare commit"
                        )
                    }
                    other => other.to_string(),
                };
                self.last_git_error = Some(msg);
                cx.notify();
                Err(err.into())
            }
        }
    }

    /// Direct single-step selected-hunk commit anchored to the exact `HEAD` the
    /// user reviewed in `repo_diffs`. Still enforces stale-HEAD CAS refusal if
    /// repository `HEAD` moved since the diff was reviewed (`PTD-020`, `PTD-AT-11`).
    pub fn commit_selected_hunks_direct(
        &mut self,
        repo_id: &RepositoryId,
        message: impl Into<String>,
        cx: &mut Context<Self>,
    ) -> Result<String> {
        let repo = self
            .workspace_repos
            .iter()
            .find(|r| &r.repository_id == repo_id)
            .ok_or_else(|| anyhow!("repository `{repo_id}` not registered"))?;
        let group = self
            .repo_diffs
            .get(repo_id)
            .ok_or_else(|| anyhow!("no diff loaded for `{repo_id}`"))?;

        let selected: Vec<ScmHunk> = group
            .hunks
            .iter()
            .enumerate()
            .filter(|(ix, _)| {
                let key = format!("{}::{ix}", repo_id.as_str());
                self.selected_hunk_keys.contains(&key)
            })
            .map(|(_, h)| h.clone())
            .collect();

        if selected.is_empty() {
            let msg = "Select at least one hunk to commit.".to_string();
            self.last_git_error = Some(msg.clone());
            cx.notify();
            return Err(anyhow!(msg));
        }

        let msg_str = message.into();
        let prepared = PreparedHunkCommit {
            repository_root: repo.path.clone(),
            expected_head: group.head.clone(),
            selected_hunks: selected,
            message: msg_str,
        };
        self.prepared_commit = Some(prepared);
        self.confirm_selected_hunk_commit(cx)
    }

    pub fn add_review_draft(
        &mut self,
        repo_id: RepositoryId,
        file_path: impl Into<String>,
        line: u32,
        body: impl Into<String>,
        cx: &mut Context<Self>,
    ) -> Result<AnchoredReviewDraft> {
        let repo = self
            .workspace_repos
            .iter()
            .find(|r| r.repository_id == repo_id)
            .ok_or_else(|| anyhow!("unknown repository `{repo_id}`"))?;
        let status = self.scm.status(&repo.path)?;
        let count = self.scm.review_drafts().count();
        let draft = AnchoredReviewDraft {
            draft_id: format!("review-{}", count + 1),
            repository_id: repo_id,
            base_head: status.head.clone(),
            head_sha: status.head,
            path: file_path.into(),
            side: ReviewSide::New,
            line,
            body: body.into(),
            stale: false,
        };
        self.scm.upsert_review_draft(draft.clone());
        cx.notify();
        Ok(draft)
    }

    pub fn check_review_drafts_staleness(&mut self, cx: &mut Context<Self>) {
        let repos = self.workspace_repos.clone();
        for repo in repos {
            if let Ok(status) = self.scm.status(&repo.path) {
                self.scm
                    .reconcile_review_head(&repo.repository_id, &status.head);
            }
        }
        cx.notify();
    }

    pub fn reanchor_review_draft(&mut self, draft_id: &str, cx: &mut Context<Self>) {
        let repo_id = self
            .scm
            .review_drafts()
            .find(|d| d.draft_id == draft_id)
            .map(|d| d.repository_id.clone());
        if let Some(repo_id) = repo_id
            && let Some(repo) = self
                .workspace_repos
                .iter()
                .find(|r| r.repository_id == repo_id)
            && let Ok(status) = self.scm.status(&repo.path)
        {
            self.scm.reanchor_review_draft(draft_id, status.head);
            cx.notify();
        }
    }

    // ---- Devices & Runtimes Topology (`T3 map + Theorem theorem-apps`) ----

    /// Synchronize the live Devices & Runtimes topology graph with the local Mac,
    /// connected Theorem environments, attached repositories, and active threads,
    /// while preserving any cataloged cloud/edge resources (Fly Machines,
    /// Cloudflare Durable Objects, Sprites).
    pub fn rebuild_live_topology(&mut self) {
        let existing_edge_routes: BTreeMap<ResourceNodeId, Vec<TransportRoute>> = self
            .topology
            .nodes
            .iter()
            .filter(|n| n.id.as_str().starts_with("edge:env:"))
            .map(|n| (n.id.clone(), n.routes.clone()))
            .collect();
        let existing_extra_nodes: Vec<RuntimeNode> = self
            .topology
            .nodes
            .iter()
            .filter(|n| {
                !n.id.as_str().starts_with("device:this-mac")
                    && !n.id.as_str().starts_with("edge:env:")
            })
            .cloned()
            .collect();
        let existing_extra_edges: Vec<TopologyEdge> = self
            .topology
            .edges
            .iter()
            .filter(|e| !e.id.starts_with("auto-"))
            .cloned()
            .collect();

        let mac_id = ResourceNodeId::new("device:this-mac");
        let repo_names: Vec<String> = self
            .workspace_repos
            .iter()
            .map(|r| r.label.clone())
            .collect();
        let project_names: Vec<String> = self.catalog.projects().map(|p| p.title.clone()).collect();
        let active_pty_count =
            usize::from(self.active_terminal_snapshot().is_some_and(|s| s.alive));

        let mut nodes = vec![RuntimeNode {
            id: mac_id.clone(),
            label: "This Mac".to_string(),
            subtitle: format!(
                "{} {} · {} {}",
                std::env::consts::OS,
                std::env::consts::ARCH,
                repo_names.len(),
                if repo_names.len() == 1 {
                    "repository"
                } else {
                    "repositories"
                }
            ),
            environment_id: None,
            kind: RuntimeNodeKind::PersonalComputer {
                os: format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
                is_this_device: true,
                local_projects: project_names,
                active_sessions: active_pty_count,
                capabilities: vec![
                    "Native terminal (PTY)".to_string(),
                    "Local Git repositories".to_string(),
                    "Desktop window".to_string(),
                ],
            },
            observation: ObservationState::LiveConnected {
                detail: "Current device".to_string(),
            },
            desired_state_label: None,
            operation_state: ResourceOperationState::Idle,
            routes: vec![],
            attached_repos: repo_names.clone(),
            technical_details: vec![
                (
                    "Host role".to_string(),
                    "Primary desktop client".to_string(),
                ),
                (
                    "Profile path".to_string(),
                    self.profile_dir.display().to_string(),
                ),
            ],
        }];

        let mut edges = Vec::new();
        for env in self.environments.values() {
            let edge_node_id = ResourceNodeId::new(format!("edge:env:{}", env.environment_id));
            let audit = env.client.audit_snapshot();
            let env_threads: Vec<String> = self
                .catalog
                .all_threads()
                .filter(|t| t.key.environment_id == env.environment_id && !t.archived)
                .map(|t| t.title.clone())
                .collect();
            let is_local_host = env.environment_id.as_str() == "local";
            let paired_host_id = existing_extra_nodes.iter().find_map(|n| {
                if matches!(n.kind, RuntimeNodeKind::PersonalComputer { .. })
                    && n.environment_id.as_ref() == Some(&env.environment_id)
                {
                    Some(n.id.clone())
                } else {
                    None
                }
            });
            let edge_label = if paired_host_id.is_some() && !env.label.contains("Edge") {
                format!("{} Edge", env.label)
            } else {
                env.label.clone()
            };
            let primary_route_kind = if is_local_host {
                RouteKind::Loopback
            } else if paired_host_id.is_some() {
                RouteKind::Tailscale
            } else {
                RouteKind::Https
            };
            let primary_route_label = match primary_route_kind {
                RouteKind::Loopback => "Local",
                RouteKind::Tailscale => "Tailscale",
                _ => "HTTPS",
            };
            let conn_state = self.supervisor.get(&env.environment_id);
            let observation = match conn_state.map(|c| c.transport) {
                Some(TransportHealth::Connected) => ObservationState::LiveConnected {
                    detail: primary_route_label.to_string(),
                },
                Some(TransportHealth::Reconnecting) => ObservationState::RecordedObservation {
                    status_label: "Reconnecting".to_string(),
                    observed_label: "moments ago".to_string(),
                },
                _ => ObservationState::ConfiguredOnly,
            };

            let mut routes = vec![TransportRoute {
                route_id: format!("route-{}-primary", env.environment_id),
                kind: primary_route_kind,
                label: primary_route_label.to_string(),
                endpoint: env.base_url.clone(),
                verification: RouteVerification::InUse,
            }];
            // Preserve any real additional configured/observed routes on this node
            // (never fabricate synthetic unconfigured LAN/relay routes).
            if let Some(prev_routes) = existing_edge_routes.get(&edge_node_id) {
                for extra in prev_routes {
                    if !routes.iter().any(|r| r.route_id == extra.route_id) {
                        routes.push(extra.clone());
                    }
                }
                if let Some(in_use_id) = prev_routes
                    .iter()
                    .find(|r| matches!(r.verification, RouteVerification::InUse))
                    .map(|r| r.route_id.clone())
                    && in_use_id != routes[0].route_id
                {
                    routes[0].verification = RouteVerification::SavedUnverified;
                    for r in &mut routes {
                        if r.route_id == in_use_id {
                            r.verification = RouteVerification::InUse;
                        }
                    }
                }
            }

            nodes.push(RuntimeNode {
                id: edge_node_id.clone(),
                label: edge_label,
                subtitle: format!("Agent Edge · {}", env.selected_model.as_str()),
                environment_id: Some(env.environment_id.clone()),
                kind: RuntimeNodeKind::AgentEdge {
                    version: "Theorem Edge 1.0".to_string(),
                    advertised_capabilities: vec![
                        "Agent chat & streaming".to_string(),
                        "Repository inspection".to_string(),
                        "Workspace commands".to_string(),
                    ],
                    active_threads: env_threads,
                    continues_when_window_closes: true,
                },
                observation,
                desired_state_label: None,
                operation_state: ResourceOperationState::Idle,
                routes: routes.clone(),
                attached_repos: if is_local_host {
                    repo_names.clone()
                } else {
                    vec![]
                },
                technical_details: vec![
                    ("Endpoint".to_string(), env.base_url.clone()),
                    ("Protocol".to_string(), audit.classification),
                    (
                        "Legacy/MCP calls".to_string(),
                        format!("{}", audit.mcp_chat_calls + audit.retired_runtime_calls),
                    ),
                    (
                        "Account".to_string(),
                        env.selected_account.as_str().to_string(),
                    ),
                ],
            });

            for route in &routes {
                edges.push(TopologyEdge {
                    id: format!("auto-route-{}-{}", env.environment_id, route.route_id),
                    from: mac_id.clone(),
                    to: edge_node_id.clone(),
                    kind: TopologyEdgeKind::ClientRoute {
                        route_id: route.route_id.clone(),
                        route_kind: route.kind,
                        verification: route.verification.clone(),
                    },
                });
            }
            if is_local_host {
                edges.push(TopologyEdge {
                    id: format!("auto-runs-on-{}", env.environment_id),
                    from: edge_node_id,
                    to: mac_id.clone(),
                    kind: TopologyEdgeKind::RunsOn,
                });
            } else if let Some(host_id) = paired_host_id {
                edges.push(TopologyEdge {
                    id: format!("auto-runs-on-{}", env.environment_id),
                    from: edge_node_id,
                    to: host_id,
                    kind: TopologyEdgeKind::RunsOn,
                });
            }
        }

        nodes.extend(existing_extra_nodes);
        edges.extend(existing_extra_edges);
        self.topology = TopologyGraph { nodes, edges };

        if self.selected_resource_id.is_none() {
            self.selected_resource_id = self
                .active_environment
                .as_ref()
                .map(|eid| ResourceNodeId::new(format!("edge:env:{eid}")))
                .or(Some(mac_id));
        }
    }

    /// Register provider-cataloged remote/cloud resources (`theorem-apps` graph:
    /// Mac mini, Fly Machine VM, Cloudflare Durable Object, Sprite sandbox)
    /// along with explicit `RunsOn` / `UsesState` / `Requires` / `PeerLink` edges.
    pub fn register_topology_resources(
        &mut self,
        extra_nodes: Vec<RuntimeNode>,
        extra_edges: Vec<TopologyEdge>,
        cx: &mut Context<Self>,
    ) {
        for node in extra_nodes {
            if let Some(pos) = self.topology.nodes.iter().position(|n| n.id == node.id) {
                self.topology.nodes[pos] = node;
            } else {
                self.topology.nodes.push(node);
            }
        }
        for edge in extra_edges {
            if let Some(pos) = self.topology.edges.iter().position(|e| e.id == edge.id) {
                self.topology.edges[pos] = edge;
            } else {
                self.topology.edges.push(edge);
            }
        }
        self.rebuild_live_topology();
        cx.notify();
    }

    /// Open the Devices & Runtimes view focused on the node backing `env_id`
    /// (called from the composer execution target pill). Does NOT move existing work.
    pub fn open_devices_for_environment(
        &mut self,
        env_id: Option<&EnvironmentId>,
        cx: &mut Context<Self>,
    ) {
        self.rebuild_live_topology();
        if let Some(eid) = env_id {
            self.selected_resource_id = Some(ResourceNodeId::new(format!("edge:env:{eid}")));
        }
        self.topology_scope = TopologyScope::SupportingCurrentWork;
        self.active_surface = ActiveSurface::Devices;
        cx.notify();
    }

    pub fn select_topology_node(&mut self, node_id: ResourceNodeId, cx: &mut Context<Self>) {
        self.selected_edge_id = None;
        self.selected_resource_id = Some(node_id);
        cx.notify();
    }

    pub fn select_topology_edge(&mut self, edge_id: Option<String>, cx: &mut Context<Self>) {
        self.selected_edge_id = edge_id;
        cx.notify();
    }

    pub fn set_topology_scope(&mut self, scope: TopologyScope, cx: &mut Context<Self>) {
        self.topology_scope = scope;
        cx.notify();
    }

    pub fn set_topology_view_mode(&mut self, mode: TopologyViewMode, cx: &mut Context<Self>) {
        self.topology_layout.set_view_mode(mode);
        cx.notify();
    }

    /// Return the scope- and search-filtered topology subgraph shared by BOTH Map and List views (`P3-02 #4`).
    pub fn visible_topology_graph(&self) -> TopologyGraph {
        let scoped = match self.topology_scope {
            TopologyScope::SupportingCurrentWork => self
                .topology
                .supporting_work(self.active_environment.as_ref()),
            TopologyScope::AllResources => self.topology.clone(),
        };
        let query = self.topology_search.trim().to_ascii_lowercase();
        if query.is_empty() {
            return scoped;
        }
        let nodes: Vec<RuntimeNode> = scoped
            .nodes
            .into_iter()
            .filter(|n| {
                n.label.to_ascii_lowercase().contains(&query)
                    || n.subtitle.to_ascii_lowercase().contains(&query)
                    || n.kind
                        .category_label()
                        .to_ascii_lowercase()
                        .contains(&query)
            })
            .collect();
        let kept: BTreeSet<ResourceNodeId> = nodes.iter().map(|n| n.id.clone()).collect();
        let edges = scoped
            .edges
            .into_iter()
            .filter(|e| kept.contains(&e.from) && kept.contains(&e.to))
            .collect();
        TopologyGraph { nodes, edges }
    }

    /// Switch transport route on a node without changing node identity or moving work.
    pub fn switch_node_route(
        &mut self,
        node_id: &ResourceNodeId,
        route_id: &str,
        cx: &mut Context<Self>,
    ) {
        if self.topology.switch_active_route(node_id, route_id) {
            self.last_notice = Some("Updated active connection route.".to_string());
            cx.notify();
        }
    }

    /// Explicitly choose an environment as the default target for NEW threads
    /// (distinct from inspecting a node or migrating an existing thread).
    pub fn select_environment_for_new_work(
        &mut self,
        env_id: EnvironmentId,
        cx: &mut Context<Self>,
    ) {
        if self.environments.contains_key(&env_id) {
            self.active_environment = Some(env_id.clone());
            self.supervisor.select(&env_id);
            self.last_notice = Some(format!(
                "Future runs will start on {}. Existing running work keeps its current computer.",
                self.environments
                    .get(&env_id)
                    .map(|e| e.label.as_str())
                    .unwrap_or(env_id.as_str())
            ));
            cx.notify();
        }
    }

    /// Explicit VM lifecycle request on a Fly Machine node (`P4-01`, `F08`, `P4-AT-07`, `P4-AT-08`).
    ///
    /// Keeps desired state, operation status, VM lifecycle, and inner service health strictly
    /// separate. When no Fly control-plane adapter is configured, records an honest `Unavailable`
    /// status without mutating observed VM state, service health, or observation timestamp.
    pub fn set_fly_vm_state(
        &mut self,
        node_id: &ResourceNodeId,
        next_state: FlyVmState,
        cx: &mut Context<Self>,
    ) {
        let app_name = {
            let Some(node) = self.topology.node(node_id) else {
                return;
            };
            let RuntimeNodeKind::FlyMachine { app, .. } = &node.kind else {
                return;
            };
            app.clone()
        };

        let op_label = match next_state {
            FlyVmState::Started | FlyVmState::Starting => "Start VM".to_string(),
            FlyVmState::Stopped => "Stop VM".to_string(),
            FlyVmState::Suspended => "Suspend VM".to_string(),
        };

        if !self.cloud_adapter.is_configured() {
            let reason = self.cloud_adapter.unavailable_reason().unwrap_or_else(|| {
                format!(
                    "Cannot run `{op_label}` for Fly Machine `{app_name}`: no Fly adapter configured."
                )
            });
            if let Some(node) = self.topology.node_mut(node_id) {
                node.operation_state = ResourceOperationState::Unavailable {
                    operation: op_label,
                    reason: reason.clone(),
                };
            }
            self.last_notice = Some(reason);
            cx.notify();
            return;
        }

        if let Some(node) = self.topology.node_mut(node_id) {
            node.desired_state_label = Some(next_state.label().to_string());
            node.operation_state = ResourceOperationState::Requested {
                operation: op_label.clone(),
                desired_label: next_state.label().to_string(),
            };
        }
        cx.notify();

        enum CloudFlyMsg {
            Update(platinum_theorem::cloud::FlyTransitionUpdate),
            Done(std::result::Result<(), platinum_theorem::cloud::CloudAdapterError>),
        }

        let adapter = Arc::clone(&self.cloud_adapter);
        let target_node = node_id.clone();
        let (bridge_tx, bridge_rx) = std::sync::mpsc::channel();
        let node_for_adapter = target_node.clone();
        self.runtime.spawn(async move {
            let (update_tx, mut update_rx) = tokio::sync::mpsc::channel(16);
            let tx_for_fwd = bridge_tx.clone();
            let fwd = tokio::spawn(async move {
                while let Some(u) = update_rx.recv().await {
                    let _ = tx_for_fwd.send(CloudFlyMsg::Update(u));
                }
            });
            let res = adapter
                .transition_fly_vm(node_for_adapter, app_name, next_state, update_tx)
                .await;
            let _ = fwd.await;
            let _ = bridge_tx.send(CloudFlyMsg::Done(res));
        });

        let task = cx.spawn(async move |weak, cx| {
            loop {
                let mut finished = false;
                loop {
                    match bridge_rx.try_recv() {
                        Ok(CloudFlyMsg::Update(update)) => {
                            let _ = weak.update(cx, |ctrl, cx| {
                                if let Some(node) = ctrl.topology.node_mut(&target_node)
                                    && let RuntimeNodeKind::FlyMachine {
                                        vm_state,
                                        service_health,
                                        ..
                                    } = &mut node.kind
                                {
                                    *vm_state = update.vm_state;
                                    *service_health = update.service_health;
                                    node.observation = ObservationState::RecordedObservation {
                                        status_label: format!(
                                            "{} · {}",
                                            vm_state.label(),
                                            service_health.label()
                                        ),
                                        observed_label: update.observed_label,
                                    };
                                    cx.notify();
                                }
                            });
                        }
                        Ok(CloudFlyMsg::Done(final_res)) => {
                            let _ =
                                weak.update(cx, |ctrl, cx| {
                                    if let Some(node) = ctrl.topology.node_mut(&target_node) {
                                        match final_res {
                                        Ok(()) => {
                                            node.desired_state_label = None;
                                            node.operation_state = ResourceOperationState::Idle;
                                        }
                                        Err(platinum_theorem::cloud::CloudAdapterError::Unavailable(
                                            reason,
                                        )) => {
                                            node.desired_state_label = None;
                                            node.operation_state =
                                                ResourceOperationState::Unavailable {
                                                    operation: op_label.clone(),
                                                    reason: reason.clone(),
                                                };
                                            ctrl.last_notice = Some(reason);
                                        }
                                        Err(platinum_theorem::cloud::CloudAdapterError::Failed(
                                            error,
                                        )) => {
                                            node.desired_state_label = None;
                                            node.operation_state = ResourceOperationState::Failed {
                                                operation: op_label.clone(),
                                                error: error.clone(),
                                            };
                                            ctrl.last_error = Some(error);
                                        }
                                    }
                                        cx.notify();
                                    }
                                });
                            finished = true;
                            break;
                        }
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            finished = true;
                            break;
                        }
                        Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    }
                }
                if finished {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
            }
        });
        self._active_stream_tasks.push(task);
    }

    /// Explicitly inspect a Cloudflare Durable Object on demand (`P4-01`, `F08`, `P4-AT-07`).
    ///
    /// Never polls passively and never fabricates `Awake` / `"just now"` without a configured adapter.
    pub fn inspect_durable_object(&mut self, node_id: &ResourceNodeId, cx: &mut Context<Self>) {
        let Some((worker_app, namespace, object_name)) =
            self.topology.node(node_id).and_then(|n| {
                if let RuntimeNodeKind::CloudflareDurableObject {
                    worker_app,
                    namespace,
                    object_name,
                    ..
                } = &n.kind
                {
                    Some((worker_app.clone(), namespace.clone(), object_name.clone()))
                } else {
                    None
                }
            })
        else {
            return;
        };

        if !self.cloud_adapter.is_configured() {
            let reason = self.cloud_adapter.unavailable_reason().unwrap_or_else(|| {
                format!(
                    "Cannot inspect Durable Object `{worker_app}/{object_name}`: no Cloudflare adapter configured."
                )
            });
            if let Some(node) = self.topology.node_mut(node_id) {
                node.operation_state = ResourceOperationState::Unavailable {
                    operation: "Inspect state".to_string(),
                    reason: reason.clone(),
                };
            }
            self.last_notice = Some(reason);
            cx.notify();
            return;
        }

        if let Some(node) = self.topology.node_mut(node_id) {
            node.operation_state = ResourceOperationState::Requested {
                operation: "Inspect state".to_string(),
                desired_label: "Inspecting".to_string(),
            };
        }
        cx.notify();

        let adapter = Arc::clone(&self.cloud_adapter);
        let target_node = node_id.clone();
        let node_for_adapter = target_node.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.runtime.spawn(async move {
            let res = adapter
                .inspect_durable_object(node_for_adapter, worker_app, namespace, object_name)
                .await;
            let _ = tx.send(res);
        });

        let task = cx.spawn(async move |weak, cx| {
            let outcome = loop {
                match rx.try_recv() {
                    Ok(res) => break Ok(res),
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => break Err(()),
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        cx.background_executor()
                            .timer(Duration::from_millis(16))
                            .await;
                    }
                }
            };
            let _ = weak.update(cx, |ctrl, cx| {
                if let Some(node) = ctrl.topology.node_mut(&target_node) {
                    match outcome {
                        Ok(Ok(result)) => {
                            if let RuntimeNodeKind::CloudflareDurableObject {
                                activity_state,
                                recorded_activity,
                                ..
                            } = &mut node.kind
                            {
                                *activity_state = result.activity_state;
                                *recorded_activity = result.recorded_activity;
                            }
                            node.observation = ObservationState::RecordedObservation {
                                status_label: result.activity_state.label().to_string(),
                                observed_label: result.observed_label,
                            };
                            node.operation_state = ResourceOperationState::Idle;
                        }
                        Ok(Err(platinum_theorem::cloud::CloudAdapterError::Unavailable(
                            reason,
                        ))) => {
                            node.operation_state = ResourceOperationState::Unavailable {
                                operation: "Inspect state".to_string(),
                                reason: reason.clone(),
                            };
                            ctrl.last_notice = Some(reason);
                        }
                        Ok(Err(platinum_theorem::cloud::CloudAdapterError::Failed(error))) => {
                            node.operation_state = ResourceOperationState::Failed {
                                operation: "Inspect state".to_string(),
                                error: error.clone(),
                            };
                            ctrl.last_error = Some(error);
                        }
                        Err(_) => {
                            node.operation_state = ResourceOperationState::Failed {
                                operation: "Inspect state".to_string(),
                                error: "Inspection task cancelled.".to_string(),
                            };
                        }
                    }
                    cx.notify();
                }
            });
        });
        self._active_stream_tasks.push(task);
    }

    // ---- Observations & Helpers ----

    pub fn active_thread_record(&self) -> Option<&ThreadRecord> {
        self.active_thread
            .as_ref()
            .and_then(|key| self.catalog.thread(key))
    }

    pub fn observe(&self, cx: &App) -> WorkbenchObservation {
        let active_thread_rec = self.active_thread_record();
        let active_draft = self
            .active_thread
            .as_ref()
            .and_then(|k| self.drafts.draft(k));
        let eff_app = self.appearance.active();
        let transport_audits = self
            .environments
            .values()
            .map(|e| e.client.audit_snapshot())
            .collect();

        let _kit_mode = gpui_kit::component::Theme::global(cx).mode;

        WorkbenchObservation {
            active_surface: self.active_surface,
            home_visible: self.active_surface == ActiveSurface::Home,
            onboarding_completed: self.onboarding.record().completed,
            setup_completion_count: self.onboarding.record().setup_completion_count,
            active_environment: self.active_environment.clone(),
            active_project: self.active_project.clone(),
            active_thread: self.active_thread.clone(),
            theme_mode: eff_app.mode,
            theme_name: eff_app.theme_name.clone(),
            font_size_px: eff_app.font_size_px,
            settings_scope: self.settings.active_scope().clone(),
            failed_setting_writes: self.settings.failed_writes().values().cloned().collect(),
            active_run_phase: active_thread_rec.map(|t| t.run_phase),
            active_terminal_id: self.active_terminal.clone(),
            terminal_drawer_open: self.terminal_drawer_open,
            diff_panel_open: self.diff_panel_open,
            command_palette_open: self.command_palette_open,
            unknown_panel_count: self.panels.unknown_panels().count(),
            thread_count: self.catalog.all_threads().count(),
            active_thread_message_count: active_thread_rec.map_or(0, |t| t.messages.len()),
            active_draft_text: active_draft.map(|d| d.text.clone()).unwrap_or_default(),
            active_draft_composing: active_draft.is_some_and(|d| d.ime_preedit.is_some()),
            last_error: self.last_error.clone(),
            last_git_error: self.last_git_error.clone(),
            transport_audits,
            active_workbench_canvas: self
                .active_workbench_canvas
                .as_ref()
                .map(|id| id.as_str().to_string()),
            workbench_canvas_count: self.workbench.list_canvases().len(),
            workbench_dispatch_count: self.workbench.dispatch_count(),
            workbench_compact_mode: self.workbench_compact_mode,
            workbench_steering_run_id: self
                .workbench_steering_target
                .as_ref()
                .map(|(_, run_id)| run_id.as_str().to_string()),
        }
    }

    // ---- Native Files, Guarded Publication, Context Admission & Local OS Affordances (`P3-07`, `P3-08`, `P3-11`) ----

    /// Admit a personal OS folder or Vault root without copying or creating a Git repo (`P3-AT-19`).
    pub fn admit_file_root(
        &mut self,
        environment_id: EnvironmentId,
        domain: FileRootDomain,
        label: impl Into<String>,
        path: PathBuf,
        read_only: bool,
        cx: &mut Context<Self>,
    ) -> RootId {
        let label = label.into();
        let slug: String = label
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        let root_id = RootId::new(format!(
            "{}-{}-{}",
            domain.label().to_ascii_lowercase(),
            slug,
            self.files.catalog.active_roots().len() + 1
        ));
        let admitted = self.files.admit_root(AdmittedRoot {
            root_id,
            environment_id,
            domain,
            label,
            root_path: path,
            read_only,
            revoked: false,
        });
        let _ = self.files.index_root(&admitted);
        self.active_file_root = Some(admitted.clone());
        self.files_panel_open = true;
        self.files_last_error = None;
        cx.notify();
        admitted
    }

    /// Forget/revoke an admitted root without touching source files on disk (`P3-AT-19`).
    pub fn forget_file_root(&mut self, root_id: &RootId, cx: &mut Context<Self>) {
        if self.files.forget_root(root_id) {
            if self.active_file_root.as_ref() == Some(root_id) {
                self.active_file_root = self
                    .files
                    .catalog
                    .active_roots()
                    .first()
                    .map(|r| r.root_id.clone());
            }
            if self
                .active_document_key
                .as_ref()
                .is_some_and(|k| &k.root_id == root_id)
            {
                self.active_document_key = None;
            }
            if self
                .active_file_preview
                .as_ref()
                .is_some_and(|(k, _)| &k.root_id == root_id)
            {
                self.active_file_preview = None;
            }
            self.expanded_file_dirs.retain(|(rid, _)| rid != root_id);
            self.last_notice =
                Some("Removed folder from Platinum (files on disk untouched).".into());
            cx.notify();
        }
    }

    pub fn select_file_root(&mut self, root_id: RootId, cx: &mut Context<Self>) {
        self.active_file_root = Some(root_id);
        self.files_last_error = None;
        cx.notify();
    }

    pub fn toggle_file_dir_expanded(
        &mut self,
        root_id: RootId,
        rel_dir: String,
        cx: &mut Context<Self>,
    ) {
        let key = (root_id, rel_dir);
        if !self.expanded_file_dirs.remove(&key) {
            self.expanded_file_dirs.insert(key);
        }
        cx.notify();
    }

    /// Open a file into the revisioned document editor or honest image/binary/oversized preview (`P3-07`).
    pub fn open_file_in_editor(
        &mut self,
        root_id: &RootId,
        relative_path: &str,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.files.drain_watch_events();
        let key = DocumentKey::new(root_id.clone(), relative_path);
        match self.files.open_document(root_id, relative_path) {
            Ok(_) => {
                self.active_file_root = Some(root_id.clone());
                self.active_document_key = Some(key);
                self.active_file_preview = None;
                self.files_panel_open = true;
                self.files_last_error = None;
                cx.notify();
                Ok(())
            }
            Err(_) => {
                let preview = self.files.read_file(
                    root_id,
                    relative_path,
                    platinum_theorem::files::DEFAULT_MAX_TEXT_BYTES,
                )?;
                self.active_file_root = Some(root_id.clone());
                self.active_document_key = None;
                self.active_file_preview = Some((key, preview));
                self.files_panel_open = true;
                self.files_last_error = None;
                cx.notify();
                Ok(())
            }
        }
    }

    pub fn edit_active_document(&mut self, new_text: String, cx: &mut Context<Self>) {
        if let Some(ref key) = self.active_document_key.clone()
            && let Err(err) = self.files.edit_document(key, new_text)
        {
            self.files_last_error = Some(err.to_string());
        }
        cx.notify();
    }

    pub fn save_active_document(&mut self, cx: &mut Context<Self>) -> Result<SaveReceipt> {
        let Some(ref key) = self.active_document_key.clone() else {
            return Err(anyhow!("no open text file to save"));
        };
        match self.files.save_document(key) {
            Ok(receipt) => {
                self.files_last_error = None;
                self.last_notice = Some(format!("Saved {}", key.relative_path));
                cx.notify();
                Ok(receipt)
            }
            Err(err) => {
                self.files_last_error = Some(err.to_string());
                cx.notify();
                Err(err.into())
            }
        }
    }

    pub fn reconcile_active_document(
        &mut self,
        resolution: ConflictResolution,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let Some(ref key) = self.active_document_key.clone() else {
            return Err(anyhow!("no active document"));
        };
        match self.files.reconcile_document(key, resolution) {
            Ok(_) => {
                self.files_last_error = None;
                self.last_notice = Some(match resolution {
                    ConflictResolution::KeepDisk => {
                        format!("Reloaded {} from disk.", key.relative_path)
                    }
                    ConflictResolution::KeepAuthority => {
                        format!("Saved your edits over {}", key.relative_path)
                    }
                });
                cx.notify();
                Ok(())
            }
            Err(err) => {
                self.files_last_error = Some(err.to_string());
                cx.notify();
                Err(err.into())
            }
        }
    }

    pub fn create_file_in_active_root(
        &mut self,
        relative_path: &str,
        initial_content: &str,
        cx: &mut Context<Self>,
    ) -> Result<DocumentKey> {
        let Some(root_id) = self.active_file_root.clone() else {
            return Err(anyhow!("no file root selected"));
        };
        match self
            .files
            .create_file(&root_id, relative_path, initial_content)
        {
            Ok(key) => {
                let _ = self.open_file_in_editor(&root_id, &key.relative_path, cx);
                Ok(key)
            }
            Err(err) => {
                self.files_last_error = Some(err.to_string());
                cx.notify();
                Err(err.into())
            }
        }
    }

    pub fn create_dir_in_active_root(
        &mut self,
        relative_path: &str,
        cx: &mut Context<Self>,
    ) -> Result<String> {
        let Some(root_id) = self.active_file_root.clone() else {
            return Err(anyhow!("no file root selected"));
        };
        match self.files.create_dir(&root_id, relative_path) {
            Ok(dir) => {
                self.expanded_file_dirs.insert((root_id, dir.clone()));
                self.files_last_error = None;
                cx.notify();
                Ok(dir)
            }
            Err(err) => {
                self.files_last_error = Some(err.to_string());
                cx.notify();
                Err(err.into())
            }
        }
    }

    pub fn rename_in_active_root(
        &mut self,
        from_rel: &str,
        to_rel: &str,
        cx: &mut Context<Self>,
    ) -> Result<String> {
        let Some(root_id) = self.active_file_root.clone() else {
            return Err(anyhow!("no file root selected"));
        };
        match self.files.rename_or_move(&root_id, from_rel, to_rel) {
            Ok(new_rel) => {
                if self
                    .active_document_key
                    .as_ref()
                    .is_some_and(|k| k.root_id == root_id && k.relative_path == from_rel)
                {
                    self.active_document_key = Some(DocumentKey::new(root_id, &new_rel));
                }
                self.files_last_error = None;
                cx.notify();
                Ok(new_rel)
            }
            Err(err) => {
                self.files_last_error = Some(err.to_string());
                cx.notify();
                Err(err.into())
            }
        }
    }

    pub fn duplicate_in_active_root(
        &mut self,
        src_rel: &str,
        dst_rel: &str,
        cx: &mut Context<Self>,
    ) -> Result<DocumentKey> {
        let Some(root_id) = self.active_file_root.clone() else {
            return Err(anyhow!("no file root selected"));
        };
        match self.files.duplicate_file(&root_id, src_rel, dst_rel) {
            Ok(key) => {
                let _ = self.open_file_in_editor(&root_id, &key.relative_path, cx);
                Ok(key)
            }
            Err(err) => {
                self.files_last_error = Some(err.to_string());
                cx.notify();
                Err(err.into())
            }
        }
    }

    pub fn delete_in_active_root(
        &mut self,
        rel_path: &str,
        mode: DeleteMode,
        force_dirty: bool,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let Some(root_id) = self.active_file_root.clone() else {
            return Err(anyhow!("no file root selected"));
        };
        match self
            .files
            .delete_path(&root_id, rel_path, mode, force_dirty)
        {
            Ok(trashed) => {
                if self
                    .active_document_key
                    .as_ref()
                    .is_some_and(|k| k.root_id == root_id && k.relative_path == rel_path)
                {
                    self.active_document_key = None;
                }
                self.files_last_error = None;
                self.last_notice = Some(if trashed.is_some() {
                    format!("Moved {rel_path} to Trash.")
                } else {
                    format!("Permanently deleted {rel_path}.")
                });
                cx.notify();
                Ok(())
            }
            Err(err) => {
                self.files_last_error = Some(err.to_string());
                cx.notify();
                Err(err.into())
            }
        }
    }

    pub fn run_files_search(&mut self, query: String, cx: &mut Context<Self>) {
        self.files_search_query = query.clone();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        self.files_search_outcome = if self.files_search_content_mode {
            self.files.search_content(&query, None, 80, &cancel)
        } else {
            self.files.search_files(&query, None, 80, &cancel)
        };
        cx.notify();
    }

    pub fn drain_file_watch_events(&mut self, cx: &mut Context<Self>) {
        let evs = self.files.drain_watch_events();
        if !evs.is_empty() {
            cx.notify();
        }
    }

    /// Attach a file (pinned snapshot, live reference, or selected line range) as a
    /// typed [`FileContextBinding`] chip on the active thread draft (`P3-08`, `P3-AT-18`).
    pub fn attach_file_to_active_thread(
        &mut self,
        root_id: &RootId,
        relative_path: &str,
        mode: FileContextMode,
        line_range: Option<FileLineRange>,
        cx: &mut Context<Self>,
    ) -> Result<DraftAttachment> {
        let Some(target) = self.active_thread.clone() else {
            return Err(anyhow!(
                "open or create a thread before attaching file context"
            ));
        };
        let binding =
            self.files
                .create_file_context_binding(root_id, relative_path, mode, line_range)?;
        let label = match line_range {
            Some(r) => format!("{relative_path}:{}-{}", r.start_line, r.end_line),
            None => relative_path.to_string(),
        };
        let att_id = format!(
            "ctx-{}",
            Self::fresh_idempotency_key(&target.environment_id).as_str()
        );
        let attachment = DraftAttachment {
            attachment_id: att_id,
            file_name: label,
            mime_type: "text/plain".to_string(),
            size_bytes: 0,
            context_binding: Some(binding),
        };
        self.drafts.add_attachment(&target, attachment.clone());
        cx.notify();
        Ok(attachment)
    }

    fn resolve_draft_file_context_receipts(
        &self,
        target: &ScopedThreadKey,
    ) -> Result<Vec<AdmittedContextReceipt>> {
        let Some(draft) = self.drafts.draft(target) else {
            return Ok(Vec::new());
        };
        let mut receipts = Vec::new();
        for att in &draft.attachments {
            if let Some(ref binding) = att.context_binding {
                let receipt = self.files.resolve_context_for_send(
                    &target.environment_id,
                    &att.attachment_id,
                    binding,
                )?;
                receipts.push(receipt);
            }
        }
        Ok(receipts)
    }

    /// Reveal a strictly local file in macOS Finder (`P3-11`; refuses remote environment roots).
    pub fn reveal_local_file_in_finder(
        &mut self,
        root_id: &RootId,
        relative_path: &str,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let local_env = EnvironmentId::new("local");
        let abs = self
            .files
            .local_os_path(root_id, relative_path, &local_env)?;
        let _ = std::process::Command::new("/usr/bin/open")
            .arg("-R")
            .arg(&abs)
            .spawn();
        self.last_notice = Some(format!("Revealed {} in Finder.", abs.display()));
        cx.notify();
        Ok(())
    }

    /// Open a strictly local file with the system default application (`P3-11`; refuses remote roots).
    pub fn open_local_file_with_system(
        &mut self,
        root_id: &RootId,
        relative_path: &str,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let local_env = EnvironmentId::new("local");
        let abs = self
            .files
            .local_os_path(root_id, relative_path, &local_env)?;
        open::that_detached(&abs).map_err(|e| anyhow!("open file failed: {e}"))?;
        self.last_notice = Some(format!("Opened {} with system app.", abs.display()));
        cx.notify();
        Ok(())
    }

    // ---- Multi-session Styled Terminal & Processes (`P3-09`, `P3-AT-22`, `P3-AT-23`) ----

    /// Open an additional persistent OS PTY session without terminating existing sessions.
    pub fn open_new_terminal_session(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<TerminalSessionSnapshot> {
        let cwd = self
            .active_file_root
            .as_ref()
            .and_then(|rid| self.files.catalog.root(rid))
            .map(|r| r.root_path.clone())
            .or_else(|| self.workspace_repos.first().map(|r| r.path.clone()))
            .unwrap_or_else(|| self.profile_dir.clone());
        self.open_terminal(cwd, 24, 96, cx)
    }

    /// Switch active terminal tab without killing any background PTY session.
    pub fn select_terminal_session(
        &mut self,
        session_id: TerminalSessionId,
        cx: &mut Context<Self>,
    ) {
        if let Ok(snap) = self.terminals.snapshot(&session_id) {
            self.active_terminal = Some(session_id);
            if let Some(cwd) = snap.cwd_display {
                self.terminal_cwd_label = cwd;
            }
            self.terminal_drawer_open = true;
            self.ensure_terminal_poll_task(cx);
            cx.notify();
        }
    }

    /// Explicitly terminate one specific session by ID from the Processes/Tasks drawer.
    pub fn terminate_terminal_session_by_id(
        &mut self,
        session_id: &TerminalSessionId,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.terminals.terminate(session_id)?;
        if self.active_terminal.as_ref() == Some(session_id) {
            self.active_terminal = self
                .terminals
                .list()
                .into_iter()
                .find(|s| s.alive)
                .map(|s| s.session_id);
        }
        cx.notify();
        Ok(())
    }

    /// Paste potentially large UTF-8 text via chunked bracketed paste with generation fencing (`P3-AT-23`).
    pub fn paste_terminal_text(&mut self, text: &str, cx: &mut Context<Self>) -> Result<usize> {
        let Some(ref session_id) = self.active_terminal else {
            return Err(anyhow!("no active terminal session"));
        };
        let snap = self.terminals.snapshot(session_id)?;
        let chunks = self.terminals.write_bracketed_paste(
            session_id,
            Some(snap.epoch),
            Some(snap.process_generation),
            text,
            DEFAULT_PASTE_CHUNK_BYTES,
        )?;
        cx.notify();
        Ok(chunks)
    }

    pub fn scroll_terminal(&mut self, delta_lines: isize, cx: &mut Context<Self>) {
        let Some(ref session_id) = self.active_terminal else {
            return;
        };
        if let Ok(snap) = self.terminals.snapshot(session_id) {
            let next = if delta_lines >= 0 {
                snap.scrollback_offset.saturating_add(delta_lines as usize)
            } else {
                snap.scrollback_offset
                    .saturating_sub(delta_lines.unsigned_abs())
            };
            let _ = self.terminals.set_scrollback(session_id, next);
            cx.notify();
        }
    }

    pub fn search_active_terminal(&mut self, query: String, cx: &mut Context<Self>) {
        self.terminal_search_query = query.clone();
        self.terminal_search_matches = self
            .active_terminal
            .as_ref()
            .and_then(|sid| self.terminals.search_scrollback(sid, &query, 50).ok())
            .unwrap_or_default();
        cx.notify();
    }

    pub fn all_terminal_snapshots(&self) -> Vec<TerminalSessionSnapshot> {
        self.terminals.list()
    }

    // ---- Graph Workbench & Real Active-Agent Steering (`GWB-MM-001`..`008`, `T01`..`T06`) ----

    /// Open the Graph Workbench surface without starting or dispatching any work.
    pub fn open_workbench(&mut self, cx: &mut Context<Self>) {
        self.notifications_open = false;
        self.active_surface = ActiveSurface::Workbench;
        cx.notify();
    }

    /// Create a new empty saved canvas (independent of any program, model, trigger, or Space)
    /// and open it for authoring.
    pub fn create_workbench_canvas(
        &mut self,
        title: impl Into<String>,
        space_id: Option<SpaceId>,
        cx: &mut Context<Self>,
    ) -> Result<CanvasId> {
        let canvas = self
            .workbench
            .create_canvas(title, space_id)
            .map_err(|err| {
                self.last_error = Some(err.to_string());
                anyhow!("{err}")
            })?;
        let cid = canvas.canvas_id.clone();
        self.active_workbench_canvas = Some(cid.clone());
        self.workbench_context_mode = canvas.context_mode;
        self.workbench_selected_placement = None;
        self.workbench_pending_connect_source = None;
        self.workbench_last_connection_refusal = None;
        self.workbench_last_execution_refusal = None;
        self.last_error = None;
        self.last_notice = Some(format!(
            "Created saved canvas \"{}\" — opening or closing it does not run work.",
            canvas.title
        ));
        cx.notify();
        Ok(cid)
    }

    /// Reopen an existing saved canvas as a read/attach operation (NEVER dispatches work).
    pub fn open_workbench_canvas(&mut self, canvas_id: CanvasId, cx: &mut Context<Self>) -> bool {
        let Some(canvas) = self.workbench.canvas(&canvas_id).cloned() else {
            self.last_error = Some(format!(
                "Saved canvas `{}` could not be opened because its owner record was not found.",
                canvas_id.as_str()
            ));
            cx.notify();
            return false;
        };
        self.active_workbench_canvas = Some(canvas_id);
        self.workbench_context_mode = canvas.context_mode;
        self.workbench_selected_placement = None;
        self.workbench_pending_connect_source = None;
        self.workbench_last_connection_refusal = None;
        self.workbench_last_execution_refusal = None;
        self.active_surface = ActiveSurface::Workbench;
        self.last_error = None;
        cx.notify();
        true
    }

    /// Close the active canvas view and return to Workbench Home.
    ///
    /// Strictly a view operation: leaves saved canvases, results, pending runs, active agent
    /// runs, steering target, and unsent steering drafts completely intact (`GWB-MM-006`).
    pub fn close_workbench_canvas(&mut self, cx: &mut Context<Self>) {
        self.active_workbench_canvas = None;
        self.workbench_selected_placement = None;
        self.workbench_pending_connect_source = None;
        self.workbench_last_connection_refusal = None;
        self.workbench_last_execution_refusal = None;
        self.last_notice = Some(
            "Closed canvas view. Saved composition, results, and any active runs remain intact."
                .to_string(),
        );
        cx.notify();
    }

    /// Switch Plan / Operate / History context mode without retargeting drafts or dispatching runs.
    pub fn set_workbench_context_mode(
        &mut self,
        mode: WorkbenchContextMode,
        cx: &mut Context<Self>,
    ) {
        self.workbench_context_mode = mode;
        if let Some(cid) = self.active_workbench_canvas.clone() {
            let _ = self.workbench.set_canvas_context_mode(&cid, mode);
        }
        cx.notify();
    }

    /// Switch Compact overview vs Expanded full canvas while retaining target, draft, and canvas.
    pub fn set_workbench_compact_mode(&mut self, compact: bool, cx: &mut Context<Self>) {
        self.workbench_compact_mode = compact;
        cx.notify();
    }

    pub fn toggle_workbench_compact_mode(&mut self, cx: &mut Context<Self>) {
        self.workbench_compact_mode = !self.workbench_compact_mode;
        cx.notify();
    }

    fn next_workbench_card_position(&self, canvas_id: &CanvasId, column: usize) -> CanvasPoint {
        let Some(canvas) = self.workbench.canvas(canvas_id) else {
            return CanvasPoint::new(24.0 + (column as f32) * 334.0, 24.0);
        };
        let profile = DesignProfile::compact_task();
        let metrics = MeasuredCanvasMetrics::default();
        CanvasLayoutResolver::suggest_next_placement(canvas, column, &profile, &metrics).0
    }

    /// Add a typed numeric currency list input (e.g. `120, 80, 50` in `USD`) to the active canvas.
    pub fn add_workbench_numeric_list(
        &mut self,
        title: impl Into<String>,
        raw_values: &str,
        currency: CurrencyCode,
        cx: &mut Context<Self>,
    ) -> Result<(ObjectId, WorkbenchPlacementId)> {
        let cid = self
            .active_workbench_canvas
            .clone()
            .ok_or_else(|| anyhow!("Open or create a canvas before adding an input."))?;
        let amounts = parse_numeric_list_to_cents(raw_values).map_err(|err| {
            let msg = err.to_string();
            self.last_error = Some(msg.clone());
            cx.notify();
            anyhow!(msg)
        })?;
        let pos = self.next_workbench_card_position(&cid, 0);
        let (obj, placement_id) = self
            .workbench
            .add_object_to_canvas(
                &cid,
                title,
                TypedValue::CurrencyList {
                    currency,
                    values_cents: amounts,
                },
                pos,
            )
            .map_err(|err| {
                self.last_error = Some(err.to_string());
                cx.notify();
                anyhow!("{err}")
            })?;
        self.workbench_selected_placement = Some(placement_id.clone());
        self.last_error = None;
        cx.notify();
        Ok((obj.object_id, placement_id))
    }

    /// Add a single currency amount (e.g. `300 USD` budget) to the active canvas.
    pub fn add_workbench_currency_amount(
        &mut self,
        title: impl Into<String>,
        raw_amount: &str,
        currency: CurrencyCode,
        cx: &mut Context<Self>,
    ) -> Result<(ObjectId, WorkbenchPlacementId)> {
        let cid = self
            .active_workbench_canvas
            .clone()
            .ok_or_else(|| anyhow!("Open or create a canvas before adding an input."))?;
        let cents = parse_decimal_to_cents(raw_amount).map_err(|err| {
            let msg = err.to_string();
            self.last_error = Some(msg.clone());
            cx.notify();
            anyhow!(msg)
        })?;
        let pos = self.next_workbench_card_position(&cid, 0);
        let (obj, placement_id) = self
            .workbench
            .add_object_to_canvas(
                &cid,
                title,
                TypedValue::CurrencyScalar(MoneyAmount::from_cents(cents, currency)),
                pos,
            )
            .map_err(|err| {
                self.last_error = Some(err.to_string());
                cx.notify();
                anyhow!("{err}")
            })?;
        self.workbench_selected_placement = Some(placement_id.clone());
        self.last_error = None;
        cx.notify();
        Ok((obj.object_id, placement_id))
    }

    /// Add a plain text document card (useful for notes and incompatible-type testing `T02`).
    pub fn add_workbench_text_note(
        &mut self,
        title: impl Into<String>,
        text: impl Into<String>,
        cx: &mut Context<Self>,
    ) -> Result<(ObjectId, WorkbenchPlacementId)> {
        let cid = self
            .active_workbench_canvas
            .clone()
            .ok_or_else(|| anyhow!("Open or create a canvas before adding a note."))?;
        let title_str = title.into();
        let pos = self.next_workbench_card_position(&cid, 0);
        let (obj, placement_id) = self
            .workbench
            .add_object_to_canvas(
                &cid,
                title_str.clone(),
                TypedValue::TextDocument {
                    title: title_str,
                    body: text.into(),
                },
                pos,
            )
            .map_err(|err| {
                self.last_error = Some(err.to_string());
                cx.notify();
                anyhow!("{err}")
            })?;
        self.workbench_selected_placement = Some(placement_id.clone());
        self.last_error = None;
        cx.notify();
        Ok((obj.object_id, placement_id))
    }

    /// Edit an existing numeric currency list in place: persists immediately, preserves connections,
    /// NEVER auto-executes, and causes earlier results to show as stale until explicit rerun.
    pub fn update_workbench_numeric_list(
        &mut self,
        object_id: &ObjectId,
        raw_values: &str,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let currency = match self.workbench.object(object_id).map(|o| &o.value) {
            Some(TypedValue::CurrencyList { currency, .. }) => currency.clone(),
            _ => {
                let msg = "Only numeric currency lists can be edited with this editor.".to_string();
                self.last_error = Some(msg.clone());
                cx.notify();
                return Err(anyhow!(msg));
            }
        };
        let amounts = parse_numeric_list_to_cents(raw_values).map_err(|err| {
            let msg = err.to_string();
            self.last_error = Some(msg.clone());
            cx.notify();
            anyhow!(msg)
        })?;
        self.workbench
            .update_object_value(
                object_id,
                TypedValue::CurrencyList {
                    currency,
                    values_cents: amounts,
                },
            )
            .map_err(|err| {
                self.last_error = Some(err.to_string());
                cx.notify();
                anyhow!("{err}")
            })?;
        self.last_error = None;
        self.last_notice = Some(
            "Input saved. Earlier results remain visible and marked stale until you rerun."
                .to_string(),
        );
        cx.notify();
        Ok(())
    }

    /// Edit an existing single currency scalar amount in place (including negative fractional
    /// values like `-0.50`): persists atomically, preserves connections, never auto-executes,
    /// and marks dependent results stale until explicit rerun.
    pub fn update_workbench_currency_amount(
        &mut self,
        object_id: &ObjectId,
        raw_amount: &str,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let currency = match self.workbench.object(object_id).map(|o| &o.value) {
            Some(TypedValue::CurrencyScalar(amount)) => amount.currency.clone(),
            _ => {
                let msg = "Only currency amount inputs can be edited with this editor.".to_string();
                self.last_error = Some(msg.clone());
                cx.notify();
                return Err(anyhow!(msg));
            }
        };
        let cents = parse_decimal_to_cents(raw_amount).map_err(|err| {
            let msg = err.to_string();
            self.last_error = Some(msg.clone());
            cx.notify();
            anyhow!(msg)
        })?;
        self.workbench
            .update_object_value(
                object_id,
                TypedValue::CurrencyScalar(MoneyAmount::from_cents(cents, currency)),
            )
            .map_err(|err| {
                self.last_error = Some(err.to_string());
                cx.notify();
                anyhow!("{err}")
            })?;
        self.last_error = None;
        self.last_notice = Some(
            "Input saved. Earlier results remain visible and marked stale until you rerun."
                .to_string(),
        );
        cx.notify();
        Ok(())
    }

    /// Add a registered operation step to the active canvas (authoring only; zero dispatch).
    pub fn add_workbench_step(
        &mut self,
        kind_id: &OperationKindId,
        custom_title: Option<String>,
        cx: &mut Context<Self>,
    ) -> Result<(StepId, WorkbenchPlacementId)> {
        let cid = self
            .active_workbench_canvas
            .clone()
            .ok_or_else(|| anyhow!("Open or create a canvas before adding a step."))?;
        let existing_steps = self.workbench.canvas(&cid).map_or(0, |c| {
            c.placements
                .iter()
                .filter(|p| matches!(p.target, gpui_graph_workbench::PlacementTarget::Step { .. }))
                .count()
        });
        let step_lane = 1 + (existing_steps % 2);
        let pos = self.next_workbench_card_position(&cid, step_lane);
        let (step, placement_id) = self
            .workbench
            .add_step_to_canvas(&cid, kind_id, custom_title, pos)
            .map_err(|err| {
                self.last_error = Some(err.to_string());
                cx.notify();
                anyhow!("{err}")
            })?;
        self.workbench_selected_placement = Some(placement_id.clone());
        self.last_error = None;
        cx.notify();
        Ok((step.step_id, placement_id))
    }

    pub fn select_workbench_connect_source(
        &mut self,
        source: Option<ConnectionEndpoint>,
        cx: &mut Context<Self>,
    ) {
        self.workbench_pending_connect_source = source;
        self.workbench_last_connection_refusal = None;
        cx.notify();
    }

    /// Attempt to create a named, owner-validated relationship on the active canvas.
    ///
    /// On incompatible type refusal, records `workbench_last_connection_refusal` locally beside
    /// the affected action and leaves all authored values, cards, and prior connections intact.
    pub fn connect_workbench_endpoints(
        &mut self,
        relationship: RelationshipKind,
        from: ConnectionEndpoint,
        to: ConnectionTarget,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let cid = self
            .active_workbench_canvas
            .clone()
            .ok_or_else(|| anyhow!("No active canvas."))?;
        match self.workbench.connect(&cid, relationship, from, to) {
            Ok(_) => {
                self.workbench_pending_connect_source = None;
                self.workbench_last_connection_refusal = None;
                self.workbench_last_execution_refusal = None;
                self.last_error = None;
                cx.notify();
                Ok(())
            }
            Err(WorkbenchError::ConnectionRefused(refusal)) => {
                let msg = format!("{} {}", refusal.reason, refusal.remedy);
                self.workbench_last_connection_refusal = Some(*refusal);
                self.workbench_pending_connect_source = None;
                cx.notify();
                Err(anyhow!(msg))
            }
            Err(err) => {
                self.last_error = Some(err.to_string());
                cx.notify();
                Err(anyhow!("{err}"))
            }
        }
    }

    /// Remove a placement from the active canvas only ("Remove from this canvas").
    /// Canonical objects and saved results survive independently (`GWB-MM-T05`).
    pub fn remove_workbench_placement(
        &mut self,
        placement_id: &WorkbenchPlacementId,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let cid = self
            .active_workbench_canvas
            .clone()
            .ok_or_else(|| anyhow!("No active canvas."))?;
        self.workbench
            .remove_placement(&cid, placement_id)
            .map_err(|err| {
                self.last_error = Some(err.to_string());
                anyhow!("{err}")
            })?;
        if self.workbench_selected_placement.as_ref() == Some(placement_id) {
            self.workbench_selected_placement = None;
        }
        self.last_notice = Some(
            "Removed from this canvas. The underlying saved object or result remains available."
                .to_string(),
        );
        cx.notify();
        Ok(())
    }

    /// Reposition a placement card on the active canvas (layout only; zero execution/default change).
    pub fn move_workbench_placement(
        &mut self,
        placement_id: &WorkbenchPlacementId,
        position: CanvasPoint,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let cid = self
            .active_workbench_canvas
            .clone()
            .ok_or_else(|| anyhow!("No active canvas."))?;
        self.workbench
            .move_placement(&cid, placement_id, position)
            .map_err(|err| anyhow!("{err}"))?;
        cx.notify();
        Ok(())
    }

    /// Place a saved result reference onto another canvas (`GWB-MM-T05`, zero redispatch).
    pub fn place_workbench_result_on_canvas(
        &mut self,
        target_canvas_id: &CanvasId,
        result_id: &ResultId,
        cx: &mut Context<Self>,
    ) -> Result<WorkbenchPlacementId> {
        let pos = self.next_workbench_card_position(target_canvas_id, 0);
        let pid = self
            .workbench
            .place_result_on_canvas(target_canvas_id, result_id, pos)
            .map_err(|err| {
                self.last_error = Some(err.to_string());
                cx.notify();
                anyhow!("{err}")
            })?;
        self.last_notice = Some(
            "Placed saved result reference on the selected canvas without rerunning its producer."
                .to_string(),
        );
        cx.notify();
        Ok(pid)
    }

    /// Toggle availability of an advertised operation dependency (e.g. `dep.exchange_rate_table`
    /// for `GWB-MM-T02` missing-dependency block & recovery).
    pub fn set_workbench_dependency_available(
        &mut self,
        dep_id: DependencyId,
        available: bool,
        cx: &mut Context<Self>,
    ) {
        self.workbench.set_dependency_available(dep_id, available);
        if available {
            self.workbench_last_execution_refusal = None;
            self.last_notice = Some("Required dependency restored. Ready to run.".to_string());
        }
        cx.notify();
    }

    /// Explicitly run a deterministic step on the active canvas via two-phase admission:
    /// 1. Admits `Pending` immediately in `WorkbenchOwner` and renders `Pending` state.
    /// 2. Unless `workbench_hold_execution_phase` is enabled (for deterministic Pending inspection),
    ///    completes asynchronously via `complete_pending_workbench_run` after a short yield.
    pub fn run_workbench_step(
        &mut self,
        step_id: &StepId,
        cx: &mut Context<Self>,
    ) -> Result<WorkbenchRunId> {
        let cid = self
            .active_workbench_canvas
            .clone()
            .ok_or_else(|| anyhow!("No active canvas."))?;
        let run = match self.workbench.admit_step_execution(&cid, step_id) {
            Ok(run) => run,
            Err(WorkbenchError::ExecutionRefused(refusal)) => {
                let msg = format!("{} {}", refusal.reason, refusal.remedy);
                self.workbench_last_execution_refusal = Some(*refusal);
                cx.notify();
                return Err(anyhow!(msg));
            }
            Err(WorkbenchError::StepBlocked(reason)) => {
                let refusal = ExecutionRefusal::new(
                    "step_blocked",
                    reason,
                    "Resolve the blocking input or restore the missing dependency, then try again.",
                );
                let msg = format!("{} {}", refusal.reason, refusal.remedy);
                self.workbench_last_execution_refusal = Some(refusal);
                cx.notify();
                return Err(anyhow!(msg));
            }
            Err(err) => {
                self.last_error = Some(err.to_string());
                cx.notify();
                return Err(anyhow!("{err}"));
            }
        };
        let run_id = run.run_id;
        self.workbench_last_execution_refusal = None;
        self.workbench_pending_runs
            .insert(step_id.clone(), (cid, run_id.clone()));
        cx.notify();

        if !self.workbench_hold_execution_phase {
            let sid = step_id.clone();
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(20))
                    .await;
                let _ = this.update(cx, |ctrl, cx| {
                    let _ = ctrl.complete_pending_workbench_run(&sid, cx);
                });
            })
            .detach();
        }
        Ok(run_id)
    }

    /// Complete a previously admitted `Pending` workbench calculation step through `WorkbenchOwner`.
    pub fn complete_pending_workbench_run(
        &mut self,
        step_id: &StepId,
        cx: &mut Context<Self>,
    ) -> Result<ResultId> {
        let Some((canvas_id, run_id)) = self.workbench_pending_runs.remove(step_id) else {
            return Err(anyhow!("No pending run for step `{}`.", step_id.as_str()));
        };
        match self.workbench.complete_step_execution(&canvas_id, &run_id) {
            Ok(result) => {
                self.workbench_last_execution_refusal = None;
                self.last_error = None;
                cx.notify();
                Ok(result.result_id)
            }
            Err(WorkbenchError::ExecutionRefused(refusal)) => {
                let msg = format!("{} {}", refusal.reason, refusal.remedy);
                self.workbench_last_execution_refusal = Some(*refusal);
                cx.notify();
                Err(anyhow!(msg))
            }
            Err(err) => {
                self.last_error = Some(err.to_string());
                cx.notify();
                Err(anyhow!("{err}"))
            }
        }
    }

    /// Author a downstream `Subtract from budget` step wired directly to an existing canonical
    /// saved `ResultId` (never retyped!) and a `Budget` currency scalar, ready for explicit Run.
    pub fn reuse_workbench_result_in_budget_subtraction(
        &mut self,
        result_id: &ResultId,
        raw_budget: &str,
        cx: &mut Context<Self>,
    ) -> Result<StepId> {
        let cid = self
            .active_workbench_canvas
            .clone()
            .ok_or_else(|| anyhow!("No active canvas."))?;
        let currency = match self.workbench.result(result_id).map(|r| &r.value) {
            Some(TypedValue::CurrencyScalar(amount)) => amount.currency.clone(),
            _ => {
                let msg =
                    "Only currency amount results can be subtracted from a budget.".to_string();
                self.last_error = Some(msg.clone());
                cx.notify();
                return Err(anyhow!(msg));
            }
        };
        let budget_cents = parse_decimal_to_cents(raw_budget).map_err(|err| {
            let msg = err.to_string();
            self.last_error = Some(msg.clone());
            cx.notify();
            anyhow!(msg)
        })?;
        let budget_pos = self.next_workbench_card_position(&cid, 0);
        let (budget_obj, _) = self
            .workbench
            .add_object_to_canvas(
                &cid,
                "Budget",
                TypedValue::CurrencyScalar(MoneyAmount::from_cents(budget_cents, currency)),
                budget_pos,
            )
            .map_err(|err| anyhow!("{err}"))?;

        let existing_steps = self.workbench.canvas(&cid).map_or(0, |c| {
            c.placements
                .iter()
                .filter(|p| matches!(p.target, gpui_graph_workbench::PlacementTarget::Step { .. }))
                .count()
        });
        let step_lane = 1 + (existing_steps % 2);
        let sub_pos = self.next_workbench_card_position(&cid, step_lane);
        let (sub_step, sub_placement) = self
            .workbench
            .add_step_to_canvas(
                &cid,
                &OperationKindId::new(OP_SUBTRACT_CURRENCY),
                None,
                sub_pos,
            )
            .map_err(|err| anyhow!("{err}"))?;

        self.workbench
            .connect(
                &cid,
                RelationshipKind::UsesResult,
                ConnectionEndpoint::ObjectOutput {
                    object_id: budget_obj.object_id,
                },
                ConnectionTarget::StepInput {
                    step_id: sub_step.step_id.clone(),
                    port_id: PortId::new("budget"),
                },
            )
            .map_err(|err| anyhow!("{err}"))?;

        // Wire the canonical ResultId reference directly — never retyped!
        self.workbench
            .reuse_result_in_step(&cid, result_id, &sub_step.step_id, &PortId::new("amount"))
            .map_err(|err| anyhow!("{err}"))?;

        self.workbench_selected_placement = Some(sub_placement);
        self.last_error = None;
        self.last_notice = Some(
            "Connected saved result reference to Subtract from budget. Click Run calculation to compute."
                .to_string(),
        );
        cx.notify();
        Ok(sub_step.step_id)
    }

    /// Return all currently active Theorem agent runs across connected environments for
    /// Graph Workbench compact/full Operate overview (`GWB-MM-T03`).
    pub fn active_agent_runs(&self) -> Vec<(ScopedThreadKey, RunId, String, String, RunPhase)> {
        let mut out = Vec::new();
        for thread in self.catalog.all_threads() {
            if let Some(ref run_id) = thread.active_run_id
                && (thread.run_phase.is_active() || thread.run_phase == RunPhase::WaitingForUser)
            {
                let env_label = self
                    .environments
                    .get(&thread.key.environment_id)
                    .map(|e| e.label.clone())
                    .unwrap_or_else(|| thread.key.environment_id.as_str().to_string());
                out.push((
                    thread.key.clone(),
                    run_id.clone(),
                    thread.title.clone(),
                    env_label,
                    thread.run_phase,
                ));
            }
        }
        out.sort_by(|a, b| a.1.as_str().cmp(b.1.as_str()));
        out
    }

    /// Explicitly choose which named active run the Workbench bottom composer steers.
    /// Does NOT erase any retained draft for this target (`GWB-MM-T03`, `GWB-MM-T06`).
    pub fn select_workbench_steering_target(
        &mut self,
        target: ScopedThreadKey,
        run_id: RunId,
        cx: &mut Context<Self>,
    ) {
        let changed = self
            .workbench_steering_target
            .as_ref()
            .is_none_or(|(k, r)| k != &target || r != &run_id);
        self.workbench_steering_target = Some((target, run_id));
        if changed {
            self.workbench_steering_error = None;
        }
        cx.notify();
    }

    pub fn clear_workbench_steering_target(&mut self, cx: &mut Context<Self>) {
        self.workbench_steering_target = None;
        self.workbench_steering_error = None;
        cx.notify();
    }

    pub fn set_workbench_steering_draft(
        &mut self,
        target: &ScopedThreadKey,
        text: String,
        cx: &mut Context<Self>,
    ) {
        self.workbench_steering_drafts.insert(target.clone(), text);
        cx.notify();
    }

    pub fn workbench_steering_draft(&self, target: &ScopedThreadKey) -> String {
        self.workbench_steering_drafts
            .get(target)
            .cloned()
            .unwrap_or_default()
    }

    /// Send a real steering instruction (`POST /v1/theorem/agent/stream/{run_id}/commands`
    /// with `{"command": "message", "text": ...}`) to the named active Theorem run.
    ///
    /// Strictly distinguishes:
    /// - `PendingDelivery` (in-flight HTTP command, guarded against concurrent submission)
    /// - `DeliveryUncertain` (transport/5xx failure preserving immutable client key for safe retry)
    /// - `AcceptedQueued` (owner recorded `CHAT.MESSAGE.INBOUND` with `"chat-command:<key>"`, queued)
    /// - `Applied` (owner emitted `CHAT.MESSAGE.DELIVERED` on live stream)
    /// - `OutputAfterApplied` (subsequent output delta sliced strictly from post-application offset)
    /// - `EffectVerified` (explicitly correlated `CHAT.STEERING.EFFECT` artifact/outcome)
    /// - `Rejected` (owner refused command -> error shown, draft & target retained verbatim)
    pub fn steer_active_run_async(
        &mut self,
        target: ScopedThreadKey,
        run_id: RunId,
        explicit_text: Option<String>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let text = explicit_text
            .unwrap_or_else(|| self.workbench_steering_draft(&target))
            .trim()
            .to_string();
        if text.is_empty() {
            let msg = "Enter a steering instruction before applying it to this run.".to_string();
            self.workbench_steering_error = Some(msg.clone());
            cx.notify();
            return Err(anyhow!(msg));
        }

        if self.workbench_steering_in_flight.is_some()
            || self
                .catalog
                .thread(&target)
                .is_some_and(|t| has_in_flight_steering(&t.steering_records, &run_id))
        {
            let msg = format!(
                "A steering instruction for {} is already in flight; wait for acknowledgement before sending another.",
                run_id.as_str()
            );
            self.workbench_steering_error = Some(msg.clone());
            cx.notify();
            return Err(anyhow!(msg));
        }

        let client = self
            .environments
            .get(&target.environment_id)
            .ok_or_else(|| {
                let msg = format!(
                    "Environment `{}` is not connected; steering was not sent.",
                    target.environment_id.as_str()
                );
                self.workbench_steering_error = Some(msg.clone());
                cx.notify();
                anyhow!(msg)
            })?
            .client
            .clone();

        let reused_key = self
            .catalog
            .thread(&target)
            .and_then(|t| retry_steering_idempotency_key(&t.steering_records, &run_id, &text));
        let idem = reused_key
            .map(IdempotencyKey::new)
            .unwrap_or_else(|| Self::fresh_idempotency_key(&target.environment_id));
        let idem_str = idem.as_str().to_string();
        self.workbench_steering_target = Some((target.clone(), run_id.clone()));
        self.workbench_steering_drafts
            .insert(target.clone(), text.clone());
        self.workbench_steering_error = None;
        self.workbench_steering_in_flight = Some(idem_str.clone());

        if let Some(thread) = self.catalog.thread_mut(&target) {
            begin_steering_submission(
                &mut thread.steering_records,
                &idem_str,
                run_id.clone(),
                text.clone(),
            );
        }
        cx.notify();

        let (tx, rx) = std::sync::mpsc::channel();
        let run_for_http = run_id.clone();
        let text_for_http = text.clone();
        self.runtime.spawn(async move {
            let res = client
                .send_run_message(&run_for_http, &text_for_http, &idem)
                .await
                .map_err(|err| match err {
                    TheoremChatError::Problem {
                        status,
                        code,
                        detail,
                    } => (status >= 500, code, detail),
                    TheoremChatError::Transport(t) => {
                        (true, "transport_uncertain".to_string(), t.to_string())
                    }
                    other => (true, "delivery_uncertain".to_string(), other.to_string()),
                });
            let _ = tx.send(res);
        });

        let target_for_reply = target;
        let run_for_reply = run_id;
        let sent_text = text;
        cx.spawn(async move |this, cx| {
            let reply = loop {
                match rx.try_recv() {
                    Ok(reply) => break reply,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        break Err((
                            true,
                            "delivery_uncertain".to_string(),
                            "Steering response channel closed before the owner confirmed delivery."
                                .to_string(),
                        ));
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        cx.background_executor()
                            .timer(Duration::from_millis(16))
                            .await;
                    }
                }
            };
            let _ = this.update(cx, |ctrl, cx| {
                if ctrl.workbench_steering_in_flight.as_deref() == Some(idem_str.as_str()) {
                    ctrl.workbench_steering_in_flight = None;
                }
                match reply {
                    Ok(receipt) => {
                        ctrl.workbench_steering_error = None;
                        if ctrl
                            .workbench_steering_drafts
                            .get(&target_for_reply)
                            .is_some_and(|d| d.trim() == sent_text.trim())
                        {
                            ctrl.workbench_steering_drafts.remove(&target_for_reply);
                        }
                        if let Some(thread) = ctrl.catalog.thread_mut(&target_for_reply) {
                            reconcile_steering_http_receipt(
                                &mut thread.steering_records,
                                &idem_str,
                                &run_for_reply,
                                &receipt.message_id,
                                receipt.idempotency_key,
                                receipt.seq,
                                &receipt.text,
                            );
                        }
                        ctrl.last_notice = Some(format!(
                            "Steering queued for {} at its next checkpoint (not yet applied).",
                            run_for_reply.as_str()
                        ));
                    }
                    Err((is_uncertain, code, detail)) => {
                        let already_confirmed_by_sse = ctrl
                            .catalog
                            .thread_mut(&target_for_reply)
                            .is_some_and(|thread| {
                                reconcile_steering_failure(
                                    &mut thread.steering_records,
                                    &idem_str,
                                    &run_for_reply,
                                    is_uncertain,
                                    code.clone(),
                                    detail.clone(),
                                )
                            });
                        if already_confirmed_by_sse {
                            ctrl.workbench_steering_error = None;
                            if ctrl
                                .workbench_steering_drafts
                                .get(&target_for_reply)
                                .is_some_and(|d| d.trim() == sent_text.trim())
                            {
                                ctrl.workbench_steering_drafts.remove(&target_for_reply);
                            }
                            ctrl.last_notice = Some(format!(
                                "Steering confirmed on live stream for {}.",
                                run_for_reply.as_str()
                            ));
                        } else if is_uncertain {
                            ctrl.workbench_steering_error = Some(format!(
                                "Delivery uncertain for {} ({code}): {detail}. Your draft and command key were kept so retrying will not duplicate the instruction.",
                                run_for_reply.as_str()
                            ));
                        } else {
                            ctrl.workbench_steering_error = Some(format!(
                                "Owner rejected steering for {} ({code}): {detail}. Your draft and target remain intact.",
                                run_for_reply.as_str()
                            ));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();

        Ok(())
    }

    /// Stop one specifically named active Theorem run (supported compact control in `T03`)
    /// without disturbing sibling runs.
    pub fn stop_specific_run_async(
        &mut self,
        target: ScopedThreadKey,
        run_id: RunId,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let client = self
            .environments
            .get(&target.environment_id)
            .ok_or_else(|| anyhow!("missing environment"))?
            .client
            .clone();
        let idem = Self::fresh_idempotency_key(&target.environment_id);
        let (tx, rx) = std::sync::mpsc::channel();
        let rid_http = run_id.clone();
        self.runtime.spawn(async move {
            let res = client
                .cancel_run(&rid_http, Some("user_requested"), &idem)
                .await;
            let _ = tx.send(res);
        });
        cx.spawn(async move |this, cx| {
            let reply = loop {
                match rx.try_recv() {
                    Ok(reply) => break reply,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        cx.background_executor()
                            .timer(Duration::from_millis(16))
                            .await;
                    }
                }
            };
            let _ = this.update(cx, |ctrl, cx| {
                match reply {
                    Ok(_) => {
                        if let Some(thread) = ctrl.catalog.thread_mut(&target)
                            && thread.active_run_id.as_ref() == Some(&run_id)
                        {
                            thread.run_phase = RunPhase::Cancelled;
                            thread.active_run_id = None;
                        }
                        ctrl.last_notice = Some(format!(
                            "Stopped run {}. Other runs remain unaffected.",
                            run_id.as_str()
                        ));
                    }
                    Err(err) => {
                        ctrl.last_error =
                            Some(format!("Could not stop run {}: {err}", run_id.as_str()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        Ok(())
    }
}

/// One update from a background run task, with the authority it speaks for.
struct StreamUpdate {
    target: ScopedThreadKey,
    /// The environment's connection generation when the task started.
    generation: u64,
    msg: StreamUpdateMsg,
}

/// Where a run task sends its updates, each stamped with the authority it started under.
struct StreamUpdates {
    target: ScopedThreadKey,
    generation: u64,
    tx: std::sync::mpsc::Sender<StreamUpdate>,
}

impl StreamUpdates {
    fn send(&self, msg: StreamUpdateMsg) {
        let _ = self.tx.send(StreamUpdate {
            target: self.target.clone(),
            generation: self.generation,
            msg,
        });
    }
}

enum StreamUpdateMsg {
    Admitted {
        user_msg: ThreadMessage,
        run_id: RunId,
        thread_revision: Revision,
        /// The text this turn sent; only a draft still holding it is consumed.
        sent_text: String,
    },
    Progress {
        run_id: RunId,
        assistant_text: String,
        live_parts: Vec<MessagePart>,
        steering_records: Vec<RunSteeringRecord>,
        phase: RunPhase,
        cursor: platinum_core::ids::SequenceCursor,
    },
    Finished {
        run_id: RunId,
        projector: Box<StreamProjector>,
        authoritative_detail: Option<Box<platinum_theorem::chat_client::WireThreadView>>,
    },
    /// The owner refused the turn, or its answer was lost before it arrived.
    SendFailed { err: TheoremChatError },
    /// The run's event stream could not be opened; the run itself goes on at its owner.
    Interrupted {
        run_id: RunId,
        err: TheoremChatError,
    },
}

impl StreamUpdateMsg {
    /// Whether no update follows this one.
    const fn ends_stream(&self) -> bool {
        matches!(self, Self::Finished { .. } | Self::SendFailed { .. })
    }

    /// The run this update is about; `None` for a turn's own admission or refusal.
    const fn run_id(&self) -> Option<&RunId> {
        match self {
            Self::Progress { run_id, .. }
            | Self::Finished { run_id, .. }
            | Self::Interrupted { run_id, .. } => Some(run_id),
            Self::Admitted { .. } | Self::SendFailed { .. } => None,
        }
    }
}

/// How many times a run's event stream is opened before the run is left to reattach later.
const RUN_STREAM_ATTEMPTS: u32 = 4;

/// Send one admitted turn, then follow its run (see [`follow_run`]).
///
/// The live UI and the synchronous test path both run this, so both send the same
/// envelope and project the same events.
async fn run_turn(client: TheoremChatClient, admission: TurnAdmission, updates: StreamUpdates) {
    let turn = match client.send_turn(&admission).await {
        Ok(turn) => turn,
        Err(err) => {
            updates.send(StreamUpdateMsg::SendFailed { err });
            return;
        }
    };
    let run_id = RunId::new(turn.run.run_id.clone());
    updates.send(StreamUpdateMsg::Admitted {
        user_msg: turn.record.into_domain(),
        run_id: run_id.clone(),
        thread_revision: Revision(turn.thread_revision),
        sent_text: admission.prompt_text,
    });
    let projector = StreamProjector::for_run(run_id.clone(), 1);
    follow_run(client, run_id, projector, updates).await;
}

/// Follow a run's ordered events from where `projector` stands until the run settles,
/// opening its stream at most [`RUN_STREAM_ATTEMPTS`] times, then read the owner's thread.
async fn follow_run(
    client: TheoremChatClient,
    run_id: RunId,
    mut projector: StreamProjector,
    updates: StreamUpdates,
) {
    for _ in 0..RUN_STREAM_ATTEMPTS {
        match client
            .stream_run_events(&run_id, projector.resume_after_seq())
            .await
        {
            Ok(mut events) => {
                while let Some(chunk) = events.recv().await {
                    projector.ingest(1, chunk);
                    updates.send(StreamUpdateMsg::Progress {
                        run_id: run_id.clone(),
                        assistant_text: projector.assistant_text().to_string(),
                        live_parts: projector.live_parts(),
                        steering_records: projector.steering_records().to_vec(),
                        phase: projector.phase(),
                        cursor: projector.applied_cursor(),
                    });
                }
            }
            Err(err) => {
                updates.send(StreamUpdateMsg::Interrupted {
                    run_id: run_id.clone(),
                    err,
                });
                break;
            }
        }
        if projector.phase().is_settled() && !projector.has_gap() {
            break;
        }
    }
    let authoritative_detail = client
        .get_thread(&updates.target.thread_id)
        .await
        .ok()
        .map(Box::new);
    updates.send(StreamUpdateMsg::Finished {
        run_id,
        projector: Box::new(projector),
        authoritative_detail,
    });
}

/// The value a decision attempt records, which a retry of that attempt replays.
fn attempted_value(choice: &DecisionChoice) -> String {
    match choice {
        DecisionChoice::Allow => "allow".into(),
        DecisionChoice::Reject => "reject".into(),
        DecisionChoice::Option(option_id) => option_id.clone(),
    }
}

/// The choice a failed attempt on `part` made (the inverse of [`attempted_value`]).
fn replayed_choice(part: &MessagePart) -> Option<DecisionChoice> {
    let Some(RequestDeliveryState::RetryableFailure {
        attempted_value, ..
    }) = part.effective_delivery()
    else {
        return None;
    };
    match part {
        MessagePart::Question { .. } => Some(DecisionChoice::Option(attempted_value)),
        MessagePart::Approval { .. } if attempted_value == "allow" => Some(DecisionChoice::Allow),
        MessagePart::Approval { .. } => Some(DecisionChoice::Reject),
        _ => None,
    }
}

/// One submission of a decision, as its reply must find it.
struct DecisionAttempt {
    target: ScopedThreadKey,
    request_id: RequestId,
    origin_account: Option<AccountId>,
    choice: DecisionChoice,
    attempted_value: String,
    idempotency_key: String,
    attempt_count: u32,
}

/// Where a decision is sent: the request's run over its environment's connection, or
/// why it cannot be sent without one of them.
fn decision_route(
    run: Option<RunId>,
    connected: Option<TheoremChatClient>,
    environment_id: &EnvironmentId,
) -> Result<(RunId, TheoremChatClient), String> {
    match (run, connected) {
        (Some(run_id), Some(client)) => Ok((run_id, client)),
        (None, _) => Err("No active Theorem run is bound to this decision request.".to_string()),
        (_, None) => Err(format!(
            "Environment `{environment_id}` is not connected; the decision was not sent."
        )),
    }
}

/// Wait off the UI thread for the one value `rx` will carry, checking it every frame.
/// `None` means its sender went away without sending.
async fn receive_polled<T>(
    rx: std::sync::mpsc::Receiver<T>,
    cx: &mut gpui_kit::AsyncApp,
) -> Option<T> {
    loop {
        match rx.try_recv() {
            Ok(value) => return Some(value),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => return None,
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
            }
        }
    }
}

/// The part a decision attempt's reply applies to: its request on its thread, while the
/// thread is still viewed from the attempt's account and the request is still being
/// submitted under the attempt's idempotency key. A reply finding anything else is stale.
fn attempted_decision_part<'a>(
    catalog: &'a mut ThreadCatalog,
    attempt: &DecisionAttempt,
) -> Option<&'a mut MessagePart> {
    let thread = catalog.thread_mut(&attempt.target)?;
    // A reply sent from another account's view of this thread does not cross over.
    if let (Some(bound), Some(origin)) = (&thread.selected_account_id, &attempt.origin_account)
        && bound != origin
    {
        return None;
    }
    let (part, _) = decision_part_mut(&mut thread.messages, &attempt.request_id)?;
    let sent_by_this_attempt = matches!(
        part.effective_delivery(),
        Some(RequestDeliveryState::Submitting { idempotency_key, .. })
            if idempotency_key == attempt.idempotency_key
    );
    sent_by_this_attempt.then_some(part)
}

/// What a choice answers: whether it approves, and the option it selects.
fn chosen_outcome(choice: &DecisionChoice) -> (bool, Option<&str>) {
    match choice {
        DecisionChoice::Allow => (true, None),
        DecisionChoice::Reject => (false, None),
        DecisionChoice::Option(option_id) => (true, Some(option_id.as_str())),
    }
}

/// The decision request `request_id` among `messages`, with the run it belongs to: the
/// part's own run, else its message's.
fn decision_part_mut<'a>(
    messages: &'a mut [ThreadMessage],
    request_id: &RequestId,
) -> Option<(&'a mut MessagePart, Option<RunId>)> {
    messages.iter_mut().find_map(|message| {
        let message_run = message.run_id.clone();
        message.parts.iter_mut().find_map(|part| {
            let part_run = match &*part {
                MessagePart::Question {
                    request_id: id,
                    run_id,
                    ..
                }
                | MessagePart::Approval {
                    request_id: id,
                    run_id,
                    ..
                } if id == request_id => run_id.clone().or_else(|| message_run.clone()),
                _ => return None,
            };
            Some((part, part_run))
        })
    })
}

enum AuthFlowEvent {
    CodeIssued {
        environment_id: EnvironmentId,
        origin: String,
        attempt_id: String,
        user_code: String,
        verification_uri: String,
    },
    Completed {
        label: String,
        session: AuthenticatedSession,
    },
}

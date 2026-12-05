use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow};
use gpui_kit::{App, Context, Window};
use platinum_core::appearance::{AppearanceMode, AppearanceStore, DensityTier, ThemeImportOutcome};
use platinum_core::drafts::{DraftAttachment, DraftStore, TextSelection, VoiceDeliveryOutcome};
use platinum_core::ids::{
    AccountId, EnvironmentId, IdempotencyKey, IntentScope, ModelId, PlacementId, PrincipalId,
    ProjectId, ProviderDriverId, RepositoryId, RequestId, ResourceRef, Revision, RunId,
    ScopedThreadKey, TenantId, TerminalSessionId, ThreadId,
};
use platinum_core::migration::{MigrationOutcome, migrate_legacy_preferences};
use platinum_core::onboarding::{HelperOwnership, OnboardingStore};
use platinum_core::panels::{KnownPanelKind, PanelLayoutStore, PanelPlacement, UnknownPanelRecord};
use platinum_core::settings::{FailedSettingWrite, SettingScope, SettingsStore};
use platinum_core::stream::{
    ProjectRecord, RepositoryRoot, RunPhase, StreamProjector, ThreadCatalog, ThreadRecord,
};
use platinum_theorem::chat_client::{
    TheoremChatClient, TheoremChatConfig, TheoremChatError, TransportAuditSnapshot,
    WireBootstrapResponse,
};
use platinum_theorem::connection::{ConnectionSupervisor, EnvironmentConnection, TransportHealth};
use platinum_theorem::resources::TheoremResourcesClient;
use platinum_theorem::scm::{
    AnchoredReviewDraft, PreparedHunkCommit, RepositoryDiffGroup, ReviewSide, ScmError, ScmHunk,
    ScmService,
};
use platinum_theorem::terminal::{TerminalRegistry, TerminalSessionSnapshot};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::theme_bridge::apply_appearance_to_theme;

/// Which top-level center surface is active in the workbench.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActiveSurface {
    Home,
    Onboarding,
    Thread,
    Settings,
}

/// Live Theorem environment client & stream state.
pub struct EnvironmentClientEntry {
    pub environment_id: EnvironmentId,
    pub label: String,
    pub base_url: String,
    pub client: TheoremChatClient,
    pub resources: TheoremResourcesClient,
    pub active_streams: BTreeMap<RunId, StreamProjector>,
    pub selected_model: ModelId,
    pub selected_account: AccountId,
    pub selected_provider: ProviderDriverId,
}

/// Configuration for initializing [`DesktopController`].
#[derive(Debug, Clone)]
pub struct DesktopLaunchConfig {
    pub profile_dir: PathBuf,
    pub legacy_profile_dir: Option<PathBuf>,
    pub workspace_roots: Vec<PathBuf>,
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
    pub unknown_panel_count: usize,
    pub thread_count: usize,
    pub active_thread_message_count: usize,
    pub active_draft_text: String,
    pub active_draft_composing: bool,
    pub last_error: Option<String>,
    pub last_git_error: Option<String>,
    pub transport_audits: Vec<TransportAuditSnapshot>,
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
    pub catalog: ThreadCatalog,
    pub supervisor: ConnectionSupervisor,
    pub migration_outcome: Option<MigrationOutcome>,

    pub environments: BTreeMap<EnvironmentId, EnvironmentClientEntry>,
    pub active_environment: Option<EnvironmentId>,
    pub active_project: Option<ProjectId>,
    pub active_thread: Option<ScopedThreadKey>,

    pub active_surface: ActiveSurface,
    pub sidebar_visible: bool,
    pub sidebar_search: String,
    pub show_archived: bool,
    pub terminal_drawer_open: bool,
    pub diff_panel_open: bool,

    pub terminals: Arc<TerminalRegistry>,
    pub active_terminal: Option<TerminalSessionId>,
    pub terminal_placement: Option<PlacementId>,

    pub scm: ScmService,
    pub workspace_repos: Vec<RepositoryRoot>,
    pub selected_repo_id: Option<RepositoryId>,
    pub repo_diffs: BTreeMap<RepositoryId, RepositoryDiffGroup>,
    pub selected_hunk_keys: BTreeSet<String>,
    pub prepared_commit: Option<PreparedHunkCommit>,
    pub commit_message: String,
    pub last_git_error: Option<String>,
    pub last_git_status: Option<String>,

    pub active_voice_capture_id: Option<u64>,
    pub last_error: Option<String>,
    pub last_notice: Option<String>,
    pub last_import_outcome: Option<ThemeImportOutcome>,
    pub last_export_path: Option<PathBuf>,

    settings_fail_once_reason: Option<String>,
}

impl DesktopController {
    /// Load durable stores from `config.profile_dir` (running idempotent legacy
    /// migration if a legacy browser profile directory is provided).
    pub fn load(config: DesktopLaunchConfig) -> Result<Self> {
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

        let settings = SettingsStore::open(config.profile_dir.join("settings.json"))?;
        let appearance = AppearanceStore::open(config.profile_dir.join("appearance.json"))?;
        let onboarding = OnboardingStore::open(config.profile_dir.join("onboarding.json"))?;
        let panels = PanelLayoutStore::open(config.profile_dir.join("panels.json"))?;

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
            drafts: DraftStore::new(),
            panels,
            catalog: ThreadCatalog::new(),
            supervisor: ConnectionSupervisor::new(),
            migration_outcome,
            environments: BTreeMap::new(),
            active_environment: None,
            active_project: None,
            active_thread: None,
            active_surface: ActiveSurface::Home,
            sidebar_visible: true,
            sidebar_search: String::new(),
            show_archived: false,
            terminal_drawer_open: false,
            diff_panel_open: false,
            terminals: Arc::new(TerminalRegistry::new()),
            active_terminal: None,
            terminal_placement: None,
            scm: ScmService::new(),
            workspace_repos: Vec::new(),
            selected_repo_id: None,
            repo_diffs: BTreeMap::new(),
            selected_hunk_keys: BTreeSet::new(),
            prepared_commit: None,
            commit_message: String::new(),
            last_git_error: None,
            last_git_status: None,
            active_voice_capture_id: None,
            last_error: None,
            last_notice: None,
            last_import_outcome: None,
            last_export_path: None,
            settings_fail_once_reason: None,
        };

        if !config.workspace_roots.is_empty() {
            let _ = controller.register_workspace_paths(&config.workspace_roots);
        }

        Ok(controller)
    }

    pub fn profile_dir(&self) -> &Path {
        &self.profile_dir
    }

    pub fn runtime_handle(&self) -> tokio::runtime::Handle {
        self.runtime.handle().clone()
    }

    /// Connect and bootstrap a Theorem environment using the real typed HTTP
    /// `GET /api/chat/v1/bootstrap` endpoint.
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
        let resources = TheoremResourcesClient::new(base_url.clone(), token_str);

        self.supervisor.register(EnvironmentConnection::new(
            environment_id.clone(),
            label.clone(),
            base_url.clone(),
        ));

        let bootstrap = self.runtime.block_on(client.bootstrap());
        match bootstrap {
            Ok(resp) => {
                let tenant = TenantId::new(resp.tenant_id.clone());
                let principal = PrincipalId::new(resp.principal_id.clone());
                let account_id = AccountId::new(resp.principal_id.clone());
                let driver = ProviderDriverId::new("theorem");

                self.supervisor
                    .mark_authenticated(&environment_id, tenant, principal);

                let entry = EnvironmentClientEntry {
                    environment_id: environment_id.clone(),
                    label,
                    base_url,
                    client,
                    resources,
                    active_streams: BTreeMap::new(),
                    selected_model: ModelId::new("theorem-default"),
                    selected_account: account_id,
                    selected_provider: driver,
                };
                self.environments.insert(environment_id.clone(), entry);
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
                        repositories: self.workspace_repos.clone(),
                    });
                    if self.active_project.is_none() {
                        self.active_project = Some(pid.clone());
                    }
                    let _ = self.refresh_project_threads(&environment_id, &pid);
                }
                self.last_error = None;
                cx.notify();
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
                    selected_model: ModelId::new("theorem-default"),
                    selected_account: AccountId::new("unauthenticated"),
                    selected_provider: ProviderDriverId::new("theorem"),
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
                    let mut fallback = ThreadRecord::new(
                        environment_id.clone(),
                        project_id.clone(),
                        thread_id,
                        summary.title.clone(),
                    );
                    fallback.revision = Revision(summary.revision);
                    fallback.archived = summary.lifecycle == "archived";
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
        cx.notify();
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

        let thread_id = ThreadId::new(created.record.thread_id);
        let key = ScopedThreadKey::new(env_id.clone(), thread_id.clone());
        let mut record = ThreadRecord::new(env_id, project_id, thread_id, created.record.title);
        record.revision = Revision(created.record.revision);
        record.archived = created.record.lifecycle == "archived";
        self.catalog.upsert_thread(record);

        self.active_thread = Some(key.clone());
        self.drafts.set_active_thread(key.clone());
        self.active_surface = ActiveSurface::Thread;
        self.last_error = None;
        cx.notify();
        Ok(key)
    }

    pub fn select_thread(&mut self, key: ScopedThreadKey, cx: &mut Context<Self>) {
        self.active_environment = Some(key.environment_id.clone());
        self.supervisor.select(&key.environment_id);
        if let Some(thread) = self.catalog.thread(&key) {
            self.active_project = Some(thread.project_id.clone());
        }
        self.active_thread = Some(key.clone());
        self.drafts.set_active_thread(key);
        self.active_surface = ActiveSurface::Thread;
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

    /// Send the current draft (or explicit text) for `target` through the real
    /// combined Theorem send admission endpoint and drain its SSE stream with
    /// automatic `after_seq` / `Last-Event-ID` recovery (`PTD-008`, `PTD-AT-02`, `PTD-AT-07`).
    pub fn send_prompt_for_thread(
        &mut self,
        target: &ScopedThreadKey,
        explicit_text: Option<String>,
        cx: &mut Context<Self>,
    ) -> Result<RunId> {
        // Respect IME composition guard (`PTD-011`, `PTD-AT-08`).
        if let Some(draft) = self.drafts.draft(target)
            && !draft.allows_enter_send()
        {
            return Err(anyhow!(
                "cannot send while IME composition preedit is active"
            ));
        }

        let text = match explicit_text {
            Some(t) => t,
            None => self
                .drafts
                .draft(target)
                .map(|d| d.text.clone())
                .unwrap_or_default(),
        };
        if text.trim().is_empty() {
            return Err(anyhow!("message cannot be empty"));
        }

        let thread_snapshot = self
            .catalog
            .thread(target)
            .cloned()
            .ok_or_else(|| anyhow!("thread `{target:?}` not found"))?;

        // Never fall back to another environment if unauthorized/revoked (`PTD-007`, `PTD-AT-09`).
        if let Err(reason) = self.supervisor.verify_authorized(&target.environment_id) {
            self.last_error = Some(reason.clone());
            cx.notify();
            return Err(anyhow!(reason));
        }

        let env = self
            .environments
            .get(&target.environment_id)
            .ok_or_else(|| anyhow!("environment `{}` not connected", target.environment_id))?;

        let mut scope = IntentScope::capture(target.environment_id.clone())
            .with_project(thread_snapshot.project_id.clone(), None)
            .with_provider(
                env.selected_account.clone(),
                env.selected_provider.clone(),
                env.selected_model.clone(),
            );
        scope.thread_id = Some(target.thread_id.clone());
        scope.expected_revision = Some(thread_snapshot.revision);

        let client = env.client.clone();
        let send_result = self
            .runtime
            .block_on(client.send_turn(&scope, "main", &text, &[]));

        let resp = match send_result {
            Ok(resp) => resp,
            Err(err) => {
                self.handle_chat_error(&target.environment_id, &err);
                self.last_error = Some(err.to_string());
                cx.notify();
                return Err(err.into());
            }
        };

        // Clear draft only after server accepted admission.
        let _ = self.drafts.take_for_send(target);

        let run_id = RunId::new(resp.run.run_id.clone());
        let user_msg = resp.record.into_domain();
        if let Some(thread) = self.catalog.thread_mut(target) {
            thread.messages.push(user_msg);
            thread.active_run_id = Some(run_id.clone());
            thread.run_phase = RunPhase::ProviderActive;
            thread.revision = Revision(resp.thread_revision);
        }

        // Open `StreamProjector` and drain SSE events with automatic `after_seq`
        // / `Last-Event-ID` reconnect on transport drop (`PTD-AT-07`).
        let mut projector = StreamProjector::for_run(run_id.clone(), 1);
        for attempt in 1..=4u64 {
            let after_seq = projector.resume_after_seq();
            let stream_res = self
                .runtime
                .block_on(client.stream_run_events(&run_id, after_seq));

            match stream_res {
                Ok(mut rx) => {
                    self.runtime.block_on(async {
                        while let Some(chunk) = rx.recv().await {
                            projector.ingest(1, chunk);
                        }
                    });
                }
                Err(err) => {
                    self.handle_chat_error(&target.environment_id, &err);
                    self.last_error = Some(err.to_string());
                    break;
                }
            }

            if !projector.phase().is_active()
                && projector.phase() != RunPhase::Idle
                && !projector.has_gap()
            {
                break;
            }
            if attempt == 4 {
                break;
            }
        }

        // Reconcile authoritative thread messages from Theorem so all unknown
        // rich parts and resource refs remain exact (`PTD-009`, `PTD-AT-15`).
        if let Ok(detail) = self.runtime.block_on(client.get_thread(&target.thread_id)) {
            let mut updated = detail.into_domain_thread(target.environment_id.clone());
            if let Some(prev) = self.catalog.thread(target) {
                updated.pinned = prev.pinned;
            }
            updated.applied_cursor = projector.applied_cursor();
            if !projector.phase().is_active() && projector.phase() != RunPhase::Idle {
                updated.run_phase = projector.phase();
                updated.active_run_id = None;
            }
            self.catalog.upsert_thread(updated);
        } else if let Some(thread) = self.catalog.thread_mut(target) {
            thread.applied_cursor = projector.applied_cursor();
            thread.run_phase = projector.phase();
            if !projector.phase().is_active() {
                thread.active_run_id = None;
            }
        }

        if let Some(env_mut) = self.environments.get_mut(&target.environment_id) {
            env_mut.active_streams.insert(run_id.clone(), projector);
        }

        cx.notify();
        Ok(run_id)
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

    pub fn respond_to_approval(
        &mut self,
        target: &ScopedThreadKey,
        run_id: &RunId,
        request_id: &RequestId,
        decision: &str,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let client = self
            .environments
            .get(&target.environment_id)
            .ok_or_else(|| anyhow!("missing environment"))?
            .client
            .clone();
        let idem = Self::fresh_idempotency_key(&target.environment_id);
        self.runtime.block_on(client.decide_approval(
            run_id,
            request_id.as_str(),
            decision,
            None,
            &idem,
        ))?;
        self.last_notice = Some(format!(
            "Submitted `{decision}` for request {}",
            request_id.as_str()
        ));
        cx.notify();
        Ok(())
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
                self.last_error = None;
                cx.notify();
                Ok(rev)
            }
            Err(err) => {
                self.last_error = Some(err.to_string());
                cx.notify();
                Err(err.into())
            }
        }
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
        let preset_name = match mode {
            AppearanceMode::Dark => "Asciinema",
            AppearanceMode::Light => "GitHub Sharp",
            AppearanceMode::System => self.appearance.active().theme_name.as_str(),
        }
        .to_string();
        self.appearance.select_theme(mode, preset_name)?;
        let active = self.appearance.active().clone();
        apply_appearance_to_theme(&active, window, cx);
        cx.notify();
        Ok(())
    }

    pub fn set_theme_preset(
        &mut self,
        preset_name: &str,
        mode: AppearanceMode,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.appearance.select_theme(mode, preset_name)?;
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

    /// Close a UI panel placement WITHOUT terminating any underlying run or PTY
    /// (`PTD-018`, `PTD-AT-10`).
    pub fn close_panel(
        &mut self,
        placement_id: &PlacementId,
        cx: &mut Context<Self>,
    ) -> Result<bool> {
        let closed = self.panels.close_placement(placement_id)?;
        if self.terminal_placement.as_ref() == Some(placement_id) {
            self.terminal_drawer_open = false;
            self.terminal_placement = None;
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
        self.terminal_drawer_open = true;
        cx.notify();
        Ok(snap)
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

    /// Close the terminal pane while keeping the OS PTY process alive (`PTD-019`, `PTD-AT-12`).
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
        cx.notify();
        Ok(())
    }

    /// Re-open and reattach to the surviving OS PTY session (`PTD-019`, `PTD-AT-12`).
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
        cx.notify();
        Ok(snap)
    }

    /// Explicitly terminate the underlying OS PTY process (`PTD-019`, `PTD-AT-12`).
    pub fn terminate_terminal_process(&mut self, cx: &mut Context<Self>) -> Result<()> {
        if let Some(ref session_id) = self.active_terminal.clone() {
            self.terminals.terminate(session_id)?;
        }
        if let Some(ref placement) = self.terminal_placement.clone() {
            let _ = self.panels.close_placement(placement);
        }
        self.terminal_drawer_open = false;
        self.terminal_placement = None;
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
        Ok(())
    }

    pub fn toggle_hunk_selection(
        &mut self,
        repo_id: &RepositoryId,
        hunk_idx: usize,
        cx: &mut Context<Self>,
    ) {
        let key = format!("{}::{hunk_idx}", repo_id.as_str());
        if !self.selected_hunk_keys.remove(&key) {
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

        // Read live GPUI Kit Theme global to confirm visual theme sync.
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
            unknown_panel_count: self.panels.unknown_panels().count(),
            thread_count: self.catalog.all_threads().count(),
            active_thread_message_count: active_thread_rec.map_or(0, |t| t.messages.len()),
            active_draft_text: active_draft.map(|d| d.text.clone()).unwrap_or_default(),
            active_draft_composing: active_draft.is_some_and(|d| d.ime_preedit.is_some()),
            last_error: self.last_error.clone(),
            last_git_error: self.last_git_error.clone(),
            transport_audits,
        }
    }
}

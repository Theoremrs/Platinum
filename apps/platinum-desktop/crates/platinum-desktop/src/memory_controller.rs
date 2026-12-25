//! Memory, Sources, Beliefs, Forks, Archive, Paired Devices, and Incognito
//! controller methods on [`DesktopController`].

use anyhow::{Result, anyhow};
use gpui_kit::Context;
use platinum_core::incognito::{
    ExternalActionKind, IncognitoSessionState, IncognitoTeardownReceipt,
};
use platinum_core::onboarding::{IntakeStartingChoice, ProcessingMode};
use platinum_core::sources::{
    ActionableSourceError, CoverageGap, CoverageInterval, LocalDiscoveryPreview, OptedInSourceRoot,
    PairedDeviceState, PairedProcessorStatus, SourceConnectionSummary, SourceControlCommand,
    SourceStatus, StageCounts,
};
use platinum_theorem::memory::{
    ArchiveExportRequest, ArchivePreviewRequest, ArchiveRestoreRequest, CreateForkRequest,
    SourceConnectGrants, SourceConnectRequest, SourceConnectionView, SourceControlRequest,
    SourcePreviewRequest, TheoremMemoryClient,
};

use std::sync::atomic::{AtomicU64, Ordering};

use crate::controller::DesktopController;

static NEXT_MEMORY_OP_SEQ: AtomicU64 = AtomicU64::new(1);

fn fresh_op_id(prefix: &str) -> String {
    let seq = NEXT_MEMORY_OP_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("op-{prefix}-{seq}")
}

impl DesktopController {
    fn active_memory_client(&self) -> Result<TheoremMemoryClient> {
        let env_id = self
            .active_environment
            .as_ref()
            .ok_or_else(|| anyhow!("no connected Theorem environment"))?;
        let entry = self
            .environments
            .get(env_id)
            .ok_or_else(|| anyhow!("environment `{env_id}` not connected"))?;
        Ok(TheoremMemoryClient::new(entry.client.config().clone())?)
    }

    /// Record the §1 starting choice (`CodingHistory`, `FullHistory`, `StartFresh`).
    pub fn choose_onboarding_starting_intake(
        &mut self,
        choice: IntakeStartingChoice,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.onboarding.choose_starting_intake(choice)?;
        cx.notify();
        Ok(())
    }

    /// Run read-only local discovery ONLY on explicitly opted-in roots (`§3.4`, `M14`).
    pub fn preview_local_sources(
        &mut self,
        preset: IntakeStartingChoice,
        processing_mode: ProcessingMode,
        storage_location: impl Into<String>,
        roots: Vec<OptedInSourceRoot>,
        cx: &mut Context<Self>,
    ) -> LocalDiscoveryPreview {
        let preview = self.discoverer.preview_explicit_roots(
            preset,
            processing_mode,
            storage_location,
            &roots,
        );
        self.sources.last_preview = Some(preview.clone());
        cx.notify();
        preview
    }

    /// Preview + connect a source over `/api/memory/v1/sources/*` and update local state.
    pub fn connect_source_via_owner(
        &mut self,
        adapter: &str,
        preset: IntakeStartingChoice,
        keep_up_to_date: bool,
        cx: &mut Context<Self>,
    ) -> Result<SourceConnectionSummary> {
        let client = self.active_memory_client()?;
        let mode = self.onboarding.record().default_processing_mode;
        let perms = self.onboarding.record().default_permissions.clone();
        perms.validate_for_mode(mode)?;
        let preview_req = SourcePreviewRequest {
            adapter: adapter.to_string(),
            preset: preset.wire_name().to_string(),
            account_ref: Some("local".into()),
            device_ref: Some("local-mac".into()),
            partitions: Some(vec!["sessions".into()]),
            since: None,
            until: None,
            processing_mode: mode.wire_name().to_string(),
            allow_remote_model: Some(perms.allow_remote_model),
        };
        let connected = self.runtime_handle().block_on(async {
            let preview = client.preview_source(&preview_req).await?;
            let connect_req = SourceConnectRequest {
                preview_id: preview.preview_id,
                operation_id: fresh_op_id("connect"),
                grants: SourceConnectGrants {
                    partitions: vec!["sessions".into()],
                    purposes: vec!["coding_context".into()],
                    allow_raw_storage: perms.allow_raw_storage,
                    allow_server_storage: perms.allow_server_storage,
                    allow_cross_device_sync: perms.allow_cross_device_sync,
                    allow_remote_model: perms.allow_remote_model,
                    allow_training: perms.allow_training,
                },
                keep_up_to_date,
                excluded_items: None,
                retention: mode.wire_name().to_string(),
            };
            client.connect_source(&connect_req).await
        })?;
        let summary = source_summary_from_wire(connected.connection);
        self.sources.upsert_source(summary.clone());
        cx.notify();
        Ok(summary)
    }

    /// Refresh connected sources and review queue from `/api/memory/v1/sources` & `/reviews`.
    pub fn refresh_memory_sources_and_reviews(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let client = self.active_memory_client()?;
        let (sources_resp, reviews_resp) = self.runtime_handle().block_on(async {
            let s = client.list_sources(None, None, None).await?;
            let r = client.list_reviews(None, None, Some(10)).await?;
            Ok::<_, platinum_theorem::memory::MemoryClientError>((s, r))
        })?;
        for wire in sources_resp.sources {
            self.sources.upsert_source(source_summary_from_wire(wire));
        }
        self.memory_reviews = reviews_resp.items;
        cx.notify();
        Ok(())
    }

    /// Send a lifecycle control command (`Pause`, `Resume`, `Disconnect`, `StopUsing`, `RemoveImportedData`).
    pub fn control_memory_source(
        &mut self,
        source_id: &str,
        command: SourceControlCommand,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let client = self.active_memory_client()?;
        let req = build_control_request(&command);
        let resp = self
            .runtime_handle()
            .block_on(client.control_source(source_id, &req))?;
        let mut summary = source_summary_from_wire(resp.connection);
        if let Some(surviving) = resp.surviving_independent_records {
            summary.surviving_independent_records = surviving;
        }
        self.sources.upsert_source(summary);
        cx.notify();
        Ok(())
    }

    /// Export a portable one-file memory archive via `/api/memory/v1/archive/export`.
    pub fn export_memory_archive(
        &mut self,
        include_raw_payloads: bool,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let client = self.active_memory_client()?;
        let req = ArchiveExportRequest {
            operation_id: fresh_op_id("export"),
            include_raw_payloads,
            passphrase: None,
        };
        let resp = self.runtime_handle().block_on(client.export_archive(&req))?;
        self.last_archive_base64 = Some(resp.archive_base64);
        self.last_archive_summary = Some(format!(
            "Exported {} ({} belief(s), sha256 {}…)",
            resp.manifest.format_version,
            resp.manifest.counts.get("beliefs").copied().unwrap_or(0),
            resp.manifest.sha256.chars().take(12).collect::<String>()
        ));
        cx.notify();
        Ok(())
    }

    /// Preview and restore a staged memory archive without restoring grants (`M13`).
    pub fn restore_memory_archive(
        &mut self,
        archive_base64: &str,
        target_owner_id: &str,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let client = self.active_memory_client()?;
        let restored = self.runtime_handle().block_on(async {
            let preview = client
                .preview_archive(&ArchivePreviewRequest {
                    archive_base64: archive_base64.to_string(),
                    target_owner_id: target_owner_id.to_string(),
                    passphrase: None,
                })
                .await?;
            client
                .restore_archive(&ArchiveRestoreRequest {
                    operation_id: fresh_op_id("restore"),
                    staging_id: preview.staging_id,
                    confirm_principal_remap: true,
                })
                .await
        })?;
        self.last_archive_summary = Some(format!(
            "Restored {} revision(s), preserved {} deletion(s), grants restored: {}",
            restored.restored_revisions, restored.preserved_deletions, restored.grants_restored
        ));
        cx.notify();
        Ok(())
    }

    /// Fetch a Belief explanation via `GET /api/memory/v1/explain/:target_id`.
    pub fn inspect_belief(&mut self, issue_key: &str, cx: &mut Context<Self>) -> Result<()> {
        let client = self.active_memory_client()?;
        let view = self.runtime_handle().block_on(client.explain(issue_key))?;
        self.active_belief_explanation = Some(view);
        cx.notify();
        Ok(())
    }

    /// Create and compare a `Try without` memory fork via `/api/memory/v1/forks`.
    pub fn try_without_fork(
        &mut self,
        label: impl Into<String>,
        exclude_issue_keys: Vec<String>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let label = label.into();
        let client = self.active_memory_client()?;
        let (fork, cmp) = self.runtime_handle().block_on(async {
            let fork = client
                .create_fork(&CreateForkRequest {
                    operation_id: fresh_op_id("fork"),
                    label: Some(label.clone()),
                    exclude_person_ids: None,
                    exclude_source_ids: None,
                    exclude_era: None,
                    exclude_issue_keys: Some(exclude_issue_keys),
                    mode: "exclude_connected_evidence".into(),
                    strict: true,
                })
                .await?;
            let cmp = client.compare_fork(&fork.fork_id).await?;
            Ok::<_, platinum_theorem::memory::MemoryClientError>((fork, cmp))
        })?;
        self.active_memory_fork_id = Some(fork.fork_id);
        self.active_memory_fork_label = Some(label);
        self.active_fork_comparison = Some(cmp);
        cx.notify();
        Ok(())
    }

    /// Discard and clear the active Memory Fork indicator and comparison summary.
    pub fn clear_active_memory_fork(&mut self, cx: &mut Context<Self>) {
        if let Some(fork_id) = self.active_memory_fork_id.take()
            && let Ok(client) = self.active_memory_client()
        {
            let _ = self.runtime_handle().block_on(client.delete_fork(&fork_id));
        }
        self.active_memory_fork_label = None;
        self.active_fork_comparison = None;
        cx.notify();
    }

    /// Close the inline belief inspector drawer.
    pub fn close_belief_inspector(&mut self, cx: &mut Context<Self>) {
        self.active_belief_explanation = None;
        cx.notify();
    }

    // ---- Incognito mode (`§9.2`, `M09`) ----

    /// Enter Incognito mode, enforcing zero disk persistence across drafts, connections, and reviews.
    pub fn enter_incognito(&mut self, cx: &mut Context<Self>) {
        if !self.incognito.is_active() {
            self.incognito = IncognitoSessionState::enter(fresh_op_id("incog"));
        }
        self.drafts.set_ephemeral_mode(true);
        self.connections.set_ephemeral_mode(true);
        self.scm.set_ephemeral_mode(true);
        if let Some(key) = self.active_thread.clone() {
            self.incognito.register_ephemeral_thread(key.clone());
            self.drafts.mark_ephemeral_thread(key.clone());
            self.connections.mark_ephemeral_thread(key);
        }
        cx.notify();
    }

    /// Exit Incognito mode, destroying all transient session drafts/connections/reviews
    /// and queueing zero post-close catch-up (`M09`).
    pub fn exit_incognito(&mut self, cx: &mut Context<Self>) -> IncognitoTeardownReceipt {
        let destroyed_drafts = self.drafts.purge_ephemeral_threads();
        let destroyed_connections = self.connections.purge_ephemeral_threads();
        let _ = self.scm.purge_ephemeral_review_drafts();
        let receipt = self.incognito.close(destroyed_drafts, destroyed_connections);
        cx.notify();
        receipt
    }

    /// Toggle Incognito mode from the composer control.
    pub fn toggle_incognito(&mut self, cx: &mut Context<Self>) {
        if self.incognito.is_active() {
            let _ = self.exit_incognito(cx);
        } else {
            self.enter_incognito(cx);
        }
    }

    /// Acknowledge an external-action boundary warning for this ephemeral Incognito session.
    pub fn acknowledge_incognito_warning(&mut self, kind: ExternalActionKind, cx: &mut Context<Self>) {
        self.incognito.acknowledge_external_warning(kind);
        cx.notify();
    }

    // ---- Paired local processor devices (`M14`) ----

    pub fn register_paired_device(&mut self, device: PairedDeviceState, cx: &mut Context<Self>) {
        self.sources.upsert_paired_device(device);
        cx.notify();
    }

    pub fn disconnect_paired_device(
        &mut self,
        device_id: &str,
        last_seen_at: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.sources
            .mark_paired_device_disconnected(device_id, last_seen_at);
        cx.notify();
    }

    pub fn reconnect_paired_device(&mut self, device_id: &str, cx: &mut Context<Self>) {
        if let Some(mut dev) = self.sources.paired_device(device_id).cloned() {
            dev.status = PairedProcessorStatus::Connected;
            dev.background_sync_enabled = true;
            self.sources.upsert_paired_device(dev);
            cx.notify();
        }
    }
}

fn build_control_request(command: &SourceControlCommand) -> SourceControlRequest {
    let op_id = fresh_op_id("ctrl");
    let (cmd, retain, partitions) = match command {
        SourceControlCommand::Pause => ("pause", None, None),
        SourceControlCommand::Resume => ("resume", None, None),
        SourceControlCommand::Retry => ("retry", None, None),
        SourceControlCommand::NarrowScope { narrowed_partitions } => {
            ("narrow_scope", None, Some(narrowed_partitions.clone()))
        }
        SourceControlCommand::Disconnect {
            retain_allowed_history,
        } => ("disconnect", Some(*retain_allowed_history), None),
        SourceControlCommand::StopUsing => ("stop_using", None, None),
        SourceControlCommand::RemoveImportedData => ("remove_imported_data", None, None),
    };
    SourceControlRequest {
        operation_id: op_id,
        command: cmd.to_string(),
        retain_allowed_history: retain,
        narrowed_partitions: partitions,
        basis_revision: None,
    }
}

fn parse_source_status(raw: &str) -> SourceStatus {
    match raw {
        "paused" => SourceStatus::Paused,
        "disconnected" => SourceStatus::Disconnected,
        "stopped" => SourceStatus::Stopped,
        "erasing" => SourceStatus::Erasing,
        "error" => SourceStatus::Error,
        _ => SourceStatus::Active,
    }
}

fn source_summary_from_wire(w: SourceConnectionView) -> SourceConnectionSummary {
    SourceConnectionSummary {
        id: w.id,
        adapter: w.adapter,
        preset: w.preset,
        account_ref: w.account_ref,
        device_ref: w.device_ref,
        status: parse_source_status(&w.status),
        keep_up_to_date: w.keep_up_to_date,
        grant_revision: w.grant_revision,
        policy_epoch: w.policy_epoch,
        last_success_at: w.last_success_at,
        covered_intervals: w
            .covered_intervals
            .into_iter()
            .map(|c| CoverageInterval {
                start: c.start,
                end: c.end,
            })
            .collect(),
        gaps: w
            .gaps
            .into_iter()
            .map(|g| CoverageGap {
                start: g.start,
                end: g.end,
                reason: g.reason,
            })
            .collect(),
        next_check_at: w.next_check_at,
        processing_location: w.processing_location,
        counts: StageCounts {
            read: w.counts.read,
            filed: w.counts.filed,
            searchable: w.counts.searchable,
            hypotheses_pending: w.counts.hypotheses_pending,
            applied: w.counts.applied,
            duplicate: w.counts.duplicate,
            excluded: w.counts.excluded,
            quarantined: w.counts.quarantined,
            failed: w.counts.failed,
        },
        actionable_errors: w
            .actionable_errors
            .into_iter()
            .map(|e| ActionableSourceError {
                code: e.code,
                message: e.message,
                retry_ref: e.retry_ref,
            })
            .collect(),
        permissions: Default::default(),
        offline_cached: false,
        surviving_independent_records: Vec::new(),
    }
}

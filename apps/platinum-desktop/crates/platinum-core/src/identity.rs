//! Six-way canonical identity separation (`DOD-005`, `TR-PTL-03`, `TR-PTL-04`).
//!
//! Keeps orthogonal lifetimes separate so opening a second presentation never
//! spawns a duplicate agent or run, switching models never resets canonical
//! agent identity or accepted expression, and exclusive input leases belong to
//! a specific page/PTY rather than locking shared conversations.

use crate::ids::{
    EnvironmentId, Epoch, ModelId, PlacementId, ResourceRef, RunId, TenantId, string_id,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

macro_rules! generation_counter {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(
            Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
        )]
        #[serde(transparent)]
        pub struct $name(pub u64);

        impl $name {
            /// Advance monotonically to the next generation.
            #[must_use]
            pub const fn next(self) -> Self {
                Self(self.0.saturating_add(1))
            }

            /// Return the raw monotonic counter value.
            #[must_use]
            pub const fn value(self) -> u64 {
                self.0
            }
        }
    };
}

string_id!(
    /// Canonical agent identity, stable across model, run, and renderer bindings.
    AgentId
);
string_id!(
    /// Authored programmable form/behavior definition identifier.
    ProgramId
);
string_id!(
    /// Runtime instance identifier for a single live execution of an authored program.
    ProgramRuntimeId
);
string_id!(
    /// Local presentation or native window identifier (distinct from AgentId/RunId).
    PresentationId
);
string_id!(
    /// Isolated browser session identifier owning one profile/process lifecycle.
    BrowserSessionId
);
string_id!(
    /// Live browser page identity preserved across pane-to-detached moves.
    BrowserPageId
);
string_id!(
    /// Storage/cookie/origin partition identifier for browser isolation.
    BrowserPartitionId
);
string_id!(
    /// Canonical durable responsibility identifier owned by Theorem.
    ResponsibilityId
);

generation_counter!(
    /// Monotonic authored program revision counter (exact source version).
    ProgramRevision
);
generation_counter!(
    /// Monotonic durable object state revision counter.
    ObjectRevision
);
generation_counter!(
    /// Monotonic navigation generation for a live browser page.
    NavigationGeneration
);
generation_counter!(
    /// Monotonic viewport resize generation for a live browser page.
    ResizeGeneration
);
generation_counter!(
    /// Monotonic browser child-process incarnation generation (advances on crash/relaunch).
    ProcessGeneration
);
generation_counter!(
    /// Monotonic input-control generation (advances on human takeover or lease transfer).
    ControlGeneration
);
generation_counter!(
    /// Monotonic local view/presentation incarnation generation.
    ViewGeneration
);

/// Addressable content selector inside an object, document, or web page.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ContentSelector {
    /// Text quote with optional surrounding context (W3C Web Annotation compatible).
    TextQuote {
        exact: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prefix: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        suffix: Option<String>,
    },
    /// Stable DOM CSS selector plus optional character offset inside the element.
    DomSelector {
        css: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text_offset: Option<usize>,
    },
    /// Addressable block/contribution identifier inside a Theorem document or thread.
    BlockAnchor {
        block_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        char_start: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        char_end: Option<usize>,
    },
}

/// Who currently holds exclusive input on a specific page or interactive surface.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "owner", rename_all = "snake_case")]
pub enum InputOwner {
    Human {
        presentation_id: PresentationId,
    },
    Agent {
        agent_id: AgentId,
        run_id: Option<RunId>,
    },
    Detached,
}

/// Exclusive input lease scoped to one interactive target (page or PTY),
/// never globally locking shared conversations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputLease {
    pub owner: InputOwner,
    pub control_generation: ControlGeneration,
    pub epoch: Epoch,
    pub granted_at_ms: u64,
}

impl InputLease {
    /// Create an initial human-owned input lease for a presentation.
    pub fn human(presentation_id: PresentationId, now_ms: u64) -> Self {
        Self {
            owner: InputOwner::Human { presentation_id },
            control_generation: ControlGeneration(1),
            epoch: Epoch(1),
            granted_at_ms: now_ms,
        }
    }

    /// Transfer input to the human immediately, advancing `control_generation`.
    pub fn takeover_by_human(&mut self, presentation_id: PresentationId, now_ms: u64) {
        self.owner = InputOwner::Human { presentation_id };
        self.control_generation = self.control_generation.next();
        self.epoch = self.epoch.next();
        self.granted_at_ms = now_ms;
    }

    /// Grant input to a canonical agent under a fresh `control_generation`.
    pub fn grant_to_agent(&mut self, agent_id: AgentId, run_id: Option<RunId>, now_ms: u64) {
        self.owner = InputOwner::Agent { agent_id, run_id };
        self.control_generation = self.control_generation.next();
        self.epoch = self.epoch.next();
        self.granted_at_ms = now_ms;
    }

    /// Check whether a candidate dispatch matches this lease's current control generation.
    #[must_use]
    pub fn matches_generation(&self, expected: ControlGeneration) -> bool {
        self.control_generation == expected
    }
}

/// Accepted expression persisted beside `(tenant_id, agent_id)`—matching Theorem's
/// `rustyredcore_THG/crates/theorem-harness-runtime/src/figure_identity.rs`.
///
/// Stored independently of `ModelId` so switching model bindings never resets
/// how an agent carries itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FigureExpressionRecord {
    pub tenant_id: TenantId,
    pub agent_id: AgentId,
    pub pose: Option<String>,
    pub energy: Option<f64>,
    pub breath: Option<f64>,
    pub tilt: Option<f64>,
    pub hue: Option<f64>,
    pub updated_at_ms: u64,
}

impl FigureExpressionRecord {
    /// Construct a neutral expression bound to `(tenant_id, agent_id)`.
    pub fn neutral(tenant_id: TenantId, agent_id: AgentId, now_ms: u64) -> Self {
        Self {
            tenant_id,
            agent_id,
            pose: None,
            energy: None,
            breath: None,
            tilt: None,
            hue: None,
            updated_at_ms: now_ms,
        }
    }
}

/// Canonical projection of a single continuing agent bound across views and models.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanonicalAgentRecord {
    pub tenant_id: TenantId,
    pub agent_id: AgentId,
    pub display_name: String,
    pub active_model: Option<ModelId>,
    pub active_run_id: Option<RunId>,
    pub bound_environment: EnvironmentId,
    pub expression: FigureExpressionRecord,
    pub attached_presentations: Vec<PresentationId>,
    pub bound_resources: Vec<ResourceRef>,
}

/// Bounded projection keeping canonical agent identity distinct from local views,
/// model switches, and explicit agent spawns (`TR-PTL-04`).
#[derive(Debug, Clone, Default)]
pub struct AgentIdentityProjection {
    agents: BTreeMap<AgentId, CanonicalAgentRecord>,
    presentation_to_agent: BTreeMap<PresentationId, AgentId>,
    next_spawn_seq: u64,
}

/// Maximum tracked canonical agents in a local desktop projection (`DOD-007`).
pub const MAX_TRACKED_AGENTS: usize = 64;
/// Maximum bound resource references retained per canonical agent (`DOD-007`).
pub const MAX_BOUND_RESOURCES_PER_AGENT: usize = 128;

/// Errors returned by [`AgentIdentityProjection`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IdentityError {
    #[error("agent projection capacity reached ({MAX_TRACKED_AGENTS})")]
    CapacityExceeded,
    #[error("agent `{0}` not found")]
    AgentNotFound(AgentId),
    #[error("tenant mismatch for agent: expected `{expected}`, got `{actual}`")]
    TenantMismatch {
        expected: TenantId,
        actual: TenantId,
    },
    #[error("agent bound resources capacity reached ({MAX_BOUND_RESOURCES_PER_AGENT})")]
    ResourceBindingsExceeded,
}

impl AgentIdentityProjection {
    /// Register or recover an existing canonical agent identity.
    pub fn register_agent(
        &mut self,
        tenant_id: TenantId,
        agent_id: AgentId,
        display_name: impl Into<String>,
        environment_id: EnvironmentId,
        model_id: Option<ModelId>,
        now_ms: u64,
    ) -> Result<&CanonicalAgentRecord, IdentityError> {
        if let Some(existing) = self.agents.get(&agent_id)
            && existing.tenant_id != tenant_id
        {
            return Err(IdentityError::TenantMismatch {
                expected: existing.tenant_id.clone(),
                actual: tenant_id,
            });
        }
        if !self.agents.contains_key(&agent_id) && self.agents.len() >= MAX_TRACKED_AGENTS {
            return Err(IdentityError::CapacityExceeded);
        }
        let entry = self
            .agents
            .entry(agent_id.clone())
            .or_insert_with(|| CanonicalAgentRecord {
                tenant_id: tenant_id.clone(),
                agent_id: agent_id.clone(),
                display_name: display_name.into(),
                active_model: model_id.clone(),
                active_run_id: None,
                bound_environment: environment_id,
                expression: FigureExpressionRecord::neutral(tenant_id, agent_id.clone(), now_ms),
                attached_presentations: Vec::new(),
                bound_resources: Vec::new(),
            });
        Ok(entry)
    }

    /// Attach an additional presentation/window to an EXISTING canonical agent.
    ///
    /// Never creates a second agent or run (`TR-PTL-04`). If `presentation_id`
    /// was previously attached to another agent, detaches it cleanly first.
    pub fn attach_presentation(
        &mut self,
        agent_id: &AgentId,
        presentation_id: PresentationId,
    ) -> Result<usize, IdentityError> {
        if !self.agents.contains_key(agent_id) {
            return Err(IdentityError::AgentNotFound(agent_id.clone()));
        }
        if let Some(prior_agent) = self.presentation_to_agent.get(&presentation_id).cloned()
            && &prior_agent != agent_id
            && let Some(prior_record) = self.agents.get_mut(&prior_agent)
        {
            prior_record
                .attached_presentations
                .retain(|id| id != &presentation_id);
        }
        let record = self
            .agents
            .get_mut(agent_id)
            .ok_or_else(|| IdentityError::AgentNotFound(agent_id.clone()))?;
        if !record.attached_presentations.contains(&presentation_id) {
            record.attached_presentations.push(presentation_id.clone());
        }
        self.presentation_to_agent
            .insert(presentation_id, agent_id.clone());
        Ok(record.attached_presentations.len())
    }

    /// Detach or collapse a presentation without deleting the canonical agent or run.
    pub fn detach_presentation(&mut self, presentation_id: &PresentationId) -> Option<AgentId> {
        let agent_id = self.presentation_to_agent.remove(presentation_id)?;
        if let Some(record) = self.agents.get_mut(&agent_id) {
            record
                .attached_presentations
                .retain(|id| id != presentation_id);
        }
        Some(agent_id)
    }

    /// Explicitly spawn a NEW independent canonical agent identity (`TR-PTL-04`).
    pub fn spawn_agent(
        &mut self,
        tenant_id: TenantId,
        display_name: impl Into<String>,
        environment_id: EnvironmentId,
        model_id: Option<ModelId>,
        now_ms: u64,
    ) -> Result<AgentId, IdentityError> {
        if self.agents.len() >= MAX_TRACKED_AGENTS {
            return Err(IdentityError::CapacityExceeded);
        }
        self.next_spawn_seq = self.next_spawn_seq.saturating_add(1);
        let agent_id = AgentId::new(format!("agent-spawn-{}", self.next_spawn_seq));
        self.register_agent(
            tenant_id,
            agent_id.clone(),
            display_name,
            environment_id,
            model_id,
            now_ms,
        )?;
        Ok(agent_id)
    }

    /// Rebind an agent's model without resetting `AgentId`, `active_run_id`,
    /// or its persisted [`FigureExpressionRecord`].
    pub fn rebind_model(
        &mut self,
        agent_id: &AgentId,
        new_model: ModelId,
    ) -> Result<&CanonicalAgentRecord, IdentityError> {
        let record = self
            .agents
            .get_mut(agent_id)
            .ok_or_else(|| IdentityError::AgentNotFound(agent_id.clone()))?;
        record.active_model = Some(new_model);
        Ok(record)
    }

    /// Update an agent's accepted expression from the canonical owner.
    pub fn apply_accepted_expression(
        &mut self,
        expression: FigureExpressionRecord,
    ) -> Result<(), IdentityError> {
        let record = self
            .agents
            .get_mut(&expression.agent_id)
            .ok_or_else(|| IdentityError::AgentNotFound(expression.agent_id.clone()))?;
        if record.tenant_id != expression.tenant_id {
            return Err(IdentityError::TenantMismatch {
                expected: record.tenant_id.clone(),
                actual: expression.tenant_id,
            });
        }
        record.expression = expression;
        Ok(())
    }

    /// Bind an active run ID to a canonical agent.
    pub fn set_active_run(
        &mut self,
        agent_id: &AgentId,
        run_id: Option<RunId>,
    ) -> Result<(), IdentityError> {
        let record = self
            .agents
            .get_mut(agent_id)
            .ok_or_else(|| IdentityError::AgentNotFound(agent_id.clone()))?;
        record.active_run_id = run_id;
        Ok(())
    }

    /// Inspect an agent record by canonical identity.
    #[must_use]
    pub fn get(&self, agent_id: &AgentId) -> Option<&CanonicalAgentRecord> {
        self.agents.get(agent_id)
    }

    /// Resolve which canonical agent a local presentation currently shows.
    #[must_use]
    pub fn agent_for_presentation(&self, presentation_id: &PresentationId) -> Option<&AgentId> {
        self.presentation_to_agent.get(presentation_id)
    }

    /// Count distinct canonical agents.
    #[must_use]
    pub fn agent_count(&self) -> usize {
        self.agents.len()
    }

    /// Attach a placement reference without duplicating agent state.
    pub fn record_resource_binding(
        &mut self,
        agent_id: &AgentId,
        resource: ResourceRef,
        _placement_id: Option<PlacementId>,
    ) -> Result<(), IdentityError> {
        let record = self
            .agents
            .get_mut(agent_id)
            .ok_or_else(|| IdentityError::AgentNotFound(agent_id.clone()))?;
        if !record.bound_resources.contains(&resource) {
            if record.bound_resources.len() >= MAX_BOUND_RESOURCES_PER_AGENT {
                return Err(IdentityError::ResourceBindingsExceeded);
            }
            record.bound_resources.push(resource);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_presentation_reuses_agent_while_spawn_creates_distinct_identity() {
        let mut reg = AgentIdentityProjection::default();
        let theo = AgentId::new("theo-primary");
        reg.register_agent(
            TenantId::new("tenant-1"),
            theo.clone(),
            "Theo",
            EnvironmentId::new("local"),
            Some(ModelId::new("claude-sonnet")),
            1_000,
        )
        .expect("register");
        reg.set_active_run(&theo, Some(RunId::new("run-42")))
            .expect("run");

        let count1 = reg
            .attach_presentation(&theo, PresentationId::new("gpui-pane"))
            .expect("attach 1");
        let count2 = reg
            .attach_presentation(&theo, PresentationId::new("rune-window"))
            .expect("attach 2");
        assert_eq!(count1, 1);
        assert_eq!(count2, 2);
        assert_eq!(reg.agent_count(), 1);
        assert_eq!(
            reg.agent_for_presentation(&PresentationId::new("rune-window")),
            Some(&theo)
        );

        let spawned = reg
            .spawn_agent(
                TenantId::new("tenant-1"),
                "Research Worker",
                EnvironmentId::new("local"),
                Some(ModelId::new("gpt-5")),
                2_000,
            )
            .expect("spawn");
        assert_ne!(spawned, theo);
        assert_eq!(reg.agent_count(), 2);

        // Collapsing a presentation keeps the canonical agent & run intact.
        reg.detach_presentation(&PresentationId::new("rune-window"));
        let persisted = reg.get(&theo).expect("still exists");
        assert_eq!(persisted.active_run_id, Some(RunId::new("run-42")));
        assert_eq!(persisted.attached_presentations.len(), 1);
    }

    #[test]
    fn model_rebind_preserves_agent_identity_and_accepted_expression() {
        let mut reg = AgentIdentityProjection::default();
        let theo = AgentId::new("theo-primary");
        reg.register_agent(
            TenantId::new("tenant-1"),
            theo.clone(),
            "Theo",
            EnvironmentId::new("local"),
            Some(ModelId::new("model-a")),
            1_000,
        )
        .expect("register");

        let expr = FigureExpressionRecord {
            tenant_id: TenantId::new("tenant-1"),
            agent_id: theo.clone(),
            pose: Some("attentive".into()),
            energy: Some(0.65),
            breath: Some(1.1),
            tilt: Some(0.15),
            hue: Some(210.0),
            updated_at_ms: 1_500,
        };
        reg.apply_accepted_expression(expr.clone())
            .expect("apply expression");

        let updated = reg
            .rebind_model(&theo, ModelId::new("model-b"))
            .expect("rebind");
        assert_eq!(updated.agent_id, theo);
        assert_eq!(updated.active_model, Some(ModelId::new("model-b")));
        assert_eq!(updated.expression, expr);
    }

    #[test]
    fn reattaching_presentation_cleans_prior_agent_and_enforces_tenant_isolation() {
        let mut reg = AgentIdentityProjection::default();
        let agent_a = AgentId::new("agent-a");
        let agent_b = AgentId::new("agent-b");
        reg.register_agent(
            TenantId::new("tenant-1"),
            agent_a.clone(),
            "Agent A",
            EnvironmentId::new("local"),
            None,
            100,
        )
        .expect("reg a");
        reg.register_agent(
            TenantId::new("tenant-1"),
            agent_b.clone(),
            "Agent B",
            EnvironmentId::new("local"),
            None,
            100,
        )
        .expect("reg b");

        let pres = PresentationId::new("shared-pane");
        reg.attach_presentation(&agent_a, pres.clone())
            .expect("attach a");
        reg.attach_presentation(&agent_b, pres.clone())
            .expect("reattach b");
        assert!(
            reg.get(&agent_a)
                .expect("a")
                .attached_presentations
                .is_empty(),
            "reattaching presentation to agent B must remove it from agent A"
        );
        assert_eq!(
            reg.get(&agent_b).expect("b").attached_presentations,
            vec![pres]
        );

        let cross_tenant_expr =
            FigureExpressionRecord::neutral(TenantId::new("tenant-other"), agent_a.clone(), 200);
        assert!(
            reg.apply_accepted_expression(cross_tenant_expr).is_err(),
            "cross-tenant expression update must be rejected"
        );
        assert!(
            reg.register_agent(
                TenantId::new("tenant-other"),
                agent_a,
                "Spoof",
                EnvironmentId::new("local"),
                None,
                250,
            )
            .is_err(),
            "cross-tenant re-registration must be rejected"
        );
    }
}

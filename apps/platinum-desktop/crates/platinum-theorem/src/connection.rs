//! Per-environment connection supervisor and provider account registry
//! (`PTD-014`, `PTD-015`, `PTD-AT-09`, `PTD-P06`).
//!
//! Separates transport health, authentication state, subscription freshness,
//! and cached data. Revoking an environment transitions it to `Unauthorized`
//! and refuses subsequent mutations without silently falling back to another
//! environment or ambient key.

use platinum_core::ids::{AccountId, EnvironmentId, PrincipalId, ProviderDriverId, TenantId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::Duration;

/// Transport link health independent of authentication or projection freshness.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportHealth {
    #[default]
    Disconnected,
    Connecting,
    Connected,
    Reconnecting,
}

/// Authentication state for one environment.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum AuthState {
    #[default]
    Unauthenticated,
    Authenticated {
        tenant_id: TenantId,
        principal_id: PrincipalId,
    },
    Unauthorized {
        reason: String,
    },
}

/// Projection freshness state independent of socket health.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubscriptionFreshness {
    #[default]
    Stale,
    Syncing,
    Live,
}

/// Registered provider account instance (distinct from driver name or email, `PTD-014`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ProviderAccount {
    pub account_id: AccountId,
    pub driver: ProviderDriverId,
    pub display_label: String,
    pub available_models: Vec<String>,
    pub active: bool,
}

/// Supervised state of one Theorem execution environment/machine (`PTD-015`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct EnvironmentConnection {
    pub environment_id: EnvironmentId,
    pub display_name: String,
    pub base_url: String,
    pub transport: TransportHealth,
    pub auth: AuthState,
    pub freshness: SubscriptionFreshness,
    pub retry_attempt: u32,
    pub max_retries: u32,
    pub accounts: Vec<ProviderAccount>,
}

impl EnvironmentConnection {
    /// Create a newly registered disconnected environment entry.
    pub fn new(
        environment_id: EnvironmentId,
        display_name: impl Into<String>,
        base_url: impl Into<String>,
    ) -> Self {
        Self {
            environment_id,
            display_name: display_name.into(),
            base_url: base_url.into(),
            transport: TransportHealth::Disconnected,
            auth: AuthState::Unauthenticated,
            freshness: SubscriptionFreshness::Stale,
            retry_attempt: 0,
            max_retries: 8,
            accounts: Vec::new(),
        }
    }

    /// Return the wire UI connection status string (`connected`, `unauthorized`, etc.).
    pub fn ui_state_label(&self) -> &'static str {
        match &self.auth {
            AuthState::Unauthorized { .. } => "unauthorized",
            AuthState::Unauthenticated => "unauthenticated",
            AuthState::Authenticated { .. } => match self.transport {
                TransportHealth::Connected => "connected",
                TransportHealth::Connecting => "connecting",
                TransportHealth::Reconnecting => "reconnecting",
                TransportHealth::Disconnected => "disconnected",
            },
        }
    }

    /// Whether scoped requests to this environment may currently be admitted.
    #[must_use]
    pub fn permits_requests(&self) -> bool {
        matches!(self.auth, AuthState::Authenticated { .. })
            && self.transport == TransportHealth::Connected
    }

    /// Compute capped exponential retry delay; never retries unauthorized sessions.
    pub fn next_retry_delay(&self) -> Option<Duration> {
        if matches!(self.auth, AuthState::Unauthorized { .. }) {
            return None;
        }
        if self.retry_attempt >= self.max_retries {
            return None;
        }
        let secs = 1_u64
            .checked_shl(self.retry_attempt.min(5))
            .unwrap_or(30)
            .min(30);
        Some(Duration::from_secs(secs))
    }
}

/// Single supervisor owning all environment registrations and connection transitions (`PTD-015`).
#[derive(Debug, Clone, Default)]
pub struct ConnectionSupervisor {
    environments: BTreeMap<EnvironmentId, EnvironmentConnection>,
    selected_environment: Option<EnvironmentId>,
}

impl ConnectionSupervisor {
    /// Create an empty supervisor.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register or update a machine by stable `EnvironmentId` (independent of name or URL).
    pub fn register(&mut self, conn: EnvironmentConnection) {
        let id = conn.environment_id.clone();
        self.environments.insert(id.clone(), conn);
        if self.selected_environment.is_none() {
            self.selected_environment = Some(id);
        }
    }

    /// Select the active UI environment without retargeting accepted operations.
    pub fn select(&mut self, environment_id: &EnvironmentId) -> bool {
        if self.environments.contains_key(environment_id) {
            self.selected_environment = Some(environment_id.clone());
            true
        } else {
            false
        }
    }

    /// Read the currently selected environment ID.
    pub fn selected_id(&self) -> Option<&EnvironmentId> {
        self.selected_environment.as_ref()
    }

    /// Read one environment's connection state.
    pub fn get(&self, environment_id: &EnvironmentId) -> Option<&EnvironmentConnection> {
        self.environments.get(environment_id)
    }

    /// Mutate one environment's connection state.
    pub fn get_mut(
        &mut self,
        environment_id: &EnvironmentId,
    ) -> Option<&mut EnvironmentConnection> {
        self.environments.get_mut(environment_id)
    }

    /// List all registered environments.
    pub fn all(&self) -> impl Iterator<Item = &EnvironmentConnection> {
        self.environments.values()
    }

    /// Mark an environment connected and authenticated after bootstrap verification.
    pub fn mark_authenticated(
        &mut self,
        environment_id: &EnvironmentId,
        tenant_id: TenantId,
        principal_id: PrincipalId,
    ) {
        if let Some(env) = self.environments.get_mut(environment_id) {
            env.transport = TransportHealth::Connected;
            env.auth = AuthState::Authenticated {
                tenant_id,
                principal_id,
            };
            env.freshness = SubscriptionFreshness::Live;
            env.retry_attempt = 0;
        }
    }

    /// Mark an environment revoked/unauthorized; stops retries and rejects future sends (`PTD-AT-09`).
    pub fn mark_unauthorized(&mut self, environment_id: &EnvironmentId, reason: impl Into<String>) {
        if let Some(env) = self.environments.get_mut(environment_id) {
            env.auth = AuthState::Unauthorized {
                reason: reason.into(),
            };
            env.freshness = SubscriptionFreshness::Stale;
            env.retry_attempt = env.max_retries;
        }
    }

    /// Check authorization before admitting an operation targeting `environment_id`.
    pub fn verify_authorized(&self, environment_id: &EnvironmentId) -> Result<(), String> {
        let env = self
            .environments
            .get(environment_id)
            .ok_or_else(|| format!("unknown environment `{environment_id}`"))?;
        match &env.auth {
            AuthState::Unauthorized { reason } => Err(format!("unauthorized: {reason}")),
            AuthState::Unauthenticated => Err("environment is not authenticated".into()),
            AuthState::Authenticated { .. } => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revoked_environment_stops_retries_and_reports_unauthorized_without_fallback() {
        let mut sup = ConnectionSupervisor::new();
        let env_a = EnvironmentId::new("A");
        let env_b = EnvironmentId::new("B");
        sup.register(EnvironmentConnection::new(
            env_a.clone(),
            "Machine",
            "http://127.0.0.1:4101",
        ));
        sup.register(EnvironmentConnection::new(
            env_b.clone(),
            "Machine",
            "http://127.0.0.1:4102",
        ));
        sup.mark_authenticated(&env_a, TenantId::new("t-a"), PrincipalId::new("p-a"));
        sup.mark_authenticated(&env_b, TenantId::new("t-b"), PrincipalId::new("p-b"));

        sup.mark_unauthorized(&env_a, "session revoked");
        assert_eq!(sup.get(&env_a).expect("A").ui_state_label(), "unauthorized");
        assert_eq!(sup.get(&env_a).expect("A").next_retry_delay(), None);
        assert!(sup.verify_authorized(&env_a).is_err());
        assert!(sup.verify_authorized(&env_b).is_ok());
    }
}

//! Work-centric Devices & Runtimes topology model aligning T3's environment
//! route/link separation with Theorem's `theorem-apps` resource and graph model.
//!
//! Core invariants:
//! - Every host, runtime, VM, Durable Object, and sandbox keeps a stable
//!   [`ResourceNodeId`]; switching transport routes never mutates node identity.
//! - Desired/configured resources, last recorded observations, and live active
//!   connections stay distinct (`ObservationState`) so hibernating Cloudflare
//!   Durable Objects are never misrepresented as red "offline" errors and are
//!   never polled awake solely to color a map green.
//! - Fly Machine VM lifecycle (`FlyVmState`) stays separate from inner service
//!   availability (`ServiceHealth`).
//! - Application graph edges (`RunsOn`, `UsesState`, `Requires`) stay distinct
//!   from client transport routes (`ClientRoute`) and peer delegation (`PeerLink`).

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::ids::EnvironmentId;

/// Stable identity for any device, runtime, VM, Durable Object, or sandbox.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ResourceNodeId(pub String);

impl ResourceNodeId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// How the client reaches a host or runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteKind {
    Loopback,
    Lan,
    Tailscale,
    Https,
    SshTunnel,
}

impl RouteKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Loopback => "Local",
            Self::Lan => "LAN",
            Self::Tailscale => "Tailscale",
            Self::Https => "HTTPS",
            Self::SshTunnel => "SSH",
        }
    }
}

/// Distinguishes the active route, recently verified alternatives, and saved
/// routes that have not been probed (`T3 map model` + verification improvement).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum RouteVerification {
    InUse,
    RecentlyVerified { verified_label: String },
    SavedUnverified,
    Refused { reason: String },
}

impl RouteVerification {
    pub fn label(&self) -> String {
        match self {
            Self::InUse => "In use".to_string(),
            Self::RecentlyVerified { verified_label } => format!("Verified {verified_label}"),
            Self::SavedUnverified => "Saved · unverified".to_string(),
            Self::Refused { .. } => "Refused".to_string(),
        }
    }
}

/// A saved transport route between this client and a host/runtime.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransportRoute {
    pub route_id: String,
    pub kind: RouteKind,
    pub label: String,
    pub endpoint: String,
    pub verification: RouteVerification,
}

/// Distinguishes configured resources, recorded observations, and live links.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ObservationState {
    /// Active live connection from this client right now.
    LiveConnected { detail: String },
    /// Recorded observation from the resource catalog (does not poll awake).
    RecordedObservation {
        status_label: String,
        observed_label: String,
    },
    /// Declared in workspace config, not yet observed live.
    ConfiguredOnly,
}

impl ObservationState {
    pub fn short_label(&self) -> String {
        match self {
            Self::LiveConnected { .. } => "Connected".to_string(),
            Self::RecordedObservation { status_label, .. } => status_label.clone(),
            Self::ConfiguredOnly => "Configured".to_string(),
        }
    }

    pub fn freshness_label(&self) -> String {
        match self {
            Self::LiveConnected { detail } => format!("Live · {detail}"),
            Self::RecordedObservation { observed_label, .. } => {
                format!("Last observed {observed_label}")
            }
            Self::ConfiguredOnly => "Configured here · awaiting observation".to_string(),
        }
    }
}

/// Managed Fly Machine VM lifecycle state (distinct from inner service health).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlyVmState {
    Started,
    Starting,
    Stopped,
    Suspended,
}

impl FlyVmState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Started => "VM started",
            Self::Starting => "VM starting",
            Self::Stopped => "VM stopped",
            Self::Suspended => "VM suspended",
        }
    }
}

/// Inner Theorem service health running inside a VM or host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceHealth {
    Healthy,
    Initializing,
    Unavailable,
}

impl ServiceHealth {
    pub fn label(self) -> &'static str {
        match self {
            Self::Healthy => "Service ready",
            Self::Initializing => "Service initializing",
            Self::Unavailable => "Service unavailable",
        }
    }
}

/// Cloudflare Durable Object lifecycle state (`Hibernating` is normal, not an error).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DurableObjectState {
    Awake,
    Hibernating,
}

impl DurableObjectState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Awake => "Awake",
            Self::Hibernating => "Hibernating",
        }
    }
}

/// Provider-authentic resource variants matching Theorem's `theorem-apps` model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "node_kind", rename_all = "snake_case")]
pub enum RuntimeNodeKind {
    /// Physical desktop or laptop hosting local projects and runtimes.
    PersonalComputer {
        os: String,
        is_this_device: bool,
        local_projects: Vec<String>,
        active_sessions: usize,
        capabilities: Vec<String>,
    },
    /// Theorem Agent Edge runtime attached to a device or cloud allocation (`RunsOn`).
    AgentEdge {
        version: String,
        advertised_capabilities: Vec<String>,
        active_threads: Vec<String>,
        continues_when_window_closes: bool,
    },
    /// Managed Fly Machine VM with explicit VM lifecycle vs service health.
    FlyMachine {
        app: String,
        region: String,
        size_label: String,
        vm_state: FlyVmState,
        service_health: ServiceHealth,
        continues_when_window_closes: bool,
    },
    /// Stateful Cloudflare Durable Object under a Worker app and namespace.
    CloudflareDurableObject {
        worker_app: String,
        namespace: String,
        object_name: String,
        activity_state: DurableObjectState,
        app_operations: Vec<String>,
        recorded_activity: String,
    },
    /// Sprite / Unkernel compute sandbox with checkpointable state.
    SpriteEnvironment {
        image: String,
        sessions: usize,
        checkpoint_label: Option<String>,
        continues_when_window_closes: bool,
    },
}

impl RuntimeNodeKind {
    pub fn category_label(&self) -> &'static str {
        match self {
            Self::PersonalComputer {
                is_this_device: true,
                ..
            } => "This device",
            Self::PersonalComputer {
                is_this_device: false,
                ..
            } => "Personal computer",
            Self::AgentEdge { .. } => "Agent Edge",
            Self::FlyMachine { .. } => "Fly Machine",
            Self::CloudflareDurableObject { .. } => "Durable Object",
            Self::SpriteEnvironment { .. } => "Sprite environment",
        }
    }

    /// Durable Objects expose application operations, never a generic SSH/terminal shell.
    pub fn supports_terminal_shell(&self) -> bool {
        !matches!(self, Self::CloudflareDurableObject { .. })
    }

    /// Whether work on this node keeps running if the local desktop window closes.
    pub fn continues_after_window_close(&self) -> bool {
        match self {
            Self::PersonalComputer {
                is_this_device,
                active_sessions,
                ..
            } => !is_this_device || *active_sessions > 0,
            Self::AgentEdge {
                continues_when_window_closes,
                ..
            }
            | Self::FlyMachine {
                continues_when_window_closes,
                ..
            }
            | Self::SpriteEnvironment {
                continues_when_window_closes,
                ..
            } => *continues_when_window_closes,
            Self::CloudflareDurableObject { .. } => true,
        }
    }

    /// Whether this node's current condition is a real failure vs normal calm state.
    /// A hibernating Durable Object is explicitly NOT degraded!
    pub fn is_degraded(&self) -> bool {
        match self {
            Self::FlyMachine {
                vm_state: FlyVmState::Started,
                service_health: ServiceHealth::Unavailable,
                ..
            } => true,
            Self::CloudflareDurableObject { .. } => false,
            _ => false,
        }
    }
}

/// One node in the Devices & Runtimes topology map.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeNode {
    pub id: ResourceNodeId,
    pub label: String,
    pub subtitle: String,
    pub environment_id: Option<EnvironmentId>,
    pub kind: RuntimeNodeKind,
    pub observation: ObservationState,
    pub routes: Vec<TransportRoute>,
    /// Repositories or files attached to this node for current work context.
    pub attached_repos: Vec<String>,
    /// Optional on-demand diagnostic notes (hidden behind Inspector Details).
    pub technical_details: Vec<(String, String)>,
}

/// Directed relationships distinguishing transport, delegation, and app graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "edge_kind", rename_all = "snake_case")]
pub enum TopologyEdgeKind {
    /// Client-to-environment transport route (active / verified / saved).
    ClientRoute {
        route_id: String,
        route_kind: RouteKind,
        verification: RouteVerification,
    },
    /// Environment-to-environment delegated permission link.
    PeerLink { scope_label: String, healthy: bool },
    /// Runtime placement (`AgentEdge` runs on `PersonalComputer` or `FlyMachine`).
    RunsOn,
    /// Stateful storage / coordinator dependency (`AgentEdge` uses `DurableObject`).
    UsesState,
    /// Execution dependency (`Thread`/`AgentEdge` requires `Sprite` or `FlyMachine`).
    Requires,
}

impl TopologyEdgeKind {
    pub fn short_label(&self) -> String {
        match self {
            Self::ClientRoute {
                route_kind,
                verification,
                ..
            } => format!("{} · {}", route_kind.label(), verification.label()),
            Self::PeerLink { scope_label, .. } => format!("Peer link · {scope_label}"),
            Self::RunsOn => "Runs on".to_string(),
            Self::UsesState => "Uses state".to_string(),
            Self::Requires => "Requires".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TopologyEdge {
    pub id: String,
    pub from: ResourceNodeId,
    pub to: ResourceNodeId,
    pub kind: TopologyEdgeKind,
}

/// Filter controlling whether the Devices & Runtimes map focuses on current work
/// or shows the full resource inventory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TopologyScope {
    #[default]
    SupportingCurrentWork,
    AllResources,
}

/// Complete Devices & Runtimes graph with work-focused projection.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TopologyGraph {
    pub nodes: Vec<RuntimeNode>,
    pub edges: Vec<TopologyEdge>,
}

impl TopologyGraph {
    pub fn node(&self, id: &ResourceNodeId) -> Option<&RuntimeNode> {
        self.nodes.iter().find(|n| &n.id == id)
    }

    pub fn node_mut(&mut self, id: &ResourceNodeId) -> Option<&mut RuntimeNode> {
        self.nodes.iter_mut().find(|n| &n.id == id)
    }

    /// Switch the active route for a node without altering its stable [`ResourceNodeId`].
    pub fn switch_active_route(&mut self, node_id: &ResourceNodeId, route_id: &str) -> bool {
        let Some(node) = self.node_mut(node_id) else {
            return false;
        };
        if !node.routes.iter().any(|r| r.route_id == route_id) {
            return false;
        }
        for route in &mut node.routes {
            if route.route_id == route_id {
                route.verification = RouteVerification::InUse;
            } else if matches!(route.verification, RouteVerification::InUse) {
                route.verification = RouteVerification::RecentlyVerified {
                    verified_label: "just now".to_string(),
                };
            }
        }
        for edge in &mut self.edges {
            if &edge.to == node_id
                && let TopologyEdgeKind::ClientRoute {
                    route_id: edge_rid,
                    verification,
                    ..
                } = &mut edge.kind
            {
                if edge_rid == route_id {
                    *verification = RouteVerification::InUse;
                } else if matches!(verification, RouteVerification::InUse) {
                    *verification = RouteVerification::RecentlyVerified {
                        verified_label: "just now".to_string(),
                    };
                }
            }
        }
        true
    }

    /// Project the subgraph supporting the selected environment / active work
    /// (client device + active environment runtime + its host + its state/compute dependencies).
    pub fn supporting_work(&self, active_env: Option<&EnvironmentId>) -> TopologyGraph {
        let mut included = BTreeSet::new();
        for node in &self.nodes {
            let is_this_device = matches!(
                node.kind,
                RuntimeNodeKind::PersonalComputer {
                    is_this_device: true,
                    ..
                }
            );
            let matches_env = active_env.is_some() && node.environment_id.as_ref() == active_env;
            if is_this_device || matches_env {
                included.insert(node.id.clone());
            }
        }

        // Expand 1 hop across placement (`RunsOn`), state (`UsesState`), and work (`Requires`).
        let mut frontier: Vec<ResourceNodeId> = included.iter().cloned().collect();
        while let Some(cur) = frontier.pop() {
            for edge in &self.edges {
                if edge.from == cur
                    && matches!(
                        edge.kind,
                        TopologyEdgeKind::RunsOn
                            | TopologyEdgeKind::UsesState
                            | TopologyEdgeKind::Requires
                            | TopologyEdgeKind::PeerLink { .. }
                    )
                    && included.insert(edge.to.clone())
                {
                    frontier.push(edge.to.clone());
                }
            }
        }

        // If no environment was active yet, fall back to all nodes so the view stays informative.
        if included.len() <= 1 && !self.nodes.is_empty() {
            return self.clone();
        }

        let nodes = self
            .nodes
            .iter()
            .filter(|n| included.contains(&n.id))
            .cloned()
            .collect();
        let edges = self
            .edges
            .iter()
            .filter(|e| included.contains(&e.from) && included.contains(&e.to))
            .cloned()
            .collect();
        TopologyGraph { nodes, edges }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_graph() -> TopologyGraph {
        let mac_id = ResourceNodeId::new("device:macbook-local");
        let edge_id = ResourceNodeId::new("edge:local-theorem");
        let fly_id = ResourceNodeId::new("fly:theorem-runner-iad");
        let do_id = ResourceNodeId::new("cf-do:thread-coordinator");

        TopologyGraph {
            nodes: vec![
                RuntimeNode {
                    id: mac_id.clone(),
                    label: "This Mac".to_string(),
                    subtitle: "macOS arm64 · 2 local repos".to_string(),
                    environment_id: None,
                    kind: RuntimeNodeKind::PersonalComputer {
                        os: "macOS arm64".to_string(),
                        is_this_device: true,
                        local_projects: vec!["Platinum Desktop 1.0".to_string()],
                        active_sessions: 1,
                        capabilities: vec!["PTY".to_string(), "Git".to_string()],
                    },
                    observation: ObservationState::LiveConnected {
                        detail: "Local host".to_string(),
                    },
                    routes: vec![],
                    attached_repos: vec!["Theorem".to_string(), "Theorem-UI".to_string()],
                    technical_details: vec![],
                },
                RuntimeNode {
                    id: edge_id.clone(),
                    label: "Local Mac Edge".to_string(),
                    subtitle: "Theorem Agent Edge".to_string(),
                    environment_id: Some(EnvironmentId::new("local")),
                    kind: RuntimeNodeKind::AgentEdge {
                        version: "0.9.4".to_string(),
                        advertised_capabilities: vec![
                            "Typed chat".to_string(),
                            "Workspace Git".to_string(),
                        ],
                        active_threads: vec!["Native GPUI Kit Workbench".to_string()],
                        continues_when_window_closes: true,
                    },
                    observation: ObservationState::LiveConnected {
                        detail: "Loopback".to_string(),
                    },
                    routes: vec![
                        TransportRoute {
                            route_id: "r-local".to_string(),
                            kind: RouteKind::Loopback,
                            label: "Local socket".to_string(),
                            endpoint: "http://127.0.0.1:4100".to_string(),
                            verification: RouteVerification::InUse,
                        },
                        TransportRoute {
                            route_id: "r-ts".to_string(),
                            kind: RouteKind::Tailscale,
                            label: "Tailscale".to_string(),
                            endpoint: "https://mac.tailnet.ts.net".to_string(),
                            verification: RouteVerification::SavedUnverified,
                        },
                    ],
                    attached_repos: vec!["Theorem".to_string()],
                    technical_details: vec![],
                },
                RuntimeNode {
                    id: fly_id,
                    label: "theorem-runner-iad".to_string(),
                    subtitle: "Fly Machine · iad · 4x shared-cpu".to_string(),
                    environment_id: Some(EnvironmentId::new("staging")),
                    kind: RuntimeNodeKind::FlyMachine {
                        app: "theorem-runners".to_string(),
                        region: "iad".to_string(),
                        size_label: "performance-2x · 4 GB".to_string(),
                        vm_state: FlyVmState::Started,
                        service_health: ServiceHealth::Initializing,
                        continues_when_window_closes: true,
                    },
                    observation: ObservationState::RecordedObservation {
                        status_label: "VM started · initializing".to_string(),
                        observed_label: "40s ago".to_string(),
                    },
                    routes: vec![],
                    attached_repos: vec![],
                    technical_details: vec![],
                },
                RuntimeNode {
                    id: do_id.clone(),
                    label: "ThreadCoordinator".to_string(),
                    subtitle: "theorem-sync · workspace-main".to_string(),
                    environment_id: None,
                    kind: RuntimeNodeKind::CloudflareDurableObject {
                        worker_app: "theorem-sync".to_string(),
                        namespace: "THREAD_COORDINATOR".to_string(),
                        object_name: "workspace-main".to_string(),
                        activity_state: DurableObjectState::Hibernating,
                        app_operations: vec![
                            "Inspect state".to_string(),
                            "View recorded activity".to_string(),
                        ],
                        recorded_activity: "Synced 3 threads · 4m ago".to_string(),
                    },
                    observation: ObservationState::RecordedObservation {
                        status_label: "Hibernating".to_string(),
                        observed_label: "4m ago".to_string(),
                    },
                    routes: vec![],
                    attached_repos: vec![],
                    technical_details: vec![],
                },
            ],
            edges: vec![
                TopologyEdge {
                    id: "e-runs-on".to_string(),
                    from: edge_id.clone(),
                    to: mac_id,
                    kind: TopologyEdgeKind::RunsOn,
                },
                TopologyEdge {
                    id: "e-uses-state".to_string(),
                    from: edge_id,
                    to: do_id,
                    kind: TopologyEdgeKind::UsesState,
                },
            ],
        }
    }

    #[test]
    fn switching_route_preserves_stable_node_identity() {
        let mut graph = sample_graph();
        let edge_id = ResourceNodeId::new("edge:local-theorem");
        assert!(graph.switch_active_route(&edge_id, "r-ts"));
        let node = graph.node(&edge_id).expect("node keeps exact same id");
        assert_eq!(node.id, edge_id);
        assert!(matches!(
            node.routes[0].verification,
            RouteVerification::RecentlyVerified { .. }
        ));
        assert_eq!(node.routes[1].verification, RouteVerification::InUse);
    }

    #[test]
    fn hibernating_durable_object_is_normal_and_has_no_terminal_shell() {
        let graph = sample_graph();
        let do_node = graph
            .node(&ResourceNodeId::new("cf-do:thread-coordinator"))
            .expect("durable object node");
        assert!(!do_node.kind.is_degraded());
        assert!(!do_node.kind.supports_terminal_shell());
        assert!(do_node.kind.continues_after_window_close());
    }

    #[test]
    fn supporting_work_scopes_to_active_environment_and_its_dependencies() {
        let graph = sample_graph();
        let sub = graph.supporting_work(Some(&EnvironmentId::new("local")));
        let ids: BTreeSet<&str> = sub.nodes.iter().map(|n| n.id.as_str()).collect();
        assert!(ids.contains("device:macbook-local"));
        assert!(ids.contains("edge:local-theorem"));
        assert!(ids.contains("cf-do:thread-coordinator"));
        assert!(
            !ids.contains("fly:theorem-runner-iad"),
            "unrelated staging VM should stay out of current-work focus until All Resources is chosen"
        );
    }
}

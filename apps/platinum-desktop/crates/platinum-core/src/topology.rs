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

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::ids::EnvironmentId;
use crate::profile_file::{QuarantinedFile, load_or_quarantine};
use crate::settings::atomic_write;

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
    /// Forward-compatible unrecognized resource kind preserved without dropping data (`P3-02 #5`).
    Unknown {
        kind_name: String,
        #[serde(default)]
        raw_metadata: Vec<(String, String)>,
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
            Self::Unknown { .. } => "Resource",
        }
    }

    /// Durable Objects and unknown resources do not claim a generic SSH/terminal shell.
    pub fn supports_terminal_shell(&self) -> bool {
        !matches!(
            self,
            Self::CloudflareDurableObject { .. } | Self::Unknown { .. }
        )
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
            Self::Unknown { .. } => false,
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

/// Explicit operation status kept separate from recorded observations so clicking
/// unavailable cloud controls never fabricates observed VM/Durable Object state (`P4-01`, `F08`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op_state", rename_all = "snake_case")]
pub enum ResourceOperationState {
    #[default]
    Idle,
    Requested {
        operation: String,
        desired_label: String,
    },
    Unavailable {
        operation: String,
        reason: String,
    },
    Failed {
        operation: String,
        error: String,
    },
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
    /// Explicit desired state requested by the user while awaiting real provider confirmation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desired_state_label: Option<String>,
    /// Honest control-plane operation status (`Idle`, `Requested`, `Unavailable`, `Failed`).
    #[serde(default)]
    pub operation_state: ResourceOperationState,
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

/// Presentation mode for Devices & Runtimes over the same canonical projection (`P3-02 #4`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TopologyViewMode {
    #[default]
    Map,
    List,
}

/// 2D world-space point `(x, y)` in logical pixels at zoom 1.0.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct WorldPoint {
    pub x: f32,
    pub y: f32,
}

impl WorldPoint {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// Dimensions of a placed node box in world space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NodeGeometry {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub is_client_pill: bool,
}

impl NodeGeometry {
    pub fn left_port(&self) -> WorldPoint {
        WorldPoint::new(self.x, self.y + self.height * 0.5)
    }

    pub fn right_port(&self) -> WorldPoint {
        WorldPoint::new(self.x + self.width, self.y + self.height * 0.5)
    }

    pub fn center(&self) -> WorldPoint {
        WorldPoint::new(self.x + self.width * 0.5, self.y + self.height * 0.5)
    }

    pub fn contains(&self, pt: WorldPoint) -> bool {
        pt.x >= self.x
            && pt.x <= self.x + self.width
            && pt.y >= self.y
            && pt.y <= self.y + self.height
    }
}

/// Routed cubic-bezier edge geometry in world space.
#[derive(Debug, Clone, PartialEq)]
pub struct RoutedEdgeGeometry {
    pub edge_id: String,
    pub start: WorldPoint,
    pub ctrl_a: WorldPoint,
    pub ctrl_b: WorldPoint,
    pub end: WorldPoint,
    pub midpoint: WorldPoint,
    pub pill_label: String,
    pub bidirectional: bool,
}

/// Persisted presentation-only layout state stored independently from canonical resource owners (`P3-02 #5`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TopologyLayoutState {
    pub schema_version: u32,
    pub camera_x: f32,
    pub camera_y: f32,
    pub zoom: f32,
    #[serde(default)]
    pub pinned_positions: BTreeMap<ResourceNodeId, WorldPoint>,
    #[serde(default)]
    pub expanded_groups: BTreeSet<String>,
    #[serde(default)]
    pub view_mode: TopologyViewMode,
}

impl Default for TopologyLayoutState {
    fn default() -> Self {
        Self {
            schema_version: 1,
            camera_x: 32.0,
            camera_y: 48.0,
            zoom: 1.0,
            pinned_positions: BTreeMap::new(),
            expanded_groups: BTreeSet::new(),
            view_mode: TopologyViewMode::Map,
        }
    }
}

impl TopologyLayoutState {
    pub const MIN_ZOOM: f32 = 0.35;
    pub const MAX_ZOOM: f32 = 2.25;

    pub fn world_to_screen(&self, pt: WorldPoint) -> WorldPoint {
        WorldPoint::new(
            pt.x * self.zoom + self.camera_x,
            pt.y * self.zoom + self.camera_y,
        )
    }

    pub fn screen_to_world(&self, pt: WorldPoint) -> WorldPoint {
        let z = self.zoom.max(Self::MIN_ZOOM);
        WorldPoint::new((pt.x - self.camera_x) / z, (pt.y - self.camera_y) / z)
    }

    /// Pan viewport by screen-space delta `(dx, dy)`.
    pub fn pan_by(&mut self, dx: f32, dy: f32) {
        self.camera_x += dx;
        self.camera_y += dy;
    }

    /// Cursor-anchored zoom: keeps the world point currently under `anchor_screen`
    /// fixed at `anchor_screen` after zoom changes (`P3-02 #1`, `P3-AT-03`).
    pub fn zoom_around(&mut self, anchor_screen: WorldPoint, factor: f32) {
        let world_before = self.screen_to_world(anchor_screen);
        let next_zoom = (self.zoom * factor).clamp(Self::MIN_ZOOM, Self::MAX_ZOOM);
        self.zoom = next_zoom;
        self.camera_x = anchor_screen.x - world_before.x * next_zoom;
        self.camera_y = anchor_screen.y - world_before.y * next_zoom;
    }

    /// Compute a camera that fits all node boxes cleanly into `viewport_w × viewport_h`.
    pub fn fit_to_bounds(
        &mut self,
        boxes: &BTreeMap<ResourceNodeId, NodeGeometry>,
        viewport_w: f32,
        viewport_h: f32,
    ) {
        if boxes.is_empty() || viewport_w < 60.0 || viewport_h < 60.0 {
            return;
        }
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for b in boxes.values() {
            min_x = min_x.min(b.x);
            min_y = min_y.min(b.y);
            max_x = max_x.max(b.x + b.width);
            max_y = max_y.max(b.y + b.height);
        }
        let content_w = (max_x - min_x).max(160.0);
        let content_h = (max_y - min_y).max(120.0);
        let pad = 48.0;
        let avail_w = (viewport_w - pad * 2.0).max(80.0);
        let avail_h = (viewport_h - pad * 2.0).max(80.0);
        let zoom = (avail_w / content_w)
            .min(avail_h / content_h)
            .clamp(Self::MIN_ZOOM, 1.15);
        let cx = (min_x + max_x) * 0.5;
        let cy = (min_y + max_y) * 0.5;
        self.zoom = zoom;
        self.camera_x = viewport_w * 0.5 - cx * zoom;
        self.camera_y = viewport_h * 0.5 - cy * zoom;
    }
}

/// Durable presentation layout store kept completely separate from canonical resource owners.
#[derive(Debug, Clone, Default)]
pub struct TopologyLayoutStore {
    storage_path: Option<PathBuf>,
    quarantined: Option<QuarantinedFile>,
    state: TopologyLayoutState,
}

impl TopologyLayoutStore {
    pub fn new_in_memory() -> Self {
        Self::default()
    }

    pub fn open(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref().to_path_buf();
        let mut store = Self::new_in_memory();
        let (state, quarantined) = load_or_quarantine(&path);
        store.storage_path = Some(path);
        store.quarantined = quarantined;
        store.state = state;
        store
    }

    /// The damaged file this store could not read at open, if any.
    pub fn quarantined(&self) -> Option<&QuarantinedFile> {
        self.quarantined.as_ref()
    }

    pub fn state(&self) -> &TopologyLayoutState {
        &self.state
    }

    pub fn state_mut(&mut self) -> &mut TopologyLayoutState {
        &mut self.state
    }

    pub fn pin_node(&mut self, id: ResourceNodeId, pos: WorldPoint) {
        self.state.pinned_positions.insert(id, pos);
        self.flush();
    }

    pub fn set_view_mode(&mut self, mode: TopologyViewMode) {
        self.state.view_mode = mode;
        self.flush();
    }

    pub fn flush(&self) {
        let Some(ref path) = self.storage_path else {
            return;
        };
        if let Ok(bytes) = serde_json::to_vec_pretty(&self.state) {
            let _ = atomic_write(path, &bytes);
        }
    }
}

/// Deterministic spatial layout placing `This device` on the left (matching T3's compact
/// composition), hosts/environments in column 1, attached runtimes/VMs/sprites in column 2,
/// and state services/unknown resources in column 3. Pinned node positions always win so live
/// observation updates and reconnects never cause layout jumps (`P3-02 #5`, `P3-AT-04`).
pub fn compute_spatial_layout(
    graph: &TopologyGraph,
    layout: &TopologyLayoutState,
) -> BTreeMap<ResourceNodeId, NodeGeometry> {
    let mut tier0_client = Vec::new();
    let mut tier1_envs = Vec::new();
    let mut tier2_cloud = Vec::new();

    for node in &graph.nodes {
        match &node.kind {
            RuntimeNodeKind::PersonalComputer {
                is_this_device: true,
                ..
            } => tier0_client.push(node),
            RuntimeNodeKind::PersonalComputer {
                is_this_device: false,
                ..
            }
            | RuntimeNodeKind::AgentEdge { .. } => tier1_envs.push(node),
            RuntimeNodeKind::FlyMachine { .. }
            | RuntimeNodeKind::SpriteEnvironment { .. }
            | RuntimeNodeKind::CloudflareDurableObject { .. }
            | RuntimeNodeKind::Unknown { .. } => tier2_cloud.push(node),
        }
    }

    // 3 spacious columns matching T3's Environments Map so curved bezier route pills sit
    // cleanly in open dot-grid corridors with legible ~75-95% auto-fit scale.
    let col_x = [36.0_f32, 370.0, 745.0];

    let mut boxes = BTreeMap::new();
    let max_rows_per_subcol: usize = 8;
    let row_pitch = 108.0_f32;
    let subcol_pitch = 260.0_f32;

    let mut place_tier = |nodes: &[&RuntimeNode], base_x: f32, is_pill: bool| {
        let w = if is_pill { 156.0 } else { 220.0 };
        let h = if is_pill { 48.0 } else { 70.0 };
        for (ix, node) in nodes.iter().enumerate() {
            let subcol = ix / max_rows_per_subcol;
            let row = ix % max_rows_per_subcol;
            let default_pos = WorldPoint::new(
                base_x + subcol as f32 * subcol_pitch,
                36.0 + row as f32 * row_pitch,
            );
            let pos = layout
                .pinned_positions
                .get(&node.id)
                .copied()
                .unwrap_or(default_pos);
            boxes.insert(
                node.id.clone(),
                NodeGeometry {
                    x: pos.x,
                    y: pos.y,
                    width: w,
                    height: h,
                    is_client_pill: is_pill,
                },
            );
        }
    };

    place_tier(&tier1_envs, col_x[1], false);
    place_tier(&tier2_cloud, col_x[2], false);

    // Vertically center `This device` pill against the bounding span of placed right-hand nodes.
    let (min_y, max_y) = boxes
        .values()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), b| {
            (lo.min(b.y), hi.max(b.y + b.height))
        });
    let client_center_y = if min_y.is_finite() && max_y.is_finite() {
        (min_y + max_y) * 0.5 - 24.0
    } else {
        110.0
    };
    for (ix, node) in tier0_client.iter().enumerate() {
        let default_pos = WorldPoint::new(col_x[0], client_center_y + ix as f32 * 76.0);
        let pos = layout
            .pinned_positions
            .get(&node.id)
            .copied()
            .unwrap_or(default_pos);
        boxes.insert(
            node.id.clone(),
            NodeGeometry {
                x: pos.x,
                y: pos.y,
                width: 156.0,
                height: 48.0,
                is_client_pill: true,
            },
        );
    }

    boxes
}

/// Compute endpoint-attached cubic-bezier curves for every edge, fanning parallel routes
/// between the same pair of nodes cleanly so every route label stays legible and selectable.
pub fn compute_routed_edges(
    graph: &TopologyGraph,
    boxes: &BTreeMap<ResourceNodeId, NodeGeometry>,
) -> Vec<RoutedEdgeGeometry> {
    // Count parallel edges per unordered node pair to fan curves apart cleanly.
    let mut pair_counts: BTreeMap<(String, String), usize> = BTreeMap::new();
    for edge in &graph.edges {
        if boxes.contains_key(&edge.from) && boxes.contains_key(&edge.to) {
            let key = if edge.from.0 <= edge.to.0 {
                (edge.from.0.clone(), edge.to.0.clone())
            } else {
                (edge.to.0.clone(), edge.from.0.clone())
            };
            *pair_counts.entry(key).or_insert(0) += 1;
        }
    }

    let mut pair_seen: BTreeMap<(String, String), usize> = BTreeMap::new();
    let mut routed = Vec::with_capacity(graph.edges.len());

    for edge in &graph.edges {
        let (Some(from_box), Some(to_box)) = (boxes.get(&edge.from), boxes.get(&edge.to)) else {
            continue;
        };
        let key = if edge.from.0 <= edge.to.0 {
            (edge.from.0.clone(), edge.to.0.clone())
        } else {
            (edge.to.0.clone(), edge.from.0.clone())
        };
        let total = *pair_counts.get(&key).unwrap_or(&1);
        let idx = *pair_seen.entry(key).and_modify(|c| *c += 1).or_insert(0);
        let lane_offset = (idx as f32 - (total as f32 - 1.0) * 0.5) * 34.0;

        let same_column = (from_box.x - to_box.x).abs() < 60.0;
        let (start, end, ctrl_a, ctrl_b) = if edge.from == edge.to {
            // Self-loop cycle handled deterministically.
            let s = from_box.right_port();
            let e = WorldPoint::new(from_box.x + from_box.width, from_box.y + 14.0);
            (
                s,
                e,
                WorldPoint::new(s.x + 64.0, s.y + 36.0),
                WorldPoint::new(e.x + 64.0, e.y - 36.0),
            )
        } else if same_column {
            // Vertical peer / placement bracket on the left edge (matching T3's `↑↓ Full access` connector!).
            let s = from_box.left_port();
            let e = to_box.left_port();
            let bend_x = s.x.min(e.x) - 52.0 - lane_offset.abs() * 0.5;
            (
                s,
                e,
                WorldPoint::new(bend_x, s.y),
                WorldPoint::new(bend_x, e.y),
            )
        } else if from_box.x <= to_box.x {
            let s = from_box.right_port();
            let e = to_box.left_port();
            let dx = ((e.x - s.x).abs() * 0.48).max(52.0);
            (
                s,
                e,
                WorldPoint::new(s.x + dx, s.y + lane_offset),
                WorldPoint::new(e.x - dx, e.y + lane_offset),
            )
        } else {
            // Right-to-left edge (e.g. cycle or `RunsOn` back to host): bow smoothly below/above.
            let s = from_box.left_port();
            let e = to_box.right_port();
            let dx = ((s.x - e.x).abs() * 0.48).max(52.0);
            let bow = if lane_offset.abs() < 1.0 {
                26.0
            } else {
                lane_offset
            };
            (
                s,
                e,
                WorldPoint::new(s.x - dx, s.y + bow),
                WorldPoint::new(e.x + dx, e.y + bow),
            )
        };

        // Cubic bezier midpoint B(0.5) = 0.125*P0 + 0.375*P1 + 0.375*P2 + 0.125*P3.
        let midpoint = WorldPoint::new(
            0.125 * start.x + 0.375 * ctrl_a.x + 0.375 * ctrl_b.x + 0.125 * end.x,
            0.125 * start.y + 0.375 * ctrl_a.y + 0.375 * ctrl_b.y + 0.125 * end.y,
        );

        let (pill_label, bidirectional) = match &edge.kind {
            TopologyEdgeKind::ClientRoute { route_kind, .. } => {
                (route_kind.label().to_string(), false)
            }
            TopologyEdgeKind::PeerLink { scope_label, .. } => (format!("↑↓ {scope_label}"), true),
            TopologyEdgeKind::RunsOn => ("Runs on".to_string(), false),
            TopologyEdgeKind::UsesState => ("Uses state".to_string(), false),
            TopologyEdgeKind::Requires => ("Requires".to_string(), false),
        };

        routed.push(RoutedEdgeGeometry {
            edge_id: edge.id.clone(),
            start,
            ctrl_a,
            ctrl_b,
            end,
            midpoint,
            pill_label,
            bidirectional,
        });
    }

    routed
}

/// Hit-test a world-space point against placed nodes.
pub fn hit_test_node(
    boxes: &BTreeMap<ResourceNodeId, NodeGeometry>,
    world_pt: WorldPoint,
) -> Option<ResourceNodeId> {
    boxes
        .iter()
        .find(|(_, geom)| geom.contains(world_pt))
        .map(|(id, _)| id.clone())
}

/// Hit-test a world-space point against edge midpoint pills / curves (`radius_px` tolerance).
pub fn hit_test_edge(
    edges: &[RoutedEdgeGeometry],
    world_pt: WorldPoint,
    tolerance_px: f32,
) -> Option<String> {
    let mut best: Option<(f32, String)> = None;
    for edge in edges {
        // Check midpoint pill rect first (generous 90×24 pill hit target).
        if (world_pt.x - edge.midpoint.x).abs() <= 48.0
            && (world_pt.y - edge.midpoint.y).abs() <= 14.0
        {
            return Some(edge.edge_id.clone());
        }
        // Sample 12 points along the cubic bezier for direct curve clicking.
        for step in 0..=12 {
            let t = step as f32 / 12.0;
            let u = 1.0 - t;
            let x = u * u * u * edge.start.x
                + 3.0 * u * u * t * edge.ctrl_a.x
                + 3.0 * u * t * t * edge.ctrl_b.x
                + t * t * t * edge.end.x;
            let y = u * u * u * edge.start.y
                + 3.0 * u * u * t * edge.ctrl_a.y
                + 3.0 * u * t * t * edge.ctrl_b.y
                + t * t * t * edge.end.y;
            let dist = ((world_pt.x - x).powi(2) + (world_pt.y - y).powi(2)).sqrt();
            if dist <= tolerance_px && best.as_ref().is_none_or(|(b, _)| dist < *b) {
                best = Some((dist, edge.edge_id.clone()));
            }
        }
    }
    best.map(|(_, id)| id)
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
                    desired_state_label: None,
                    operation_state: ResourceOperationState::Idle,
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
                    desired_state_label: None,
                    operation_state: ResourceOperationState::Idle,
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
                    desired_state_label: None,
                    operation_state: ResourceOperationState::Idle,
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
                    desired_state_label: None,
                    operation_state: ResourceOperationState::Idle,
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

    #[test]
    fn spatial_layout_zoom_anchor_node_drag_edge_attachment_and_50_node_stress() {
        let dir = tempfile::tempdir().expect("tempdir");
        let layout_path = dir.path().join("topology_layout.json");
        let mut graph = sample_graph();
        // Add parallel route + cycle + disconnected unknown node (`P3-AT-04`).
        let mac_id = ResourceNodeId::new("device:macbook-local");
        let edge_id = ResourceNodeId::new("edge:local-theorem");
        let unknown_id = ResourceNodeId::new("ext:quantum-sim");
        graph.nodes.push(RuntimeNode {
            id: unknown_id,
            label: "Quantum Sim".to_string(),
            subtitle: "Unknown provider".to_string(),
            environment_id: None,
            kind: RuntimeNodeKind::Unknown {
                kind_name: "future.accelerator".to_string(),
                raw_metadata: vec![("slots".to_string(), "4".to_string())],
            },
            observation: ObservationState::ConfiguredOnly,
            desired_state_label: None,
            operation_state: ResourceOperationState::Idle,
            routes: vec![],
            attached_repos: vec![],
            technical_details: vec![],
        });
        graph.edges.push(TopologyEdge {
            id: "e-route-1".to_string(),
            from: mac_id.clone(),
            to: edge_id.clone(),
            kind: TopologyEdgeKind::ClientRoute {
                route_id: "r-local".to_string(),
                route_kind: RouteKind::Loopback,
                verification: RouteVerification::InUse,
            },
        });
        graph.edges.push(TopologyEdge {
            id: "e-route-2".to_string(),
            from: mac_id,
            to: edge_id.clone(),
            kind: TopologyEdgeKind::ClientRoute {
                route_id: "r-ts".to_string(),
                route_kind: RouteKind::Tailscale,
                verification: RouteVerification::SavedUnverified,
            },
        });

        let mut store = TopologyLayoutStore::open(&layout_path);
        let boxes_before = compute_spatial_layout(&graph, store.state());
        let edges_before = compute_routed_edges(&graph, &boxes_before);
        let e1_before = edges_before
            .iter()
            .find(|e| e.edge_id == "e-route-1")
            .expect("route 1");
        let e2_before = edges_before
            .iter()
            .find(|e| e.edge_id == "e-route-2")
            .expect("route 2");
        assert!(
            (e1_before.midpoint.y - e2_before.midpoint.y).abs() > 10.0,
            "parallel routes must fan apart so both labels remain inspectable"
        );

        // Drag/pin node to new position -> attached edge endpoint MUST move visibly!
        store.pin_node(edge_id.clone(), WorldPoint::new(520.0, 240.0));
        let boxes_after = compute_spatial_layout(&graph, store.state());
        let edges_after = compute_routed_edges(&graph, &boxes_after);
        let e1_after = edges_after
            .iter()
            .find(|e| e.edge_id == "e-route-1")
            .expect("route 1 after");
        assert!(
            (e1_after.end.x - e1_before.end.x).abs() > 10.0
                || (e1_after.end.y - e1_before.end.y).abs() > 10.0,
            "dragging a node must move its attached routed edge endpoint"
        );

        // Pointer-anchored zoom preserves exact world point under cursor.
        let anchor = WorldPoint::new(320.0, 180.0);
        let world_at_anchor_before = store.state().screen_to_world(anchor);
        store.state_mut().zoom_around(anchor, 1.4);
        let world_at_anchor_after = store.state().screen_to_world(anchor);
        assert!((world_at_anchor_before.x - world_at_anchor_after.x).abs() < 0.01);
        assert!((world_at_anchor_before.y - world_at_anchor_after.y).abs() < 0.01);
        store.flush();

        // Persisted layout survives reopen independently from resource owners.
        let reopened = TopologyLayoutStore::open(&layout_path);
        assert_eq!(
            reopened.state().pinned_positions.get(&edge_id),
            Some(&WorldPoint::new(520.0, 240.0))
        );

        // Bounded 50-node / 100-edge stress case (`P3-02 #9`, `P3-AT-04`).
        let mut stress = TopologyGraph::default();
        for i in 0..50usize {
            let id = ResourceNodeId::new(format!("node-{i:02}"));
            stress.nodes.push(RuntimeNode {
                id,
                label: format!("Host {i:02}"),
                subtitle: "Stress node".to_string(),
                environment_id: None,
                kind: if i == 0 {
                    RuntimeNodeKind::PersonalComputer {
                        os: "macOS".to_string(),
                        is_this_device: true,
                        local_projects: vec![],
                        active_sessions: 0,
                        capabilities: vec![],
                    }
                } else if i % 4 == 0 {
                    RuntimeNodeKind::CloudflareDurableObject {
                        worker_app: "sync".to_string(),
                        namespace: "NS".to_string(),
                        object_name: format!("obj-{i}"),
                        activity_state: DurableObjectState::Hibernating,
                        app_operations: vec![],
                        recorded_activity: String::new(),
                    }
                } else {
                    RuntimeNodeKind::AgentEdge {
                        version: "1.0".to_string(),
                        advertised_capabilities: vec![],
                        active_threads: vec![],
                        continues_when_window_closes: true,
                    }
                },
                observation: ObservationState::ConfiguredOnly,
                desired_state_label: None,
                operation_state: ResourceOperationState::Idle,
                routes: vec![],
                attached_repos: vec![],
                technical_details: vec![],
            });
        }
        for i in 0..100usize {
            let from = ResourceNodeId::new(format!("node-{:02}", i % 50));
            let to = ResourceNodeId::new(format!("node-{:02}", (i * 7 + 3) % 50));
            stress.edges.push(TopologyEdge {
                id: format!("stress-e-{i:03}"),
                from,
                to,
                kind: if i % 5 == 0 {
                    TopologyEdgeKind::PeerLink {
                        scope_label: "Full access".to_string(),
                        healthy: true,
                    }
                } else {
                    TopologyEdgeKind::Requires
                },
            });
        }
        let mut stress_layout = TopologyLayoutState::default();
        let stress_boxes = compute_spatial_layout(&stress, &stress_layout);
        let stress_edges = compute_routed_edges(&stress, &stress_boxes);
        assert_eq!(stress_boxes.len(), 50);
        assert_eq!(stress_edges.len(), 100);
        stress_layout.fit_to_bounds(&stress_boxes, 1100.0, 640.0);
        assert!(stress_layout.zoom >= TopologyLayoutState::MIN_ZOOM);
    }
}

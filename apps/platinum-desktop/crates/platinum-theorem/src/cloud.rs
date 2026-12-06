//! Cloud resource control-plane adapter boundary for Devices & Runtimes (`P4-01`, `F08`).
//!
//! Strictly separates:
//! - **Unavailable** (default when no Fly/Cloudflare adapter credentials are configured):
//!   explicitly returns `CloudAdapterError::Unavailable` without fabricating observed VM state,
//!   inner service health, or Durable Object awake state (`P4-AT-07`).
//! - **Configured adapter** (real provider or controlled local test adapter):
//!   streams observed VM lifecycle transitions separately from inner Theorem service health probes
//!   so `VM started` + `Service initializing` stays honest until the real health probe passes (`P4-AT-08`).

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use tokio::sync::{Notify, mpsc};

use platinum_core::topology::{DurableObjectState, FlyVmState, ResourceNodeId, ServiceHealth};

/// One observed Fly Machine transition emitted by a real or controlled cloud adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlyTransitionUpdate {
    pub vm_state: FlyVmState,
    pub service_health: ServiceHealth,
    pub observed_label: String,
}

/// Real on-demand inspection result for a Cloudflare Durable Object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DurableObjectInspectResult {
    pub activity_state: DurableObjectState,
    pub recorded_activity: String,
    pub observed_label: String,
}

/// Honest error boundary for cloud resource operations.
#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
pub enum CloudAdapterError {
    #[error("{0}")]
    Unavailable(String),
    #[error("{0}")]
    Failed(String),
}

pub type CloudBoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Control-plane adapter for cloud runtimes (Fly Machines, Cloudflare Durable Objects).
pub trait CloudResourceAdapter: Send + Sync {
    /// Whether this adapter is configured to issue real provider calls.
    fn is_configured(&self) -> bool;

    /// Human-readable explanation shown when the adapter is unavailable.
    fn unavailable_reason(&self) -> Option<String>;

    /// Request a Fly Machine VM transition, emitting staged real observations over `updates_tx`.
    fn transition_fly_vm(
        &self,
        node_id: ResourceNodeId,
        app: String,
        desired: FlyVmState,
        updates_tx: mpsc::Sender<FlyTransitionUpdate>,
    ) -> CloudBoxFuture<'static, Result<(), CloudAdapterError>>;

    /// Perform an explicit on-demand inspection of a Cloudflare Durable Object.
    fn inspect_durable_object(
        &self,
        node_id: ResourceNodeId,
        worker_app: String,
        namespace: String,
        object_name: String,
    ) -> CloudBoxFuture<'static, Result<DurableObjectInspectResult, CloudAdapterError>>;
}

/// Honest default adapter when no Fly or Cloudflare control-plane integration is configured (`P4-AT-07`).
#[derive(Debug, Default)]
pub struct UnavailableCloudAdapter;

impl CloudResourceAdapter for UnavailableCloudAdapter {
    fn is_configured(&self) -> bool {
        false
    }

    fn unavailable_reason(&self) -> Option<String> {
        Some(
            "Cloud control-plane adapter is not configured (connect a Fly or Cloudflare provider first)."
                .to_string(),
        )
    }

    fn transition_fly_vm(
        &self,
        _node_id: ResourceNodeId,
        app: String,
        desired: FlyVmState,
        _updates_tx: mpsc::Sender<FlyTransitionUpdate>,
    ) -> CloudBoxFuture<'static, Result<(), CloudAdapterError>> {
        Box::pin(async move {
            Err(CloudAdapterError::Unavailable(format!(
                "Cannot transition Fly Machine `{app}` to {}: no Fly control-plane adapter is configured.",
                desired.label()
            )))
        })
    }

    fn inspect_durable_object(
        &self,
        _node_id: ResourceNodeId,
        worker_app: String,
        _namespace: String,
        object_name: String,
    ) -> CloudBoxFuture<'static, Result<DurableObjectInspectResult, CloudAdapterError>> {
        Box::pin(async move {
            Err(CloudAdapterError::Unavailable(format!(
                "Cannot inspect Durable Object `{worker_app}/{object_name}`: no Cloudflare adapter is configured."
            )))
        })
    }
}

/// Controlled local cloud-adapter test double that models real staged VM startup and
/// separate inner service health readiness gating (`P4-AT-08`).
#[derive(Debug)]
pub struct ControlledCloudAdapter {
    health_gate: Arc<Notify>,
    health_ready: Arc<Mutex<bool>>,
    recorded_calls: Arc<Mutex<Vec<String>>>,
}

impl ControlledCloudAdapter {
    /// Construct an adapter whose Fly Machine health probe waits until [`Self::release_health_probe`]
    /// is called when `hold_service_health` is true.
    pub fn new(hold_service_health: bool) -> Self {
        Self {
            health_gate: Arc::new(Notify::new()),
            health_ready: Arc::new(Mutex::new(!hold_service_health)),
            recorded_calls: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Release any Fly Machine health probe currently reporting `ServiceHealth::Initializing`.
    pub fn release_health_probe(&self) {
        *self.health_ready.lock().expect("health lock poisoned") = true;
        self.health_gate.notify_waiters();
    }

    /// Return the list of control-plane operations received by this adapter.
    pub fn recorded_calls(&self) -> Vec<String> {
        self.recorded_calls
            .lock()
            .expect("calls lock poisoned")
            .clone()
    }
}

impl CloudResourceAdapter for ControlledCloudAdapter {
    fn is_configured(&self) -> bool {
        true
    }

    fn unavailable_reason(&self) -> Option<String> {
        None
    }

    fn transition_fly_vm(
        &self,
        node_id: ResourceNodeId,
        app: String,
        desired: FlyVmState,
        updates_tx: mpsc::Sender<FlyTransitionUpdate>,
    ) -> CloudBoxFuture<'static, Result<(), CloudAdapterError>> {
        let health_gate = Arc::clone(&self.health_gate);
        let health_ready = Arc::clone(&self.health_ready);
        let calls = Arc::clone(&self.recorded_calls);
        Box::pin(async move {
            calls.lock().expect("calls lock poisoned").push(format!(
                "fly:{}:{}:{:?}",
                node_id.as_str(),
                app,
                desired
            ));
            match desired {
                FlyVmState::Started => {
                    let _ = updates_tx
                        .send(FlyTransitionUpdate {
                            vm_state: FlyVmState::Starting,
                            service_health: ServiceHealth::Initializing,
                            observed_label: "VM boot observed".to_string(),
                        })
                        .await;
                    let _ = updates_tx
                        .send(FlyTransitionUpdate {
                            vm_state: FlyVmState::Started,
                            service_health: ServiceHealth::Initializing,
                            observed_label: "VM started · probing service".to_string(),
                        })
                        .await;
                    loop {
                        if *health_ready.lock().expect("health lock poisoned") {
                            break;
                        }
                        health_gate.notified().await;
                    }
                    let _ = updates_tx
                        .send(FlyTransitionUpdate {
                            vm_state: FlyVmState::Started,
                            service_health: ServiceHealth::Healthy,
                            observed_label: "Health probe passed".to_string(),
                        })
                        .await;
                }
                FlyVmState::Stopped | FlyVmState::Suspended => {
                    let _ = updates_tx
                        .send(FlyTransitionUpdate {
                            vm_state: desired,
                            service_health: ServiceHealth::Unavailable,
                            observed_label: "Stop confirmed".to_string(),
                        })
                        .await;
                }
                FlyVmState::Starting => {
                    let _ = updates_tx
                        .send(FlyTransitionUpdate {
                            vm_state: FlyVmState::Starting,
                            service_health: ServiceHealth::Initializing,
                            observed_label: "Starting".to_string(),
                        })
                        .await;
                }
            }
            Ok(())
        })
    }

    fn inspect_durable_object(
        &self,
        node_id: ResourceNodeId,
        worker_app: String,
        namespace: String,
        object_name: String,
    ) -> CloudBoxFuture<'static, Result<DurableObjectInspectResult, CloudAdapterError>> {
        let calls = Arc::clone(&self.recorded_calls);
        Box::pin(async move {
            calls.lock().expect("calls lock poisoned").push(format!(
                "cf-do:{}:{worker_app}/{namespace}/{object_name}",
                node_id.as_str()
            ));
            Ok(DurableObjectInspectResult {
                activity_state: DurableObjectState::Awake,
                recorded_activity: format!("Inspected {object_name} via Cloudflare adapter"),
                observed_label: "Live inspect confirmed".to_string(),
            })
        })
    }
}

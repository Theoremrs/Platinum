//! Host integration boundary for [`crate::GraphCanvasView`].
//!
//! Zero dependency on Platinum application types (`DesktopController`, `ComposerView`, or Theorem),
//! enabling any independent GPUI application to mount the spatial canvas, attach its own
//! [`WorkbenchOwner`], supply optional floating chrome/composer overlays on the unified surface,
//! and bridge active-work controls (`EXT-010`, `PKG-003`, `GWB-MM-T08`).

use gpui_graph_workbench::{
    CanvasId, CanvasPlacement, CanvasPoint, CanvasRecord, PlacementId, ResolvedCanvasLayout,
    SemanticDetailLevel, WorkbenchOwner,
};
use gpui_kit::{AnyElement, App, Context, Window};

/// Host-agnostic summary of one active running work item surfaced in the corner minimap
/// and active-work compact controls (`GWB-DEM-001..003`, `GWB-MM-T03`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveWorkSummary {
    pub work_id: String,
    pub title: String,
    pub status_label: String,
    pub linked_placement: Option<PlacementId>,
    pub is_selected_target: bool,
    pub latest_stage_badge: Option<String>,
    pub output_preview: Option<String>,
}

/// Parameters passed to [`GraphCanvasHost::render_host_node`] when a host supplies custom
/// interactive chrome for standard placements.
pub struct HostNodeRenderArgs<'a> {
    pub canvas: &'a CanvasRecord,
    pub placement: &'a CanvasPlacement,
    pub layout: &'a ResolvedCanvasLayout,
    pub detail_level: SemanticDetailLevel,
    pub is_selected: bool,
    pub is_active: bool,
}

/// Public integration contract implemented by any GPUI host entity mounting [`crate::GraphCanvasView`].
pub trait GraphCanvasHost: Sized + 'static {
    /// Read the authoritative [`WorkbenchOwner`] (which may use custom [`gpui_graph_workbench::ObjectOwner`],
    /// [`gpui_graph_workbench::CanvasStore`], and [`gpui_graph_workbench::ExecutionOwner`] backends).
    fn owner<'a>(&'a self, cx: &'a App) -> &'a WorkbenchOwner;

    /// Currently open [`CanvasId`], or `None` when displaying the workbench home/landing state.
    fn active_canvas_id(&self, cx: &App) -> Option<CanvasId>;

    /// Currently active/running placement on the canvas (tracked when active-node following is on).
    fn active_placement_id(&self, _cx: &App) -> Option<PlacementId> {
        None
    }

    /// Currently selected placement on the canvas.
    fn selected_placement_id(&self, _cx: &App) -> Option<PlacementId> {
        None
    }

    /// Notify the host when the user selects or clears a placement on the canvas.
    fn select_placement(&mut self, _placement_id: Option<PlacementId>, _cx: &mut Context<Self>) {}

    /// Commit a layout-only node relocation (dragged via pointer or nudged via keyboard).
    fn move_placement(
        &mut self,
        canvas_id: &CanvasId,
        placement_id: &PlacementId,
        position: CanvasPoint,
        cx: &mut Context<Self>,
    );

    /// Whether the workspace is currently collapsed into compact/minimap overview mode.
    fn is_minimap_collapsed(&self, _cx: &App) -> bool {
        false
    }

    /// Expand or collapse between the corner minimap / compact overview and the full workspace
    /// (invoked e.g. on double-clicking the corner minimap or clicking Expand/Collapse).
    fn set_minimap_collapsed(&mut self, _collapsed: bool, _cx: &mut Context<Self>) {}

    /// Active running work items for minimap following and compact steering/stop controls.
    fn active_work_summaries(&self, _cx: &App) -> Vec<ActiveWorkSummary> {
        Vec::new()
    }

    /// Select a named active work item as the explicit steering target.
    fn select_active_work_target(&mut self, _work_id: &str, _cx: &mut Context<Self>) {}

    /// Cooperatively stop one specifically named active work item without affecting siblings.
    fn stop_active_work(&mut self, _work_id: &str, _cx: &mut Context<Self>) {}

    /// Optional host-specific fallback renderer for standard nodes when no consumer
    /// [`crate::NodePresenter`] in [`crate::NodePresenterRegistry`] claimed the node.
    ///
    /// Returning `None` uses `gpui-graph-canvas`'s built-in standalone node renderer.
    fn render_host_node(
        &mut self,
        _args: &HostNodeRenderArgs<'_>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        None
    }

    /// Optional quiet top context header rendered directly on the unified canvas surface.
    fn render_top_chrome(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        None
    }

    /// Optional custom body when `active_canvas_id()` is `None` (e.g., saved-canvas launcher).
    fn render_landing(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        None
    }

    /// Optional custom empty-canvas callout when an open canvas has zero placements.
    fn render_empty_canvas(
        &mut self,
        _canvas: &CanvasRecord,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        None
    }

    /// Optional alternate body for non-spatial sub-modes (e.g., `Operate` or `History` ledger)
    /// while remaining on the exact same unified canvas surface above the bottom overlay.
    fn render_alternate_mode(
        &mut self,
        _canvas: &CanvasRecord,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        None
    }

    /// Optional compact overview body shown beside the corner minimap when `is_minimap_collapsed()` is true.
    fn render_collapsed_overview(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        None
    }

    /// Optional floating bottom overlay (such as a multiline steering/prompt composer) sitting
    /// directly on the unified canvas surface with automatic non-overlapping exclusion measurement.
    fn render_bottom_overlay(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        None
    }
}

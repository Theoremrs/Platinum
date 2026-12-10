//! Reusable, Platinum-independent native GPUI spatial graph canvas (`EXT-010`, `PKG-003`, `GWB-MM-T08`).
//!
//! Pairs with [`gpui_graph_workbench`] to provide:
//! - [`GraphCanvasView`]: unified single-surface interactive GPUI spatial canvas with pointer node
//!   dragging, keyboard arrow-key relocation, viewport pan, semantic zoom, live measured-bounds
//!   resolution (`ResolutionExplanation`), and a persistent corner minimap (`#gwb-corner-minimap`)
//!   with active-node following and double-click expansion.
//! - [`GraphCanvasHost`]: clean host adapter trait requiring zero Platinum application types.
//! - [`NodePresenterRegistry`] & [`EdgePresenterRegistry`]: consumer-supplied native GPUI node
//!   and edge presentation contracts.

pub mod canvas_view;
pub mod host;
pub mod presenters;

pub use canvas_view::GraphCanvasView;
pub use host::{ActiveWorkSummary, GraphCanvasHost, HostNodeRenderArgs};
pub use presenters::{
    EdgePresentationStyle, EdgePresenter, EdgePresenterRegistry, NodePresentationContext,
    NodePresenter, NodePresenterRegistry, default_edge_style, render_standalone_default_node,
};

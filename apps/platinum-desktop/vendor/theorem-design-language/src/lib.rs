//! Renderer-neutral Design IR for Theorem's Design Lab and Pattern Language.
//!
//! A [`recipe::Recipe`] is a typed, versioned design graph bound to stable
//! presentation roles. It resolves deterministically into per-role shape,
//! material, elevation, motion and perceptual palettes, each with a recorded
//! origin. [`pattern`] holds executable, composable generative sequences;
//! [`bundle`] immutable revisions and portable bundles; [`project`] the web
//! and terminal projections; [`raster`] the CPU reference renderer used as a
//! numerical oracle; [`infer`] the inverse fitter that turns evidence into
//! candidate recipes; [`material_infer`] keeps material alternatives that one
//! frame cannot separate and narrows them with registered frames or source
//! facts.
//!
//! The crate is pure: no I/O beyond byte buffers, no clocks, no randomness
//! that is not seeded by the recipe.

pub mod bundle;
pub mod canonical;
pub mod color;
pub mod error;
pub mod expr;
pub mod geometry;
pub mod graph;
pub mod infer;
pub mod limits;
pub mod material;
pub mod material_infer;
pub mod motion;
pub mod palette;
pub mod pattern;
pub mod project;
pub mod raster;
pub mod recipe;

pub use error::{DesignError, DesignResult};
pub use limits::Limits;
pub use recipe::{Recipe, ResolveOptions, ResolvedDesign, Role};

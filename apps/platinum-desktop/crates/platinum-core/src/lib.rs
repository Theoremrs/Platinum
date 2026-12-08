//! Renderer-free domain model and state invariants for Platinum Desktop 1.0.
//!
//! This crate owns pure data shapes, identity fences, scoped settings, appearance
//! configuration with design recipes, revisions and activation receipts, per-thread drafts (with IME and voice capture routing), panel
//! placement layouts, resumable onboarding, ordered stream projection, legacy
//! migration, and the explicit Layer 1 parity ledger.

pub mod appearance;
pub mod browser;
pub mod connections;
pub mod design;
pub mod design_capture;
pub mod design_editor;
pub mod design_infer;
pub mod drafts;
pub mod file_context;
pub mod identity;
pub mod ids;
pub mod keybindings;
pub mod migration;
pub mod notifications;
pub mod onboarding;
pub mod panels;
pub mod parity;
pub mod profile_file;
pub mod settings;
pub mod stream;
pub mod theo_presence;
pub mod topology;
pub mod xanadu;

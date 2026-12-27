//! Renderer-free domain model and state invariants for Platinum Desktop 1.0.
//!
//! This crate owns pure data shapes, identity fences, scoped settings, appearance
//! configuration, per-thread drafts (with IME and voice capture routing), panel
//! placement layouts, resumable onboarding, ordered stream projection, legacy
//! migration, and the explicit Layer 1 parity ledger.

pub mod appearance;
pub mod connections;
pub mod drafts;
pub mod file_context;
pub mod ids;
pub mod incognito;
pub mod keybindings;
pub mod migration;
pub mod notifications;
pub mod onboarding;
pub mod operations;
pub mod panels;
pub mod parity;
pub mod profile_file;
pub mod settings;
pub mod sources;
pub mod stream;
pub mod topology;

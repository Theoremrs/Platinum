//! Explicit T3 Code upstream feature parity inventory (`PTD-002`, `PTD-P01`).
//!
//! Classifies every discovered T3 upstream area explicitly as required in Layer 1,
//! Theorem adaptation, later layer, or not applicable so omitted upstream subsystems
//! are never silently dropped or falsely claimed.

use serde::{Deserialize, Serialize};

/// Disposition of an upstream T3 Code feature area.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParityDisposition {
    RequiredNow,
    TheoremAdaptation,
    Later,
    NotApplicable,
}

/// One row of the Platinum Desktop 1.0 parity ledger.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParityEntry {
    pub area: &'static str,
    pub upstream_source: &'static str,
    pub disposition: ParityDisposition,
    pub native_route: &'static str,
    pub owner: &'static str,
    pub notes: &'static str,
}

/// Pinned T3 Code commit used as the Layer 1 product oracle (`SOURCE-MANIFEST.json`).
pub const T3_ORACLE_PIN: &str = "f6c4ee5e39181f11af4b1154c89312e40b581d75";

/// Canonical Layer 1 parity inventory (`PTD-002`, `PTD-P01`).
pub fn layer1_parity_inventory() -> Vec<ParityEntry> {
    vec![
        ParityEntry {
            area: "Sidebar projects, multi-repo roots & threads",
            upstream_source: "apps/web/src/components/Sidebar.tsx",
            disposition: ParityDisposition::RequiredNow,
            native_route: "workspace::sidebar",
            owner: "theorem-harness-runtime / ThreadCatalog",
            notes: "Supports multi-repo projects, search, pins, archive vs delete, working/waiting/settled badges.",
        },
        ParityEntry {
            area: "Thread timeline & typed response items",
            upstream_source: "apps/web/src/components/ChatView.tsx",
            disposition: ParityDisposition::TheoremAdaptation,
            native_route: "workspace::thread_view",
            owner: "theorem-harness-runtime / StreamProjector",
            notes: "Renders user/assistant Markdown, reasoning, tool/command/file activity, plans, questions, approvals, subagents, unknown rich parts.",
        },
        ParityEntry {
            area: "Native prompt composer, attachments, IME & voice",
            upstream_source: "apps/web/src/components/ChatView.tsx",
            disposition: ParityDisposition::RequiredNow,
            native_route: "workspace::composer",
            owner: "platinum-core::DraftStore",
            notes: "GPUI Textarea with IME Enter guard, captured voice routing, attachments, account/model/effort selectors.",
        },
        ParityEntry {
            area: "Settings & Appearance surface",
            upstream_source: "apps/web/src/routes/_chat.settings.*",
            disposition: ParityDisposition::RequiredNow,
            native_route: "workspace::settings_view",
            owner: "platinum-core::SettingsStore + AppearanceStore",
            notes: "Scoped Device/Environment/Project settings, search, failed-write retry, live theme switch preserving drafts/PTY, CSS round-trip.",
        },
        ParityEntry {
            area: "Accounts & Provider setup",
            upstream_source: "apps/web/src/routes/_chat.settings.providers.tsx",
            disposition: ParityDisposition::TheoremAdaptation,
            native_route: "workspace::settings_view::providers",
            owner: "Theorem account/provider owner",
            notes: "Distinguishes Theorem principal, environment access, and provider account instances; no ambient key fallback.",
        },
        ParityEntry {
            area: "Environments & Connection supervisor",
            upstream_source: "packages/client-runtime/src/rpc/session.ts",
            disposition: ParityDisposition::TheoremAdaptation,
            native_route: "workspace::settings_view::environments",
            owner: "platinum-theorem::ConnectionSupervisor",
            notes: "One supervisor per environment; separates transport health, auth, freshness, and cache.",
        },
        ParityEntry {
            area: "Dock panels & unknown panel preservation",
            upstream_source: "apps/web/src/components/ChatView.tsx",
            disposition: ParityDisposition::RequiredNow,
            native_route: "workspace::dock",
            owner: "gpui_kit::component::dock + PanelLayoutStore",
            notes: "Closing placements preserves runs and PTYs; unknown panel records persist verbatim.",
        },
        ParityEntry {
            area: "Persistent integrated terminal",
            upstream_source: "apps/web/src/components/ThreadTerminalDrawer.tsx",
            disposition: ParityDisposition::TheoremAdaptation,
            native_route: "workspace::terminal_view",
            owner: "theorem-ide-host PTY registry",
            notes: "Native ANSI/VT100 view over real PTY sessions with epoch, byte offset, resize, detach, and explicit terminate.",
        },
        ParityEntry {
            area: "Multi-repository Git, hunk staging & reviews",
            upstream_source: "apps/web/src/components/DiffPanel.tsx",
            disposition: ParityDisposition::RequiredNow,
            native_route: "workspace::git_review_view",
            owner: "theorem-ide-runtime SCM + git plumbing",
            notes: "GPUI Kit Diff in Unified/Split modes, per-hunk staging with HEAD preconditions, worktrees, anchored review drafts.",
        },
        ParityEntry {
            area: "T3 Development Oracle (Effect RPC + devReplay)",
            upstream_source: "packages/client-runtime + apps/server/src/bin.ts",
            disposition: ParityDisposition::TheoremAdaptation,
            native_route: "platinum-t3-bridge (dev-only crate)",
            owner: "Pinned T3 server (dev only)",
            notes: "Isolated development comparison bridge; completely absent from default production build.",
        },
        ParityEntry {
            area: "Mobile device emulators (iOS/Android)",
            upstream_source: "apps/server/src/device*",
            disposition: ParityDisposition::NotApplicable,
            native_route: "none",
            owner: "none",
            notes: "Explicitly out of Layer 1 scope per SPEC-PLATINUM-DESKTOP-1.0 section 1.3.",
        },
        ParityEntry {
            area: "Hosted T3 relay & commercial cloud services",
            upstream_source: "infra/",
            disposition: ParityDisposition::NotApplicable,
            native_route: "none",
            owner: "Theorem deployment",
            notes: "Production uses Theorem infrastructure; T3 commercial configuration is excluded (PTD-002, PTD-015).",
        },
        ParityEntry {
            area: "Embedded browser / Ladybird composition",
            upstream_source: "apps/web/src/components/Preview*",
            disposition: ParityDisposition::Later,
            native_route: "reserved Layer 3 panel seam",
            owner: "Ladybird frontend bridge (N6)",
            notes: "Deferred to Layer 3; Layer 1 runs completely browser-free.",
        },
        ParityEntry {
            area: "Unity game engine scenes & native objects",
            upstream_source: "none (Theorem Layer 2)",
            disposition: ParityDisposition::Later,
            native_route: "reserved Layer 2 panel seam",
            owner: "Theorem native runtime / Unity Player (N5)",
            notes: "Deferred to Layer 2; unknown panel descriptors already preserve future unity.scene.* placements.",
        },
    ]
}

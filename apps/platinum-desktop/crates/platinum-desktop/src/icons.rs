//! Semantic application icon facade decoupling UI controls from vendor icon filenames
//! (`P3-01 #5`).
//!
//! Widgets request semantic [`AppIcon`] roles instead of hardcoding Lucide filenames.
//! [`IconRegistry`] resolves each role cleanly through an optional user-supplied
//! Streamline / Flaticon SVG pack directory (preserving attribution metadata) and
//! falls back deterministically to the coherent built-in Lucide vector set until a
//! commercial asset pack is installed.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use serde::{Deserialize, Serialize};

/// Semantic UI icon role across the Platinum Desktop workbench.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppIcon {
    Sidebar,
    Commands,
    Files,
    Terminal,
    Review,
    Devices,
    Settings,
    Home,
    NewThread,
    ThemeLight,
    ThemeDark,
    Notifications,
    Expand,
    Collapse,
    Refresh,
    Close,
    Back,
    Search,
    Send,
    Stop,
    Queue,
    Attach,
    Microphone,
    Folder,
    FolderOpen,
    FileCode,
    FileText,
    FileImage,
    FileGeneric,
    GitBranch,
    Pin,
    Archive,
    Check,
    Plus,
    Minus,
    FitView,
    ListView,
    MapView,
    Shield,
    Sparkles,
    ChevronDown,
    ChevronRight,
    Copy,
    Trash,
    ExternalLink,
    Alert,
    Info,
    Laptop,
    Server,
    Cloud,
    Database,
    Box,
    Link,
    Keyboard,
    Workbench,
    History,
}

impl AppIcon {
    /// Stable role identifier used inside external icon pack manifests.
    pub const fn role_key(self) -> &'static str {
        match self {
            Self::Sidebar => "sidebar",
            Self::Commands => "commands",
            Self::Files => "files",
            Self::Terminal => "terminal",
            Self::Review => "review",
            Self::Devices => "devices",
            Self::Settings => "settings",
            Self::Home => "home",
            Self::NewThread => "new_thread",
            Self::ThemeLight => "theme_light",
            Self::ThemeDark => "theme_dark",
            Self::Notifications => "notifications",
            Self::Expand => "expand",
            Self::Collapse => "collapse",
            Self::Refresh => "refresh",
            Self::Close => "close",
            Self::Back => "back",
            Self::Search => "search",
            Self::Send => "send",
            Self::Stop => "stop",
            Self::Queue => "queue",
            Self::Attach => "attach",
            Self::Microphone => "microphone",
            Self::Folder => "folder",
            Self::FolderOpen => "folder_open",
            Self::FileCode => "file_code",
            Self::FileText => "file_text",
            Self::FileImage => "file_image",
            Self::FileGeneric => "file_generic",
            Self::GitBranch => "git_branch",
            Self::Pin => "pin",
            Self::Archive => "archive",
            Self::Check => "check",
            Self::Plus => "plus",
            Self::Minus => "minus",
            Self::FitView => "fit_view",
            Self::ListView => "list_view",
            Self::MapView => "map_view",
            Self::Shield => "shield",
            Self::Sparkles => "sparkles",
            Self::ChevronDown => "chevron_down",
            Self::ChevronRight => "chevron_right",
            Self::Copy => "copy",
            Self::Trash => "trash",
            Self::ExternalLink => "external_link",
            Self::Alert => "alert",
            Self::Info => "info",
            Self::Laptop => "laptop",
            Self::Server => "server",
            Self::Cloud => "cloud",
            Self::Database => "database",
            Self::Box => "box",
            Self::Link => "link",
            Self::Keyboard => "keyboard",
            Self::Workbench => "workbench",
            Self::History => "history",
        }
    }

    /// Coherent Lucide fallback icon bundled in `gpui_kit::assets::AllAssets`.
    pub const fn fallback_lucide(self) -> IconName {
        match self {
            Self::Sidebar => IconName::PanelLeft,
            Self::Commands => IconName::Search,
            Self::Files => IconName::FolderTree,
            Self::Terminal => IconName::SquareTerminal,
            Self::Review => IconName::FileDiff,
            Self::Devices => IconName::Network,
            Self::Settings => IconName::Settings,
            Self::Home => IconName::House,
            Self::NewThread => IconName::Plus,
            Self::ThemeLight => IconName::Sun,
            Self::ThemeDark => IconName::Moon,
            Self::Notifications => IconName::Bell,
            Self::Expand => IconName::Maximize2,
            Self::Collapse => IconName::Minimize2,
            Self::Refresh => IconName::RefreshCw,
            Self::Close => IconName::X,
            Self::Back => IconName::ArrowLeft,
            Self::Search => IconName::Search,
            Self::Send => IconName::ArrowUp,
            Self::Stop => IconName::Square,
            Self::Queue => IconName::ListPlus,
            Self::Attach => IconName::Paperclip,
            Self::Microphone => IconName::Mic,
            Self::Folder => IconName::Folder,
            Self::FolderOpen => IconName::FolderOpen,
            Self::FileCode => IconName::FileCode,
            Self::FileText => IconName::FileText,
            Self::FileImage => IconName::Image,
            Self::FileGeneric => IconName::File,
            Self::GitBranch => IconName::GitBranch,
            Self::Pin => IconName::Pin,
            Self::Archive => IconName::Archive,
            Self::Check => IconName::Check,
            Self::Plus => IconName::Plus,
            Self::Minus => IconName::Minus,
            Self::FitView => IconName::Scan,
            Self::ListView => IconName::List,
            Self::MapView => IconName::Network,
            Self::Shield => IconName::ShieldCheck,
            Self::Sparkles => IconName::Sparkles,
            Self::ChevronDown => IconName::ChevronDown,
            Self::ChevronRight => IconName::ChevronRight,
            Self::Copy => IconName::Copy,
            Self::Trash => IconName::Trash,
            Self::ExternalLink => IconName::ExternalLink,
            Self::Alert => IconName::TriangleAlert,
            Self::Info => IconName::Info,
            Self::Laptop => IconName::Laptop,
            Self::Server => IconName::Server,
            Self::Cloud => IconName::Cloud,
            Self::Database => IconName::Database,
            Self::Box => IconName::Box,
            Self::Link => IconName::Link2,
            Self::Keyboard => IconName::Keyboard,
            Self::Workbench => IconName::Box,
            Self::History => IconName::RefreshCw,
        }
    }
}

/// Optional user-supplied icon pack manifest (e.g. Streamline or Flaticon SVG set).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IconPackManifest {
    pub pack_id: String,
    pub family: String,
    pub version: String,
    pub license: String,
    pub attribution: String,
    /// Map from [`AppIcon::role_key`] -> relative SVG filename inside pack directory.
    #[serde(default)]
    pub roles: BTreeMap<String, String>,
}

/// Resolves [`AppIcon`] roles using an installed asset pack or the Lucide fallback.
#[derive(Debug, Clone)]
pub struct IconRegistry {
    pack_dir: Option<PathBuf>,
    manifest: Option<IconPackManifest>,
}

impl Default for IconRegistry {
    fn default() -> Self {
        Self::lucide_default()
    }
}

impl IconRegistry {
    pub fn lucide_default() -> Self {
        Self {
            pack_dir: None,
            manifest: None,
        }
    }

    /// Load an optional user-supplied icon pack from `pack_dir/manifest.json`.
    /// Missing or invalid packs cleanly fall back to Lucide without blocking startup.
    pub fn load_from_dir(pack_dir: impl AsRef<Path>) -> Self {
        let dir = pack_dir.as_ref().to_path_buf();
        let manifest_path = dir.join("manifest.json");
        let manifest = std::fs::read(&manifest_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<IconPackManifest>(&bytes).ok());
        if manifest.is_some() {
            Self {
                pack_dir: Some(dir),
                manifest,
            }
        } else {
            Self {
                pack_dir: Some(dir),
                manifest: None,
            }
        }
    }

    pub fn active_family_label(&self) -> String {
        match &self.manifest {
            Some(m) => format!("{} ({})", m.family, m.version),
            None => "Lucide (built-in fallback)".to_string(),
        }
    }

    pub fn attribution(&self) -> &str {
        self.manifest
            .as_ref()
            .map(|m| m.attribution.as_str())
            .unwrap_or("Lucide Icons (ISC License)")
    }

    pub fn pack_dir(&self) -> Option<&Path> {
        self.pack_dir.as_deref()
    }

    /// Resolve a custom SVG file path if supplied by the active icon pack.
    pub fn custom_svg_path(&self, role: AppIcon) -> Option<PathBuf> {
        let dir = self.pack_dir.as_ref()?;
        let manifest = self.manifest.as_ref()?;
        let rel = manifest.roles.get(role.role_key())?;
        if rel.contains("..") || Path::new(rel).is_absolute() {
            return None;
        }
        let candidate = dir.join(rel);
        candidate.is_file().then_some(candidate)
    }

    /// Resolve the GPUI Kit [`IconName`] for a role (falling back cleanly to Lucide).
    pub const fn icon_name(&self, role: AppIcon) -> IconName {
        role.fallback_lucide()
    }

    /// Build a GPUI Kit [`Icon`] for `role`.
    pub fn icon(&self, role: AppIcon) -> Icon {
        Icon::new(self.icon_name(role))
    }
}

/// Convenience helper for widgets that render via the active semantic role.
pub fn app_icon(role: AppIcon) -> Icon {
    Icon::new(role.fallback_lucide())
}

/// Convenience helper for `Button::icon(...)` taking a semantic role.
pub const fn app_icon_name(role: AppIcon) -> IconName {
    role.fallback_lucide()
}

/// Choose a semantic file icon from a filename or extension.
pub fn icon_for_filename(name: &str) -> AppIcon {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".gif")
        || lower.ends_with(".webp")
        || lower.ends_with(".svg")
    {
        AppIcon::FileImage
    } else if lower.ends_with(".rs")
        || lower.ends_with(".ts")
        || lower.ends_with(".tsx")
        || lower.ends_with(".js")
        || lower.ends_with(".py")
        || lower.ends_with(".toml")
        || lower.ends_with(".json")
        || lower.ends_with(".yaml")
        || lower.ends_with(".yml")
        || lower.ends_with(".sh")
        || lower.ends_with(".sql")
    {
        AppIcon::FileCode
    } else if lower.ends_with(".md")
        || lower.ends_with(".txt")
        || lower.ends_with(".log")
        || lower.ends_with(".csv")
    {
        AppIcon::FileText
    } else {
        AppIcon::FileGeneric
    }
}

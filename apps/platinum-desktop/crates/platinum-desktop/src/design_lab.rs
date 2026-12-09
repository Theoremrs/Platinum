//! The Design Lab (SPEC-THEOREM-DESIGN-LAB-1.0 section 6; `DL-007` to `DL-012`).
//!
//! One candidate recipe, held by a [`DesignEditor`], is edited four ways that all share
//! it: guided controls (Make), the graph editor (Graph), direct manipulation of the
//! composer specimen's corner and light handles, and inference from a screenshot
//! (Understand). Every edit is applied to a copy and resolved first; only an edit that
//! resolves is accepted and staged through [`DesktopController::stage_design`]. A refused
//! edit changes nothing and says why.
//!
//! Specimens paint the candidate's resolved values directly through
//! [`crate::design_paint`] (the documented data-color exception), so the default specimen
//! scope never touches the running workbench. The Lab's own chrome keeps the committed kit
//! theme, so a broken candidate never breaks the controls that undo, discard or restore it
//! (`DL-AT-14`).

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::ContentMask;
use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::base::TestTextExt as _;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, StyledExt as _,
    h_flex, v_flex,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, AsyncApp, Background, Bounds, ClickEvent, Context,
    DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, Hsla, InteractiveElement as _,
    IntoElement, KeyBinding, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ParentElement as _, PathPromptOptions, Pixels, Point, Render, Role as AxRole, SharedString,
    StatefulInteractiveElement as _, Styled, Subscription, Window, actions, canvas, div, img,
    linear_color_stop, linear_gradient, point, prelude::FluentBuilder as _, px, rems, size,
};
use platinum_core::appearance::DensityTier;
use platinum_core::design::{
    ActivationAuthority, ApplyReceipt, AuthorizedDesign, DesignRefusal, PreviewScope,
    corner_radius, dl, resolve_recipe,
};
use platinum_core::design_capture::{
    CaptureRect, CaptureSize, MAX_CAPTURE_BYTES, check_file_size, crop_png, probe_png,
};
use platinum_core::design_editor::{
    DesignEditor, RoleComposition, compose_role, number_param, param_range, pattern_from_role,
    set_number, text_param,
};
use platinum_core::design_infer::{LocalInference, infer_capture};
use platinum_theorem::pattern_language::{
    CallReceipt, Capture, ClaimCounts, ClaimStatus, Comparison, ComposedPattern, DesignRun,
    ImportedEvidence, Outcome, PatternLanguageClient, PatternLanguageError, PatternRef,
    PreviewStatus, ProgramTarget, PublishedRevision, ReceiptReading, StagedPreview,
    ValidationReport, WORKBENCH_SCOPE,
};

use dl::graph::{Node, ParamKind, ParamValue, Unit, operator};
use dl::infer::{InferOptions, Origin};
use dl::motion::{Drag, MotionPreference, Spring, SpringSpec};
use dl::palette::{ColorOrigin, ColorRole, PaletteDiagnostic, Pin, ResolvedScheme, Scheme};
use dl::pattern::{CompositionDiagnostic, Pattern};
use dl::recipe::{Edit, Scope, Slot, SlotOrigin};
use dl::{Limits, Recipe, ResolveOptions, ResolvedDesign, Role};

use crate::controller::{ActiveSurface, DesktopController, PatternLanguageDestination};
use crate::design_paint;

/// A Lab choice, painted selected and announced as a pressed toggle. The kit's
/// `Selectable::selected` only paints; its button group adds `toggled` so assistive
/// technology hears which segment is on, and every Lab choice does the same.
trait Choice {
    fn chosen(self, on: bool) -> Self;
}

impl Choice for Button {
    fn chosen(self, on: bool) -> Self {
        self.selected(on).toggled(on)
    }
}

#[cfg(target_os = "macos")]
mod gpu_bench;
#[cfg(target_os = "macos")]
pub use gpu_bench::GpuSpecimen;

actions!(
    design_lab,
    [
        Undo,
        Redo,
        Close,
        StepUp,
        StepDown,
        StepUpLarge,
        StepDownLarge
    ]
);

/// Key context of the Lab surface.
pub const LAB_CONTEXT: &str = "DesignLab";
/// Key context of a focused direct-manipulation handle.
pub const HANDLE_CONTEXT: &str = "DesignLabHandle";
/// Composer specimen size at the wide and narrow conditions, in logical pixels.
pub const COMPOSER_WIDE: (f32, f32) = (460.0, 132.0);
pub const COMPOSER_NARROW: (f32, f32) = (296.0, 132.0);
/// Stage width at the wide and narrow conditions.
pub const STAGE_WIDE: f32 = 540.0;
pub const STAGE_NARROW: f32 = 344.0;
/// Narrowest the mode's panel gets beside the stage, in rems; below it, the panel wraps
/// under the stage. Chosen so a 1440-wide window at the default 14 px text, with the
/// library and inspector open, keeps the panel (287 px) beside the wide stage.
pub const MODE_PANEL_MIN_REMS: f32 = 20.5;
/// The library and inspector widths and the window width below which the library hides,
/// in rems, so the panes keep their proportion to the interface text (the window's rem is
/// the theme's font size): 231, 311.5 and 1179.5 px at the default 14 px.
const LIBRARY_WIDTH_REMS: f32 = 16.5;
const INSPECTOR_WIDTH_REMS: f32 = 22.25;
const COMPACT_BELOW_REMS: f32 = 84.25;
/// A result card's role specimens (`DL-011`), small enough that three fit across a card in
/// the narrowest mode panel.
pub const RESULT_SPECIMEN: (f32, f32) = (64.0, 32.0);
/// Visible handle diameter and its deliberately larger pointer target (`DL-AT-05`).
pub const HANDLE_VISUAL: f32 = 10.0;
pub const HANDLE_TARGET: f32 = 24.0;
/// Light dial diameter.
pub const DIAL: f32 = 72.0;
/// Motion specimen track length and puck size.
pub const TRACK: f32 = 240.0;
pub const PUCK: f32 = 28.0;
/// Fastest release speed handed to the motion specimen's spring, in points per second.
pub const MAX_THROW: f64 = 3000.0;

/// Bind the Lab's keys. They carry no Platinum keymap metadata, so reloading the
/// user's keymap keeps them.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-z", Undo, Some(LAB_CONTEXT)),
        KeyBinding::new("shift-cmd-z", Redo, Some(LAB_CONTEXT)),
        KeyBinding::new("escape", Close, Some(LAB_CONTEXT)),
        KeyBinding::new("up", StepUp, Some(HANDLE_CONTEXT)),
        KeyBinding::new("right", StepUp, Some(HANDLE_CONTEXT)),
        KeyBinding::new("down", StepDown, Some(HANDLE_CONTEXT)),
        KeyBinding::new("left", StepDown, Some(HANDLE_CONTEXT)),
        KeyBinding::new("shift-up", StepUpLarge, Some(HANDLE_CONTEXT)),
        KeyBinding::new("shift-right", StepUpLarge, Some(HANDLE_CONTEXT)),
        KeyBinding::new("shift-down", StepDownLarge, Some(HANDLE_CONTEXT)),
        KeyBinding::new("shift-left", StepDownLarge, Some(HANDLE_CONTEXT)),
    ]);
}

/// Which editor the center column shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LabMode {
    /// Guided controls for the selected role.
    Make,
    /// Every node and parameter, and the role bindings.
    Graph,
    /// Inference from a screenshot and saving a role as a pattern.
    Understand,
    /// The host-pass specimens: particles, shader skin, SDF material, glass.
    Gpu,
}

/// Conditions the specimens are shown under. They change only the Lab's specimens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Conditions {
    pub dark: bool,
    pub narrow: bool,
    pub reduced_motion: bool,
    pub reduced_transparency: bool,
}

/// What the Lab paints behind the composer specimen, so a material that samples the scene
/// has something to sample: a plain ground shows glass and frost alike, high-contrast
/// stripes or a gradient show blur and refraction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StageBackdrop {
    #[default]
    Plain,
    Stripes,
    Gradient,
}

impl StageBackdrop {
    fn label(self) -> &'static str {
        match self {
            Self::Plain => "Plain",
            Self::Stripes => "Stripes",
            Self::Gradient => "Gradient",
        }
    }
}

/// Stripe period behind the composer, in logical pixels.
const BACKDROP_PERIOD: f32 = 12.0;
/// How far the backdrop reaches past the composer, so its edge and shadow sit on it.
const BACKDROP_MARGIN: f32 = 16.0;
/// Speed of a moving backdrop, in logical pixels per second.
const BACKDROP_SPEED: f32 = 24.0;

struct BackdropState {
    kind: StageBackdrop,
    moving: bool,
    /// Offset of the pattern, in logical pixels.
    phase: f32,
    last_frame: Option<Instant>,
}

/// Paints `kind` across `bounds`: `ink` stripes or ramps over `ground`, offset by `phase`.
fn paint_stage_backdrop(
    kind: StageBackdrop,
    phase: f32,
    bounds: Bounds<Pixels>,
    ink: Hsla,
    ground: Hsla,
    window: &mut Window,
) {
    window.paint_quad(gpui_kit::fill(bounds, ground));
    let (period, mark) = match kind {
        StageBackdrop::Plain => return,
        StageBackdrop::Stripes => (BACKDROP_PERIOD, BACKDROP_PERIOD / 2.0),
        StageBackdrop::Gradient => (BACKDROP_PERIOD * 8.0, BACKDROP_PERIOD * 4.0),
    };
    let left = f32::from(bounds.origin.x);
    let right = left + f32::from(bounds.size.width);
    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        let mut x = left + phase.rem_euclid(period) - period;
        while x < right {
            let band = |start: f32, width: f32| {
                Bounds::new(
                    point(px(start), bounds.origin.y),
                    size(px(width), bounds.size.height),
                )
            };
            match kind {
                StageBackdrop::Stripes => window.paint_quad(gpui_kit::fill(band(x, mark), ink)),
                _ => {
                    // A triangle wave: ink to ground, then back, so no edge is hard.
                    for (start, angle) in [(x, 90.0), (x + mark, 270.0)] {
                        window.paint_quad(gpui_kit::fill(
                            band(start, mark),
                            linear_gradient(
                                angle,
                                linear_color_stop(ink, 0.0),
                                linear_color_stop(ground, 1.0),
                            ),
                        ));
                    }
                }
            }
            x += period;
        }
    });
}

/// A direct-manipulation handle on the composer specimen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handle {
    Corner,
    Light,
}

struct HandleDrag {
    handle: Handle,
    pointer: Point<Pixels>,
    value: f64,
    angle: f64,
    gesture: String,
}

struct Puck {
    x: f64,
    drag: Option<Drag>,
    spring: Option<Spring>,
    last_frame: Option<Instant>,
    epoch: Instant,
}

/// Work that runs off the UI thread: still running, or its outcome.
#[derive(Debug, Clone)]
pub enum Job<T> {
    Running,
    Done(Result<T, String>),
}

/// A capture chosen in Understand.
#[derive(Clone)]
struct LabCapture {
    /// The PNG as read, which the thumbnail also paints. It is analyzed here and never sent
    /// as it is: what leaves this Mac is the selection, re-encoded from its pixels.
    image: Arc<gpui_kit::Image>,
    name: String,
    /// Read from the PNG header before any pixel was decoded.
    size: CaptureSize,
    /// The part analyzed here and sent to Theorem: the whole image until the person drags.
    selection: CaptureRect,
    scale: f64,
    scheme: Scheme,
    role: Role,
}

/// A selection being dragged across the capture thumbnail.
#[derive(Debug, Clone, Copy)]
struct SelectionDrag {
    /// Where the drag began, in capture pixels.
    anchor: (f64, f64),
    /// The selection before the drag, so an unchanged one is not analyzed again.
    before: CaptureRect,
}

/// The pixels the Lab sent to Theorem for a capture and where they came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentCapture {
    /// The selection, in the source capture's pixels.
    pub rect: CaptureRect,
    pub source: CaptureSize,
    /// Content id of the file the selection was cut from. The file itself stays here.
    pub source_id: String,
    /// Content id of the bytes sent.
    pub upload_id: String,
    pub bytes: usize,
}

/// What Pattern Language returned for a capture: what was sent, the evidence it stored with
/// its receipt, and the design run it recorded or why it did not. The evidence and its
/// receipt are kept when inference fails.
#[derive(Debug, Clone)]
pub struct ServiceRun {
    /// The Theorem environment the selection was sent to.
    pub destination: PatternLanguageDestination,
    pub sent: SentCapture,
    pub evidence: ImportedEvidence,
    pub import_receipt: CallReceipt,
    pub inferred: Result<Outcome<DesignRun>, String>,
}

/// The extractor named on evidence the Lab imports.
const EXTRACTOR: &str = concat!("platinum-design-lab/", env!("CARGO_PKG_VERSION"));

/// Crop the capture to its selection here, send only those pixels as evidence, then infer.
/// The crop runs on a blocking thread; a failed inference keeps the evidence and its receipt.
async fn ask_service(
    client: &PatternLanguageClient,
    destination: PatternLanguageDestination,
    capture: &LabCapture,
) -> Result<ServiceRun, String> {
    let (image, rect) = (capture.image.clone(), capture.selection);
    let crop = tokio::task::spawn_blocking(move || crop_png(image.bytes(), rect))
        .await
        .map_err(|err| format!("Cropping the selection stopped: {err}"))?
        .map_err(|refusal| refusal.to_string())?;
    let role = role_label(capture.role).to_lowercase();
    let title = if rect.covers(crop.source) {
        capture.name.clone()
    } else {
        format!(
            "{} (selection {}×{} at {},{} of {}×{})",
            capture.name,
            rect.width,
            rect.height,
            rect.x,
            rect.y,
            crop.source.width,
            crop.source.height
        )
    };
    let imported = client
        .import_capture(&Capture {
            png: &crop.png,
            selection: None,
            view: role.clone(),
            scale: capture.scale,
            scheme: capture.scheme,
            role: Some(capture.role),
            extractor_version: EXTRACTOR.into(),
            title: Some(title),
        })
        .await
        .map_err(describe_service_error)?;
    let inferred = client
        .infer(
            std::slice::from_ref(&imported.result.evidence_id),
            &format!("Design Lab {role}"),
            Some(capture.role),
        )
        .await
        .map_err(describe_service_error);
    Ok(ServiceRun {
        destination,
        sent: SentCapture {
            rect,
            source: crop.source,
            bytes: crop.png.len(),
            source_id: crop.source_id,
            upload_id: crop.upload_id,
        },
        evidence: imported.result,
        import_receipt: imported.receipt,
        inferred,
    })
}

/// A capture file's bytes. Its size is checked before it is opened, and the read stops at
/// the limit, so a file that grows meanwhile is refused too.
fn read_capture_file(path: &Path) -> Result<Vec<u8>, String> {
    let len = std::fs::metadata(path)
        .map_err(|err| err.to_string())?
        .len();
    check_file_size(len).map_err(|refusal| refusal.to_string())?;
    let file = std::fs::File::open(path).map_err(|err| err.to_string())?;
    let mut bytes = Vec::new();
    file.take(MAX_CAPTURE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| err.to_string())?;
    check_file_size(bytes.len() as u64).map_err(|refusal| refusal.to_string())?;
    Ok(bytes)
}

/// The design Theorem's workbench scope selected, as the Lab read it (closeout step 3).
#[derive(Debug, Clone)]
pub struct SharedDesign {
    pub desired: AuthorizedDesign,
    /// This Mac's active revision when the selection was read: the base an apply is
    /// checked against, so a design activated here since then is not silently replaced.
    pub base: Option<String>,
    /// The Theorem environment it was read from.
    pub source: PatternLanguageDestination,
}

/// A pattern Theorem composed from the Lab's parts and where it is saved (`PL-AT-07`).
#[derive(Debug, Clone)]
pub struct ComposedResult {
    pub composed: ComposedPattern,
    /// The Theorem environment it was saved in.
    pub destination: PatternLanguageDestination,
}

/// What Theorem answered for something the Lab sent: the answer, its receipt, where it was
/// sent, and the draft's program when it was sent (`None` when no draft was sent).
#[derive(Debug, Clone)]
pub struct Sent<T> {
    pub result: T,
    pub receipt: CallReceipt,
    pub destination: PatternLanguageDestination,
    pub program_id: Option<String>,
}

/// One slot of the Lab's state that holds what Theorem answered for one operation.
type SentSlot<T> = fn(&mut DesignLabView) -> &mut Option<Job<Sent<T>>>;

/// One size a composed pattern's program is resolved at.
#[derive(Debug, Clone, PartialEq)]
pub struct ReuseSize {
    pub width: f64,
    pub height: f64,
    /// The density tier whose row this is, if it is one.
    pub density: Option<DensityTier>,
}

/// A composed pattern applied to the candidate once and resolved at several sizes: one
/// program, whose corners follow each size's shortest side (`PL-AT-07`).
#[derive(Debug, Clone, PartialEq)]
pub struct Reuse {
    /// The candidate's program with the pattern applied.
    pub program_id: String,
    pub sizes: Vec<ReuseSize>,
    /// Each role the pattern binds, with its corner extent at each size (`None` where its
    /// shape has no corner).
    pub corners: Vec<(Role, Vec<Option<f64>>)>,
}

/// Rows at each density tier's height, then a small control and a square tile: other
/// densities and other aspects.
fn reuse_sizes(row_width: f64) -> Vec<ReuseSize> {
    [
        DensityTier::Compact,
        DensityTier::Standard,
        DensityTier::Comfortable,
    ]
    .into_iter()
    .map(|tier| ReuseSize {
        width: row_width,
        height: f64::from(tier.resolved_density().row_height_px),
        density: Some(tier),
    })
    .chain(
        [(64.0, 24.0), (48.0, 48.0)].map(|(width, height)| ReuseSize {
            width,
            height,
            density: None,
        }),
    )
    .collect()
}

/// Apply `pattern` to `recipe` once and resolve that one program at each size. A recipe
/// that already holds this exact pattern is resolved as it is.
fn reuse_of(recipe: &Recipe, pattern: &Pattern, options: &ResolveOptions) -> Result<Reuse, String> {
    let content_id = pattern.content_id().map_err(|err| err.to_string())?;
    let held = recipe
        .patterns
        .iter()
        .any(|a| a.pattern == pattern.id && a.content_id == content_id);
    let applied = if held {
        recipe.clone()
    } else {
        dl::pattern::apply_patterns(recipe, &[(pattern, BTreeMap::new())], &Limits::default())
            .map_err(|err| err.to_string())?
            .0
    };
    let program_id = applied.program_id().map_err(|err| err.to_string())?;
    let sizes = reuse_sizes(options.default_context.width);
    let mut corners: Vec<(Role, Vec<Option<f64>>)> = pattern
        .applies_to
        .iter()
        .map(|role| (*role, Vec::new()))
        .collect();
    for size in &sizes {
        let mut options = options.clone();
        options.contexts.clear();
        options.default_context.width = size.width;
        options.default_context.height = size.height;
        let design = resolve_recipe(&applied, &options).map_err(|err| err.to_string())?;
        for (role, values) in &mut corners {
            values.push(
                design
                    .roles
                    .get(role)
                    .and_then(|resolved| corner_radius(&resolved.shape)),
            );
        }
    }
    Ok(Reuse {
        program_id,
        sizes,
        corners,
    })
}

/// `a, b and c`.
fn and_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// The reuse readout: which sizes, then each group of roles that resolve alike.
fn reuse_lines(reuse: &Reuse) -> Vec<String> {
    let rows: Vec<&ReuseSize> = reuse.sizes.iter().filter(|s| s.density.is_some()).collect();
    let mut sizes = Vec::new();
    if !rows.is_empty() {
        sizes.push(format!(
            "rows {} px high ({})",
            and_list(
                &rows
                    .iter()
                    .map(|s| format_number(s.height))
                    .collect::<Vec<_>>()
            ),
            rows.iter()
                .filter_map(|s| s.density)
                .map(|tier| format!("{tier:?}"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    for size in reuse.sizes.iter().filter(|s| s.density.is_none()) {
        sizes.push(format!(
            "a {} × {} {}",
            format_number(size.width),
            format_number(size.height),
            if size.width == size.height {
                "tile"
            } else {
                "control"
            }
        ));
    }
    let mut lines = vec![format!("{}:", capitalize(&and_list(&sizes)))];
    let mut groups: Vec<(Vec<String>, &Vec<Option<f64>>)> = Vec::new();
    for (role, values) in &reuse.corners {
        match groups.iter_mut().find(|(_, v)| *v == values) {
            Some((roles, _)) => roles.push(role_label(*role)),
            None => groups.push((vec![role_label(*role)], values)),
        }
    }
    for (roles, values) in groups {
        let text: Vec<String> = values
            .iter()
            .map(|v| v.map_or_else(|| "no".to_string(), format_number))
            .collect();
        let corners = if text.windows(2).all(|w| w[0] == w[1]) {
            match values.first().copied().flatten() {
                Some(_) => format!("{} px corners at every size", text[0]),
                None => "no corners".to_string(),
            }
        } else {
            format!("{} px corners", and_list(&text))
        };
        lines.push(format!("{}: {corners}.", roles.join(", ")));
    }
    lines
}

/// A Theorem call running on the IO runtime, whose answer the Lab collects on the UI thread.
struct IoCall<T>(std::sync::mpsc::Receiver<Result<T, String>>);

/// Start `work` on the IO runtime now.
fn spawn_io<T: Send + 'static>(
    runtime: &tokio::runtime::Handle,
    work: impl Future<Output = Result<T, String>> + Send + 'static,
) -> IoCall<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    runtime.spawn(async move {
        let _ = tx.send(work.await);
    });
    IoCall(rx)
}

impl<T> IoCall<T> {
    /// Wait for the answer the way the controller waits for its calls: a UI timer polls the
    /// channel, so the IO thread never wakes a UI task itself.
    async fn answer(self, cx: &AsyncApp) -> Result<T, String> {
        loop {
            match self.0.try_recv() {
                Ok(answer) => return answer,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    return Err("The Pattern Language call stopped before it answered.".into());
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    cx.background_executor()
                        .timer(Duration::from_millis(16))
                        .await;
                }
            }
        }
    }
}

/// How the Lab's destination differs from `then`, for a refusal: the destination is the
/// active environment and its connection (see [`PatternLanguageDestination`]).
fn destination_change(
    then: &PatternLanguageDestination,
    now: Option<&PatternLanguageDestination>,
) -> String {
    match now {
        None => "no Theorem environment is connected now".to_string(),
        Some(now) if now.environment_id == then.environment_id => {
            format!("\"{}\" has been connected again since", now.label)
        }
        Some(now) => format!("the Lab now sends to \"{}\"", now.label),
    }
}

/// Read the workbench scope's selection and the program its revision holds. The program
/// is checked against the selection by the appearance store, not here.
async fn read_shared(client: &PatternLanguageClient) -> Result<AuthorizedDesign, String> {
    let scope = client
        .scope_state(WORKBENCH_SCOPE)
        .await
        .map_err(describe_service_error)?
        .result;
    let selection = scope
        .selection
        .ok_or_else(|| "Theorem has no design selected for the workbench.".to_string())?;
    let revision_id = selection.revision_id.ok_or_else(|| {
        "Theorem cleared the workbench selection; it names no revision.".to_string()
    })?;
    let program_id = selection.program_id.ok_or_else(|| {
        format!("Theorem's workbench selection names revision {revision_id} without its program.")
    })?;
    let program = client
        .revision_program(&revision_id)
        .await
        .map_err(describe_service_error)?
        .result;
    Ok(AuthorizedDesign {
        scope: selection.scope,
        revision_id,
        program_id,
        receipt_id: selection.receipt_id,
        approved_by: selection.approved_by,
        recipe: program.recipe,
    })
}

/// The workbench revision a draft is compared or previewed against: `seen`, the one the
/// person last read, or else Theorem's selection now. `None`: no revision is selected.
async fn workbench_revision(
    client: &PatternLanguageClient,
    seen: Option<String>,
) -> Result<Option<String>, String> {
    if seen.is_some() {
        return Ok(seen);
    }
    Ok(client
        .scope_state(WORKBENCH_SCOPE)
        .await
        .map_err(describe_service_error)?
        .result
        .selection
        .and_then(|selection| selection.revision_id))
}

fn describe_service_error(err: PatternLanguageError) -> String {
    match err {
        PatternLanguageError::Refused {
            operation,
            code,
            message,
            remedy,
        } => match remedy {
            Some(remedy) => format!("{operation} was refused ({code}): {message} {remedy}"),
            None => format!("{operation} was refused ({code}): {message}"),
        },
        other => other.to_string(),
    }
}

#[derive(Clone, Debug)]
enum Notice {
    Info(String),
    Refused(String),
    /// Activation found a different active design than the one the Lab started from.
    Stale {
        current: Option<String>,
    },
}

/// Kit theme colors and radius tiers the Lab chrome uses, copied once per frame.
#[derive(Clone, Copy)]
struct Chrome {
    foreground: Hsla,
    muted: Hsla,
    border: Hsla,
    background: Hsla,
    secondary: Hsla,
    primary: Hsla,
    ring: Hsla,
    /// Controls, rows and cards.
    radius: Pixels,
    /// The specimen stage, the Lab's largest container.
    radius_lg: Pixels,
}

/// The Design Lab surface.
pub struct DesignLabView {
    controller: Entity<DesktopController>,
    focus_handle: FocusHandle,
    corner_focus: FocusHandle,
    light_focus: FocusHandle,
    puck_focus: FocusHandle,
    editor: DesignEditor,
    resolved: Result<ResolvedDesign, DesignRefusal>,
    /// The store's resolve options at the last resolve: what the host can draw
    /// and its reduced-transparency setting. A change re-resolves the specimens.
    host_options: ResolveOptions,
    program_id: Option<String>,
    /// The active revision this editing session is based on (`None`: built-in theme).
    base_seen: Option<String>,
    selected_role: Role,
    selected_param: Option<(String, String)>,
    mode: LabMode,
    conditions: Conditions,
    inspector_open: bool,
    library_open: bool,
    notice: Option<Notice>,
    handle_drag: Option<HandleDrag>,
    drag_serial: u64,
    composer_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    dial_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    puck: Puck,
    backdrop: BackdropState,
    /// The window's glass environment at the last render, for the per-role status.
    glass_environment: Option<crate::gpu::glass::GlassEnvironment>,
    specimen_row: usize,
    pointer_roles: Vec<Role>,
    infer_scale: f64,
    /// The capture last chosen in Understand, kept so Pattern Language can be asked about it.
    capture: Option<LabCapture>,
    /// Where the capture thumbnail was painted, to map a drag to capture pixels.
    capture_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    selection_drag: Option<SelectionDrag>,
    /// The Lab's own inference for that capture.
    inference: Option<Job<LocalInference>>,
    /// Pattern Language's run for that capture (`PL-001`).
    service: Option<Job<ServiceRun>>,
    /// Bumped per capture and per selection, so a result for an earlier one is dropped.
    capture_serial: u64,
    /// The workbench scope's design read from Theorem.
    shared: Option<Job<SharedDesign>>,
    /// The last apply of that design: its receipt, or why the store refused it.
    shared_applied: Option<Result<ApplyReceipt, String>>,
    /// That design's activation receipt as last read back from Theorem.
    shared_receipt: Option<Job<Sent<ReceiptReading>>>,
    /// The draft as Theorem last checked it (`validate`).
    checked: Option<Job<Sent<ValidationReport>>>,
    /// The draft against the workbench's revision (`compare`).
    compared: Option<Job<Sent<Comparison>>>,
    /// The draft's last preview in Theorem, open or closed (`preview`, `cancel_preview`).
    staged: Option<Job<Sent<StagedPreview>>>,
    /// Whether the next preview asks for the whole workbench. The specimen is the default;
    /// the workbench is never implied.
    stage_workbench: bool,
    /// The draft as last published to Theorem (`publish`).
    published: Option<Job<Sent<PublishedRevision>>>,
    /// The patterns chosen for a new composition, in the order they apply (`PL-006`).
    compose_parts: Vec<Pattern>,
    compose_name: Entity<InputState>,
    /// The last composition Theorem saved, or why it did not (`PL-AT-07`).
    composed: Option<Job<ComposedResult>>,
    /// That composition applied to the candidate and resolved at each reuse size. Cleared
    /// with the previews, and when a new composition starts.
    composed_reuse: RefCell<Option<Rc<Result<Reuse, String>>>>,
    /// Each result card's resolved previews, by card id (`DL-011`). Cleared whenever the
    /// design or the conditions change (`refresh`), so a moving backdrop, which renders
    /// every frame, does not resolve them again.
    previews: RefCell<HashMap<SharedString, Rc<ResultPreview>>>,
    name_input: Entity<InputState>,
    canvas_input: Entity<InputState>,
    accent_input: Entity<InputState>,
    value_input: Entity<InputState>,
    composer_input: Entity<InputState>,
    search_input: Entity<InputState>,
    /// Whether the Lab was the workbench's surface at the last controller change.
    was_open: bool,
    /// The GPU mode's specimens, built the first time the mode opens.
    #[cfg(target_os = "macos")]
    gpu: Option<gpu_bench::GpuBench>,
    _subscriptions: Vec<Subscription>,
}

impl DesignLabView {
    /// Build the Lab. Nothing is staged until the first edit or scope change.
    pub fn new(
        controller: Entity<DesktopController>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (editor, base_seen) = editor_from_store(&controller, cx);
        let name = editor.name().to_string();
        let name_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Design name")
                .default_value(name)
        });
        let canvas_input = cx.new(|cx| InputState::new(window, cx).placeholder("#f5f2eb"));
        let accent_input = cx.new(|cx| InputState::new(window, cx).placeholder("#7b3a2c"));
        let value_input = cx.new(|cx| InputState::new(window, cx).placeholder("Value"));
        let composer_input = cx.new(|cx| InputState::new(window, cx).placeholder("Message"));
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        let compose_name = cx.new(|cx| InputState::new(window, cx).placeholder("New pattern name"));

        let subscriptions = vec![
            cx.observe_in(&controller, window, |this, _, window, cx| {
                this.follow_store(window, cx);
            }),
            cx.subscribe_in(
                &name_input,
                window,
                |this, state, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.editor.set_name(state.read(cx).value().to_string());
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &canvas_input,
                window,
                |this, state, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        let value = state.read(cx).value().trim().to_string();
                        this.set_palette_text("canvas", &value, window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &accent_input,
                window,
                |this, state, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        let value = state.read(cx).value().trim().to_string();
                        this.set_palette_text("accent", &value, window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &value_input,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        this.apply_value_input(window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &compose_name,
                window,
                |this, _, event: &InputEvent, _, cx| match event {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { .. } => this.compose_patterns(cx),
                    _ => {}
                },
            ),
        ];

        let mut this = Self {
            controller,
            focus_handle: cx.focus_handle(),
            corner_focus: cx.focus_handle(),
            light_focus: cx.focus_handle(),
            puck_focus: cx.focus_handle(),
            editor,
            resolved: Err(DesignRefusal::Invalid("not resolved yet".into())),
            host_options: ResolveOptions::default(),
            program_id: None,
            base_seen,
            selected_role: Role::Composer,
            selected_param: None,
            mode: LabMode::Make,
            conditions: Conditions::default(),
            inspector_open: true,
            library_open: false,
            notice: None,
            handle_drag: None,
            drag_serial: 0,
            composer_bounds: Rc::new(Cell::new(None)),
            dial_bounds: Rc::new(Cell::new(None)),
            backdrop: BackdropState {
                kind: StageBackdrop::Plain,
                moving: false,
                phase: 0.0,
                last_frame: None,
            },
            glass_environment: None,
            puck: Puck {
                x: 0.0,
                drag: None,
                spring: None,
                last_frame: None,
                epoch: Instant::now(),
            },
            specimen_row: 0,
            pointer_roles: Vec::new(),
            infer_scale: 1.0,
            capture: None,
            capture_bounds: Rc::new(Cell::new(None)),
            selection_drag: None,
            inference: None,
            service: None,
            capture_serial: 0,
            shared: None,
            shared_applied: None,
            shared_receipt: None,
            checked: None,
            compared: None,
            staged: None,
            stage_workbench: false,
            published: None,
            compose_parts: Vec::new(),
            compose_name,
            composed: None,
            composed_reuse: RefCell::new(None),
            previews: RefCell::new(HashMap::new()),
            name_input,
            canvas_input,
            accent_input,
            value_input,
            composer_input,
            search_input,
            was_open: false,
            #[cfg(target_os = "macos")]
            gpu: None,
            _subscriptions: subscriptions,
        };
        this.conditions.dark = this.controller.read(cx).appearance.active().mode
            == platinum_core::appearance::AppearanceMode::Dark;
        this.refresh(cx);
        this.sync_inputs(window, cx);
        this
    }

    // ---- Read access (mounted tests and agents read the same state the UI shows) ----

    /// The patterns chosen for a new composition, in order.
    pub fn compose_parts(&self) -> &[Pattern] {
        &self.compose_parts
    }

    /// The new pattern's name field.
    pub fn compose_name_input(&self) -> Entity<InputState> {
        self.compose_name.clone()
    }

    /// The last composition, or why it was not made.
    pub fn composed(&self) -> Option<&Job<ComposedResult>> {
        self.composed.as_ref()
    }

    /// The reuse readout the composition card drew at its last render; `None` until it is
    /// drawn after the design or the conditions change.
    pub fn drawn_reuse(&self) -> Option<Result<Reuse, String>> {
        self.composed_reuse.borrow().as_deref().cloned()
    }

    /// The candidate being edited.
    pub fn editor(&self) -> &DesignEditor {
        &self.editor
    }

    /// The candidate resolved under the Lab's conditions, or why it does not resolve.
    pub fn resolved(&self) -> Result<&ResolvedDesign, &DesignRefusal> {
        self.resolved.as_ref()
    }

    /// What the result card `card` drew after Apply and after Replace at its last render
    /// (`DL-011`), each `None` where it drew a refusal or (after Apply) nothing. `None` when
    /// the card has not been drawn since the design or the conditions last changed.
    #[must_use]
    pub fn drawn_preview(
        &self,
        card: &str,
    ) -> Option<(Option<ResolvedDesign>, Option<ResolvedDesign>)> {
        let previews = self.previews.borrow();
        let preview = previews.get(&SharedString::from(card.to_string()))?;
        Some((
            preview
                .applied
                .as_ref()
                .and_then(|a| a.as_ref().ok())
                .cloned(),
            preview.replaced.as_ref().ok().cloned(),
        ))
    }

    pub fn selected_role(&self) -> Role {
        self.selected_role
    }

    /// The GPU mode's shown specimen, once the mode has been opened.
    #[cfg(target_os = "macos")]
    pub fn gpu_specimen(&self) -> Option<GpuSpecimen> {
        self.gpu.as_ref().map(|bench| bench.specimen())
    }

    /// The GPU mode's SDF recipe editor, once the mode has been opened.
    #[cfg(target_os = "macos")]
    pub fn gpu_sdf_source(&self) -> Option<Entity<gpui_kit::component::input::TextareaState>> {
        self.gpu.as_ref().map(|bench| bench.sdf_source())
    }

    /// The SDF material's installed edit number and the last edit's outcome. Edits
    /// are numbered as they are requested, so a refused edit uses a number too.
    #[cfg(target_os = "macos")]
    pub fn gpu_sdf_status(&self) -> Option<(u64, String)> {
        self.gpu
            .as_ref()
            .map(|bench| (bench.sdf_generation(), bench.sdf_status().to_string()))
    }

    pub fn mode(&self) -> LabMode {
        self.mode
    }

    pub fn conditions(&self) -> Conditions {
        self.conditions
    }

    /// Roles chosen by pointer on the stage, oldest first (`DL-AT-05` hit testing).
    pub fn pointer_roles(&self) -> &[Role] {
        &self.pointer_roles
    }

    /// Motion specimen puck position in logical pixels along its track.
    pub fn puck_position(&self) -> f64 {
        self.puck.x
    }

    /// True when the puck is neither dragged nor animating.
    pub fn puck_at_rest(&self) -> bool {
        self.puck.drag.is_none() && self.puck.spring.is_none()
    }

    /// The notice the Lab shows, if any.
    pub fn notice_text(&self) -> Option<String> {
        self.notice.as_ref().map(|n| match n {
            Notice::Info(text) | Notice::Refused(text) => text.clone(),
            Notice::Stale { current } => stale_text(current.as_deref()),
        })
    }

    /// The accent color field in Make mode (`DL-AT-07` drives it like a person would).
    pub fn accent_input(&self) -> Entity<InputState> {
        self.accent_input.clone()
    }

    /// The graph editor's value field for the selected parameter.
    pub fn graph_value_input(&self) -> Entity<InputState> {
        self.value_input.clone()
    }

    /// The Lab's own inference for the last capture.
    pub fn inference(&self) -> Option<&Job<LocalInference>> {
        self.inference.as_ref()
    }

    /// Pattern Language's run for the last capture.
    pub fn service_run(&self) -> Option<&Job<ServiceRun>> {
        self.service.as_ref()
    }

    /// The workbench scope's design as last read from Theorem.
    pub fn shared_design(&self) -> Option<&Job<SharedDesign>> {
        self.shared.as_ref()
    }

    /// The last apply of the shared design.
    pub fn shared_applied(&self) -> Option<&Result<ApplyReceipt, String>> {
        self.shared_applied.as_ref()
    }

    /// The shared design's activation receipt as last read back.
    pub fn shared_receipt(&self) -> Option<&Job<Sent<ReceiptReading>>> {
        self.shared_receipt.as_ref()
    }

    /// The draft as Theorem last checked it.
    pub fn checked(&self) -> Option<&Job<Sent<ValidationReport>>> {
        self.checked.as_ref()
    }

    /// The draft as last compared with the workbench's revision.
    pub fn compared(&self) -> Option<&Job<Sent<Comparison>>> {
        self.compared.as_ref()
    }

    /// The draft's last preview in Theorem.
    pub fn staged(&self) -> Option<&Job<Sent<StagedPreview>>> {
        self.staged.as_ref()
    }

    /// Whether the next preview asks for the whole workbench.
    pub fn stage_workbench(&self) -> bool {
        self.stage_workbench
    }

    /// The draft as last published.
    pub fn published(&self) -> Option<&Job<Sent<PublishedRevision>>> {
        self.published.as_ref()
    }

    // ---- Store following ----

    /// Follow the store while this session has no edits: a revision activated or
    /// restored elsewhere (Settings, another agent) becomes the new starting point.
    fn follow_store(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pristine = !self.editor.can_undo() && !self.editor.can_redo();
        let (committed, has_candidate, dark) = {
            let store = &self.controller.read(cx).appearance;
            (
                store.committed_design().and_then(|d| d.revision.clone()),
                store.design_candidate().is_some(),
                store.active().mode == platinum_core::appearance::AppearanceMode::Dark,
            )
        };
        let _ = dark;
        // Every route that opens the Lab (command palette, Settings, menu, key) lands with
        // the Lab focused, so its keys work at once.
        let open = self.controller.read(cx).active_surface == ActiveSurface::DesignLab;
        if open && !self.was_open && !self.focus_handle.contains_focused(window, cx) {
            window.focus(&self.focus_handle, cx);
        }
        self.was_open = open;
        if pristine && !has_candidate && committed.as_deref() != self.editor.parent() {
            let (editor, base) = editor_from_store(&self.controller, cx);
            self.editor = editor;
            self.base_seen = base;
            self.refresh(cx);
            self.sync_inputs(window, cx);
        } else if self.controller.read(cx).appearance.design_options() != &self.host_options {
            // The host gained or lost a capability (glass `backdrop`) or changed its
            // reduced-transparency setting: the same recipe resolves differently.
            self.refresh(cx);
        }
        cx.notify();
    }

    fn refresh(&mut self, cx: &App) {
        self.host_options = self.controller.read(cx).appearance.design_options().clone();
        let options = self.specimen_options(cx);
        self.resolved = resolve_recipe(self.editor.recipe(), &options);
        self.program_id = self.editor.recipe().program_id().ok();
        self.previews.get_mut().clear();
        self.composed_reuse.get_mut().take();
    }

    /// The store's options plus the Lab's conditions. Reduced transparency here is the
    /// specimen condition; the workbench keeps the system setting.
    fn specimen_options(&self, cx: &App) -> ResolveOptions {
        let mut options = self.controller.read(cx).appearance.design_options().clone();
        options.reduced_transparency |= self.conditions.reduced_transparency;
        let (w, h) = self.composer_size();
        let mut context = options
            .contexts
            .get(&Role::Composer)
            .cloned()
            .unwrap_or(options.default_context);
        context.width = f64::from(w);
        context.height = f64::from(h);
        options.contexts.insert(Role::Composer, context);
        options
    }

    fn composer_size(&self) -> (f32, f32) {
        if self.conditions.narrow {
            COMPOSER_NARROW
        } else {
            COMPOSER_WIDE
        }
    }

    fn scheme(&self) -> Scheme {
        if self.conditions.dark {
            Scheme::Dark
        } else {
            Scheme::Light
        }
    }

    fn scope(&self, cx: &App) -> PreviewScope {
        self.controller
            .read(cx)
            .appearance
            .design_candidate()
            .map(|c| c.scope)
            .unwrap_or_default()
    }

    /// The published revision whose program equals the candidate, if any.
    fn saved_revision(&self, cx: &App) -> Option<String> {
        let parent = self.editor.parent()?;
        let library = self.controller.read(cx).appearance.design_library();
        let revision = library.revision(parent)?;
        (Some(&revision.program_id) == self.program_id.as_ref()).then(|| parent.to_string())
    }

    fn sync_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let recipe = self.editor.recipe();
        let palette = recipe.palette.clone();
        let canvas = text_param(recipe, &palette, "canvas")
            .unwrap_or_default()
            .to_string();
        let accent = text_param(recipe, &palette, "accent")
            .unwrap_or_default()
            .to_string();
        let name = self.editor.name().to_string();
        for (state, value) in [
            (&self.canvas_input, canvas),
            (&self.accent_input, accent),
            (&self.name_input, name),
        ] {
            if state.read(cx).value().as_ref() != value.as_str() {
                state.update(cx, |s, cx| s.set_value(value, window, cx));
            }
        }
        if let Some((node, param)) = self.selected_param.clone() {
            let value = self
                .editor
                .recipe()
                .graph
                .get(&node)
                .and_then(|n| n.params.get(&param))
                .map(editable_value)
                .or_else(|| number_param(self.editor.recipe(), &node, &param).map(format_number))
                .unwrap_or_default();
            if self.value_input.read(cx).value().as_ref() != value.as_str() {
                self.value_input
                    .update(cx, |s, cx| s.set_value(value, window, cx));
            }
        }
    }

    // ---- Editing ----

    /// Apply one edit: on a copy first, then resolve, then accept and stage. A refusal
    /// leaves the candidate, the staged preview and the specimens as they were.
    fn edit(
        &mut self,
        edit: Edit,
        gesture: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let next = match self.editor.recipe().apply(&edit, &Limits::default()) {
            Ok(next) => next,
            Err(err) => {
                self.refuse(DesignRefusal::Invalid(err.to_string()), cx);
                return false;
            }
        };
        if let Err(refusal) = resolve_recipe(&next, &self.specimen_options(cx)) {
            self.refuse(refusal, cx);
            return false;
        }
        let applied = match gesture {
            Some(gesture) => self.editor.apply_in_gesture(gesture, &edit).map(|_| ()),
            None => self.editor.apply(&edit).map(|_| ()),
        };
        if let Err(refusal) = applied {
            self.refuse(refusal, cx);
            return false;
        }
        self.changed(window, cx);
        true
    }

    /// Replace the whole candidate as one undo step (a starter, a pattern, an inference).
    fn replace_recipe(
        &mut self,
        recipe: Recipe,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Err(refusal) = resolve_recipe(&recipe, &self.specimen_options(cx)) {
            self.refuse(refusal, cx);
            return false;
        }
        if let Err(refusal) = self.editor.replace(recipe) {
            self.refuse(refusal, cx);
            return false;
        }
        self.changed(window, cx);
        true
    }

    fn changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.notice, Some(Notice::Stale { .. })) {
            self.notice = None;
        }
        self.refresh(cx);
        let scope = self.scope(cx);
        self.stage(scope, window, cx);
        self.sync_inputs(window, cx);
        cx.notify();
    }

    fn stage(&mut self, scope: PreviewScope, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.editor.name().to_string();
        let recipe = self.editor.recipe().clone();
        let result = self.controller.update(cx, |ctrl, cx| {
            ctrl.stage_design(&name, recipe, scope, Some(window), cx)
        });
        if let Err(refusal) = result {
            self.refuse(refusal, cx);
        }
    }

    fn refuse(&mut self, refusal: DesignRefusal, cx: &mut Context<Self>) {
        self.notice = Some(Notice::Refused(refusal.to_string()));
        cx.notify();
    }

    fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor.undo() {
            self.changed(window, cx);
        }
    }

    fn redo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor.redo() {
            self.changed(window, cx);
        }
    }

    fn set_scope(&mut self, scope: PreviewScope, window: &mut Window, cx: &mut Context<Self>) {
        self.stage(scope, window, cx);
        cx.notify();
    }

    /// What the Lab paints behind the composer specimen.
    pub fn set_stage_backdrop(&mut self, kind: StageBackdrop, cx: &mut Context<Self>) {
        self.backdrop.kind = kind;
        cx.notify();
    }

    /// Whether the backdrop behind the composer moves. It holds still while the Lab's
    /// reduce motion condition is on.
    pub fn set_backdrop_moving(&mut self, moving: bool, cx: &mut Context<Self>) {
        self.backdrop.moving = moving;
        self.backdrop.last_frame = None;
        cx.notify();
    }

    /// Places the backdrop's pattern at `phase` logical pixels (deterministic frames).
    pub fn set_backdrop_phase(&mut self, phase: f32, cx: &mut Context<Self>) {
        self.backdrop.phase = phase.rem_euclid(BACKDROP_PERIOD * 64.0);
        cx.notify();
    }

    pub fn stage_backdrop(&self) -> (StageBackdrop, bool, f32) {
        (
            self.backdrop.kind,
            self.backdrop.moving,
            self.backdrop.phase,
        )
    }

    fn advance_backdrop(&mut self, window: &mut Window) {
        let b = &mut self.backdrop;
        if !b.moving || b.kind == StageBackdrop::Plain || self.conditions.reduced_motion {
            b.last_frame = None;
            return;
        }
        let now = Instant::now();
        let dt = b
            .last_frame
            .map(|t| (now - t).as_secs_f32())
            .unwrap_or(0.0)
            .min(1.0 / 30.0);
        b.last_frame = Some(now);
        b.phase = (b.phase + dt * BACKDROP_SPEED).rem_euclid(BACKDROP_PERIOD * 64.0);
        window.request_animation_frame();
    }

    fn render_backdrop_choice(&self, chrome: Chrome, cx: &mut Context<Self>) -> AnyElement {
        let current = self.backdrop.kind;
        let choice = |kind: StageBackdrop| {
            Button::new(SharedString::from(format!(
                "design-lab-backdrop-{}",
                kind.label().to_lowercase()
            )))
            .small()
            .ghost()
            .label(kind.label())
            .chosen(current == kind)
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.set_stage_backdrop(kind, cx);
            }))
        };
        let moving = self.backdrop.moving;
        let paused = moving && self.conditions.reduced_motion;
        h_flex()
            .id("design-lab-backdrop")
            .flex_wrap()
            .items_center()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .text_color(chrome.muted)
                    .child("Behind the composer"),
            )
            .child(choice(StageBackdrop::Plain))
            .child(choice(StageBackdrop::Stripes))
            .child(choice(StageBackdrop::Gradient))
            .child(
                Button::new("design-lab-backdrop-move")
                    .small()
                    .ghost()
                    .label("Move")
                    .chosen(moving)
                    .disabled(current == StageBackdrop::Plain)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.set_backdrop_moving(!moving, cx);
                    })),
            )
            .when(paused, |el| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(chrome.muted)
                        .child("Held still while reduce motion is on"),
                )
            })
            .into_any_element()
    }

    fn set_conditions(&mut self, conditions: Conditions, cx: &mut Context<Self>) {
        self.conditions = conditions;
        if conditions.reduced_motion
            && let Some(spring) = self.puck.spring.take()
        {
            self.puck.x = spring.target;
        }
        self.refresh(cx);
        cx.notify();
    }

    /// Drop the candidate and its preview, and start again from the committed design.
    fn discard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.controller
            .update(cx, |ctrl, cx| ctrl.cancel_design_preview(Some(window), cx));
        let (editor, base) = editor_from_store(&self.controller, cx);
        self.editor = editor;
        self.base_seen = base;
        self.notice = None;
        self.refresh(cx);
        self.sync_inputs(window, cx);
        cx.notify();
    }

    /// Publish the candidate as an immutable revision. Publishing does not activate.
    fn save(&mut self, cx: &mut Context<Self>) {
        let name = self.editor.name().trim().to_string();
        let recipe = self.editor.recipe().clone();
        let parent = self.editor.parent().map(str::to_string);
        let result = self.controller.update(cx, |ctrl, cx| {
            let result = ctrl.appearance.publish_design(&name, recipe, parent);
            cx.notify();
            result
        });
        match result {
            Ok(revision) => {
                self.editor.set_parent(Some(revision.id.clone()));
                self.notice = Some(Notice::Info(format!(
                    "Saved \"{}\" as revision {}. It is not active yet.",
                    revision.name,
                    short_id(&revision.id)
                )));
                self.refresh(cx);
                cx.notify();
            }
            Err(refusal) => self.refuse(refusal, cx),
        }
    }

    /// Make the saved revision active against the base this session started from.
    fn activate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(revision) = self.saved_revision(cx) else {
            return;
        };
        let base = self.base_seen.clone();
        let result = self.controller.update(cx, |ctrl, cx| {
            ctrl.activate_design(
                &revision,
                base.as_deref(),
                ActivationAuthority::user("design-lab.activate"),
                Some(window),
                cx,
            )
        });
        match result {
            Ok(receipt) => {
                self.base_seen = receipt.revision.clone();
                self.notice = Some(Notice::Info(format!(
                    "\"{}\" is active (receipt {}).",
                    receipt.name.clone().unwrap_or_default(),
                    receipt.sequence
                )));
                cx.notify();
            }
            Err(DesignRefusal::StaleBase { current, .. }) => {
                self.notice = Some(Notice::Stale { current });
                cx.notify();
            }
            Err(refusal) => self.refuse(refusal, cx),
        }
    }

    /// Accept the design that is active now as this session's base (`DL-010`
    /// reconciliation after a stale-base refusal).
    fn rebase(&mut self, cx: &mut Context<Self>) {
        self.base_seen = self
            .controller
            .read(cx)
            .appearance
            .design_selection()
            .active
            .clone();
        self.notice = Some(Notice::Info(format!(
            "Now based on {}. Activate again to replace it.",
            self.base_seen
                .as_deref()
                .map(|id| format!("revision {}", short_id(id)))
                .unwrap_or_else(|| "the built-in theme".to_string())
        )));
        cx.notify();
    }

    fn restore(
        &mut self,
        target: Option<String>,
        control: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let base = self
            .controller
            .read(cx)
            .appearance
            .design_selection()
            .active
            .clone();
        let result = self.controller.update(cx, |ctrl, cx| {
            ctrl.restore_design(
                target.as_deref(),
                base.as_deref(),
                ActivationAuthority::user(control),
                Some(window),
                cx,
            )
        });
        match result {
            Ok(receipt) => {
                self.base_seen = receipt.revision.clone();
                self.notice = Some(Notice::Info(match receipt.name {
                    Some(name) => format!("Restored \"{name}\"."),
                    None => "Restored the built-in theme.".to_string(),
                }));
                cx.notify();
            }
            Err(refusal) => self.refuse(refusal, cx),
        }
    }

    fn load_revision(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let revision = self
            .controller
            .read(cx)
            .appearance
            .design_library()
            .revision(id)
            .cloned();
        let Some(revision) = revision else {
            return;
        };
        if self.replace_recipe(revision.recipe, window, cx) {
            self.editor.set_parent(Some(revision.id));
            self.editor.set_name(revision.name);
            self.refresh(cx);
            self.sync_inputs(window, cx);
        }
    }

    fn load_starter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.replace_recipe(Recipe::calm(), window, cx) {
            self.editor.set_parent(None);
            self.editor.set_name("Calm");
            self.refresh(cx);
            self.sync_inputs(window, cx);
        }
    }

    /// Compose what `result` sets on `role` onto the design, as one undo step (`DL-011`).
    fn compose_result(
        &mut self,
        result: &Recipe,
        role: Role,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self.editor.recipe();
        match compose_role(current, result, role).and_then(|c| c.apply(current)) {
            Ok(recipe) => {
                if self.replace_recipe(recipe, window, cx) {
                    self.notice = Some(Notice::Info(format!(
                        "Applied to the {}. Undo puts the design back.",
                        role_label(role).to_lowercase()
                    )));
                }
            }
            Err(refusal) => self.refuse(refusal, cx),
        }
    }

    fn apply_pattern(&mut self, pattern: Pattern, window: &mut Window, cx: &mut Context<Self>) {
        let applied = dl::pattern::apply_patterns(
            self.editor.recipe(),
            &[(&pattern, BTreeMap::new())],
            &Limits::default(),
        );
        match applied {
            Ok((recipe, diagnostics)) => {
                if self.replace_recipe(recipe, window, cx) {
                    self.notice = Some(Notice::Info(if diagnostics.is_empty() {
                        format!("Applied \"{}\".", pattern.name)
                    } else {
                        format!(
                            "Applied \"{}\". {}",
                            pattern.name,
                            diagnostics
                                .iter()
                                .map(composition_text)
                                .collect::<Vec<_>>()
                                .join(" ")
                        )
                    }));
                }
            }
            Err(err) => self.refuse(DesignRefusal::Invalid(err.to_string()), cx),
        }
    }

    /// Save the selected role's construction as a reusable pattern.
    fn save_role_pattern(&mut self, cx: &mut Context<Self>) {
        let role = self.selected_role;
        let name = format!(
            "{} {}",
            self.editor.name().trim(),
            role_label(role).to_lowercase()
        );
        let id = slug(&name);
        let result = pattern_from_role(self.editor.recipe(), role, &id, &name).and_then(|p| {
            self.controller.update(cx, |ctrl, cx| {
                let saved = ctrl.appearance.save_pattern(p);
                cx.notify();
                saved
            })
        });
        match result {
            Ok(_) => {
                self.notice = Some(Notice::Info(format!("Saved pattern \"{name}\".")));
                cx.notify();
            }
            Err(refusal) => self.refuse(refusal, cx),
        }
    }

    /// Add `pattern` to the end of the new composition. A pattern is a part once.
    fn add_compose_part(&mut self, pattern: Pattern, cx: &mut Context<Self>) {
        if !self.compose_parts.iter().any(|p| p.id == pattern.id) {
            self.compose_parts.push(pattern);
        }
        cx.notify();
    }

    fn remove_compose_part(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.compose_parts.len() {
            self.compose_parts.remove(index);
        }
        cx.notify();
    }

    /// Ask Theorem to compose the chosen patterns, in order, into a new named pattern and
    /// save it (`PL-006`). Nothing here changes until the person applies the result.
    pub fn compose_patterns(&mut self, cx: &mut Context<Self>) {
        let name = self.compose_name.read(cx).value().trim().to_string();
        if matches!(self.composed, Some(Job::Running))
            || self.compose_parts.len() < 2
            || name.is_empty()
        {
            return;
        }
        let id = slug(&name);
        let context = self
            .compose_parts
            .iter()
            .map(|p| p.context.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        // A starter goes by its id, as the service knows it; anything else is sent whole.
        let parts: Vec<PatternRef> = self
            .compose_parts
            .iter()
            .map(|p| {
                if dl::pattern::starter(&p.id).as_ref() == Some(p) {
                    PatternRef::Starter { id: p.id.clone() }
                } else {
                    PatternRef::Inline {
                        pattern: Box::new(p.clone()),
                    }
                }
            })
            .collect();
        let (client, runtime) = {
            let controller = self.controller.read(cx);
            (
                controller.pattern_language_client(),
                controller.runtime_handle(),
            )
        };
        let (client, destination) = match client {
            Ok(client) => client,
            Err(err) => {
                self.composed = Some(Job::Done(Err(format!(
                    "Pattern Language is unavailable: {err}."
                ))));
                cx.notify();
                return;
            }
        };
        self.composed = Some(Job::Running);
        self.composed_reuse.get_mut().take();
        cx.notify();
        let call = spawn_io(&runtime, async move {
            client
                .compose(&id, &name, &context, &parts)
                .await
                .map(|outcome| outcome.result)
                .map_err(describe_service_error)
        });
        cx.spawn(async move |this, cx| {
            let result = call.answer(cx).await;
            let _ = this.update(cx, |this, cx| {
                // A pattern saved in an environment the Lab no longer uses is not offered as
                // this one's; it stays saved there, so it is named.
                let now = this.controller.read(cx).pattern_language_destination();
                let result = if now.as_ref() == Some(&destination) {
                    result.map(|composed| ComposedResult {
                        composed,
                        destination,
                    })
                } else {
                    let kept = match &result {
                        Ok(composed) => format!(
                            " It stays saved there as {}@{}.",
                            composed.pattern.id,
                            short_id(&composed.content_id)
                        ),
                        Err(_) => String::new(),
                    };
                    Err(format!(
                        "Theorem composed the pattern in \"{}\", but {}, so it is not used here.{kept} Compose again to save it in the current environment.",
                        destination.label,
                        destination_change(&destination, now.as_ref())
                    ))
                };
                this.composed = Some(Job::Done(result));
                this.composed_reuse.get_mut().take();
                cx.notify();
            });
        })
        .detach();
    }

    /// Apply the composed pattern to the candidate. Undo takes it off again.
    fn apply_composed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Job::Done(Ok(result))) = &self.composed else {
            return;
        };
        self.apply_pattern(result.composed.pattern.clone(), window, cx);
    }

    /// The composition's reuse readout, resolved once per design or conditions change.
    fn composed_reuse(&self, pattern: &Pattern, cx: &App) -> Rc<Result<Reuse, String>> {
        if let Some(reuse) = self.composed_reuse.borrow().as_ref() {
            return reuse.clone();
        }
        let options = self.controller.read(cx).appearance.design_options();
        let reuse = Rc::new(reuse_of(self.editor.recipe(), pattern, options));
        *self.composed_reuse.borrow_mut() = Some(reuse.clone());
        reuse
    }

    /// Import a design bundle as a new revision and open it. The import is not active.
    pub fn import_bundle(&mut self, bytes: &[u8], window: &mut Window, cx: &mut Context<Self>) {
        let result = self.controller.update(cx, |ctrl, cx| {
            let result = ctrl.appearance.import_design(bytes, None);
            cx.notify();
            result
        });
        match result {
            Ok((revision, report)) => {
                self.load_revision(&revision.id, window, cx);
                let mut text = format!("Imported \"{}\".", revision.name);
                if !report.unsupported.is_empty() {
                    text.push_str(&format!(
                        " Kept {} unsupported field(s) without using them.",
                        report.unsupported.len()
                    ));
                }
                if !report.missing_capabilities.is_empty() {
                    text.push_str(&format!(
                        " Uses fallbacks for: {}.",
                        report.missing_capabilities.join(", ")
                    ));
                }
                self.notice = Some(Notice::Info(text));
                cx.notify();
            }
            Err(refusal) => self.refuse(refusal, cx),
        }
    }

    fn prompt_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import design".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = receiver.await
                && let Some(path) = paths.into_iter().next()
            {
                let bytes = std::fs::read(&path);
                let _ = this.update_in(cx, |this, window, cx| match bytes {
                    Ok(bytes) => this.import_bundle(&bytes, window, cx),
                    Err(err) => this.refuse(DesignRefusal::Import(err.to_string()), cx),
                });
            }
        })
        .detach();
    }

    fn prompt_export(&mut self, cx: &mut Context<Self>) {
        let Some(revision) = self.saved_revision(cx) else {
            self.notice = Some(Notice::Info("Save a revision to export it.".into()));
            cx.notify();
            return;
        };
        let bytes = match self.controller.read(cx).appearance.export_design(&revision) {
            Ok(bytes) => bytes,
            Err(refusal) => return self.refuse(refusal, cx),
        };
        let directory = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let suggested = format!("{}.design.json", slug(self.editor.name()));
        let receiver = cx.prompt_for_new_path(&directory, Some(&suggested));
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(path))) = receiver.await {
                let written = std::fs::write(&path, &bytes);
                let _ = this.update(cx, |this, cx| {
                    this.notice = Some(match written {
                        Ok(()) => Notice::Info(format!("Exported to {}.", path.display())),
                        Err(err) => Notice::Refused(format!("Could not export: {err}")),
                    });
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Write the design as shown, projected onto Theorem UI's appearance overrides
    /// (`DL-012`). The file lists every effect the web cannot draw, so the web never
    /// claims parity it does not have.
    fn prompt_export_web(&mut self, cx: &mut Context<Self>) {
        let projection = match &self.resolved {
            Ok(design) => dl::project::web(design, self.editor.name()),
            Err(refusal) => return self.refuse(refusal.clone(), cx),
        };
        let unsupported = projection.unsupported.len();
        let bytes = match serde_json::to_vec_pretty(&projection) {
            Ok(bytes) => bytes,
            Err(err) => return self.refuse(DesignRefusal::Invalid(err.to_string()), cx),
        };
        let directory = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let suggested = format!("{}.theorem-ui.json", slug(self.editor.name()));
        let receiver = cx.prompt_for_new_path(&directory, Some(&suggested));
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(path))) = receiver.await {
                let written = std::fs::write(&path, &bytes);
                let _ = this.update(cx, |this, cx| {
                    this.notice = Some(match written {
                        Ok(()) => Notice::Info(format!(
                            "Exported for Theorem UI to {}. {}",
                            path.display(),
                            match unsupported {
                                0 => "Every effect is supported on the web.".to_string(),
                                1 => "1 effect is not supported on the web; the file lists it."
                                    .to_string(),
                                n => format!(
                                    "{n} effects are not supported on the web; the file lists them."
                                ),
                            }
                        )),
                        Err(err) => Notice::Refused(format!("Could not export: {err}")),
                    });
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn prompt_infer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Infer from image".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = receiver.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update_in(cx, |this, _, cx| this.infer_file(path, cx));
            }
        })
        .detach();
    }

    /// Read a PNG capture from disk, off the UI thread, and infer from it. A file larger than
    /// the Lab reads is refused before it is read.
    pub fn infer_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "capture".into());
        self.capture_serial += 1;
        let serial = self.capture_serial;
        self.inference = Some(Job::Running);
        cx.notify();
        let read = cx.background_spawn(async move { read_capture_file(&path) });
        cx.spawn(async move |this, cx| {
            let bytes = read.await;
            let _ = this.update(cx, |this, cx| {
                if this.capture_serial != serial {
                    return;
                }
                match bytes {
                    Ok(bytes) => this.infer_png(bytes, &name, cx),
                    Err(reason) => this.refuse_capture(reason, cx),
                }
            });
        })
        .detach();
    }

    /// Drop the current capture, and any result still coming for it, with the reason.
    fn refuse_capture(&mut self, reason: String, cx: &mut Context<Self>) {
        self.capture_serial += 1;
        self.capture = None;
        self.selection_drag = None;
        self.service = None;
        self.inference = Some(Job::Done(Err(reason)));
        cx.notify();
    }

    /// Infer recipe candidates for the selected role from a PNG screenshot.
    ///
    /// The PNG header is checked before any pixel is decoded. The fit runs off the UI
    /// thread; material inference over the frame keeps every material the capture does not
    /// rule out. A new capture drops any earlier result and any earlier Pattern Language run.
    pub fn infer_png(&mut self, bytes: Vec<u8>, name: &str, cx: &mut Context<Self>) {
        let size = match probe_png(&bytes) {
            Ok(size) => size,
            Err(refusal) => return self.refuse_capture(refusal.to_string(), cx),
        };
        self.capture = Some(LabCapture {
            image: Arc::new(gpui_kit::Image::from_bytes(
                gpui_kit::ImageFormat::Png,
                bytes,
            )),
            name: name.to_string(),
            size,
            selection: CaptureRect::whole(size),
            scale: self.infer_scale,
            scheme: self.scheme(),
            role: self.selected_role,
        });
        self.selection_drag = None;
        self.analyze_capture(cx);
    }

    /// The part of the capture analyzed and sent, when there is a capture.
    pub fn capture_selection(&self) -> Option<CaptureRect> {
        self.capture.as_ref().map(|capture| capture.selection)
    }

    /// Analyze the whole capture again.
    pub fn select_whole_capture(&mut self, cx: &mut Context<Self>) {
        if let Some(capture) = self.capture.as_mut() {
            let whole = CaptureRect::whole(capture.size);
            if capture.selection != whole {
                capture.selection = whole;
                self.analyze_capture(cx);
            }
        }
    }

    /// Infer from the capture's selection, off the UI thread. A newer capture or selection
    /// drops this result, and the Pattern Language run for the earlier one.
    fn analyze_capture(&mut self, cx: &mut Context<Self>) {
        let Some(capture) = &self.capture else {
            return;
        };
        let options = InferOptions {
            scale: capture.scale,
            scheme: capture.scheme,
            role: capture.role,
            ..InferOptions::default()
        };
        let (image, rect, size) = (capture.image.clone(), capture.selection, capture.size);
        self.capture_serial += 1;
        let serial = self.capture_serial;
        self.service = None;
        self.inference = Some(Job::Running);
        cx.notify();
        let task = cx.background_spawn(async move {
            let limits = Limits::default();
            let fitted = if rect.covers(size) {
                infer_capture(image.bytes(), &options, &limits)
            } else {
                let crop = crop_png(image.bytes(), rect).map_err(|refusal| refusal.to_string())?;
                infer_capture(&crop.png, &options, &limits)
            };
            fitted.map_err(|err| err.to_string())
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.capture_serial == serial {
                    this.inference = Some(Job::Done(result));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Ask Theorem's Pattern Language service about the current capture (`PL-001`): crop it
    /// to its selection here, import those pixels as evidence, then infer. The service
    /// records the run; nothing here is staged until one of its programs is used. With no
    /// Theorem environment the refusal says so.
    pub fn ask_pattern_language(&mut self, cx: &mut Context<Self>) {
        let Some(capture) = self.capture.clone() else {
            return;
        };
        if matches!(self.service, Some(Job::Running)) {
            return;
        }
        let serial = self.capture_serial;
        let (client, runtime) = {
            let controller = self.controller.read(cx);
            (
                controller.pattern_language_client(),
                controller.runtime_handle(),
            )
        };
        let (client, destination) = match client {
            Ok(client) => client,
            Err(err) => {
                self.service = Some(Job::Done(Err(format!(
                    "Pattern Language is unavailable: {err}."
                ))));
                cx.notify();
                return;
            }
        };
        self.service = Some(Job::Running);
        cx.notify();
        let sent_to = destination.clone();
        let call = spawn_io(&runtime, async move {
            ask_service(&client, destination, &capture).await
        });
        cx.spawn(async move |this, cx| {
            let result = call.answer(cx).await;
            let _ = this.update(cx, |this, cx| {
                if this.capture_serial != serial {
                    return;
                }
                // An answer from an environment the Lab no longer sends to is not shown as
                // the current one; evidence already stored there is named, since it stays.
                let now = this.controller.read(cx).pattern_language_destination();
                let result = if now.as_ref() == Some(&sent_to) {
                    result
                } else {
                    let kept = match &result {
                        Ok(run) => format!(
                            " The selection stays there as evidence {}.",
                            short_id(&run.evidence.evidence_id)
                        ),
                        Err(_) => String::new(),
                    };
                    Err(format!(
                        "Pattern Language answered from \"{}\", but {}, so the answer is not used.{kept} Ask again to use the current environment.",
                        sent_to.label,
                        destination_change(&sent_to, now.as_ref())
                    ))
                };
                this.service = Some(Job::Done(result));
                cx.notify();
            });
        })
        .detach();
    }

    /// Read the design Theorem's workbench scope selected (closeout step 3). Nothing is
    /// previewed or applied until the person chooses to.
    pub fn read_shared_design(&mut self, cx: &mut Context<Self>) {
        if matches!(self.shared, Some(Job::Running)) {
            return;
        }
        let (client, runtime) = {
            let controller = self.controller.read(cx);
            (
                controller.pattern_language_client(),
                controller.runtime_handle(),
            )
        };
        let (client, source) = match client {
            Ok(client) => client,
            Err(err) => {
                self.shared = Some(Job::Done(Err(format!(
                    "Pattern Language is unavailable: {err}."
                ))));
                cx.notify();
                return;
            }
        };
        self.shared = Some(Job::Running);
        self.shared_applied = None;
        self.shared_receipt = None;
        cx.notify();
        let call = spawn_io(&runtime, async move { read_shared(&client).await });
        cx.spawn(async move |this, cx| {
            let result = call.answer(cx).await;
            let _ = this.update(cx, |this, cx| {
                let controller = this.controller.read(cx);
                let now = controller.pattern_language_destination();
                let base = controller.appearance.design_selection().active.clone();
                this.shared = Some(Job::Done(if now.as_ref() == Some(&source) {
                    result.map(|desired| SharedDesign {
                        desired,
                        base,
                        source,
                    })
                } else {
                    Err(format!(
                        "The shared design was read from \"{}\", but {}, so it is not used. Check again.",
                        source.label,
                        destination_change(&source, now.as_ref())
                    ))
                }));
                cx.notify();
            });
        })
        .detach();
    }

    /// Why the shared design as read can no longer be previewed or applied: the Lab's
    /// destination changed after it was read. `None` while it is still current.
    fn shared_source_changed(&self, shared: &SharedDesign, cx: &App) -> Option<String> {
        let now = self.controller.read(cx).pattern_language_destination();
        (now.as_ref() != Some(&shared.source)).then(|| {
            format!(
                "The shared design was read from \"{}\", but {}. Check again before using it.",
                shared.source.label,
                destination_change(&shared.source, now.as_ref())
            )
        })
    }

    /// Preview the shared design on the whole workbench. The store refuses a recipe that
    /// is not the program the scope selected.
    pub fn preview_shared_design(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Job::Done(Ok(shared))) = &self.shared else {
            return;
        };
        if let Some(changed) = self.shared_source_changed(shared, cx) {
            self.notice = Some(Notice::Refused(changed));
            cx.notify();
            return;
        }
        let desired = shared.desired.clone();
        let result = self.controller.update(cx, |ctrl, cx| {
            ctrl.preview_authorized_design(&desired, Some(window), cx)
        });
        match result {
            Ok(()) => {
                self.notice = Some(Notice::Info(format!(
                    "Previewing the shared design \"{}\" on the workbench. Nothing is applied yet.",
                    desired.recipe.name
                )));
                cx.notify();
            }
            Err(refusal) => self.refuse(refusal, cx),
        }
    }

    /// Make the shared design this Mac's active design, against the base it was read with,
    /// and keep the apply receipt with its readback.
    pub fn apply_shared_design(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Job::Done(Ok(shared))) = &self.shared else {
            return;
        };
        if let Some(changed) = self.shared_source_changed(shared, cx) {
            self.shared_applied = Some(Err(changed));
            cx.notify();
            return;
        }
        let SharedDesign { desired, base, .. } = shared.clone();
        let result = self.controller.update(cx, |ctrl, cx| {
            ctrl.apply_authorized_design(&desired, base.as_deref(), Some(window), cx)
        });
        self.shared_applied = Some(match result {
            Ok(receipt) => {
                self.base_seen = Some(receipt.revision.clone());
                Ok(receipt)
            }
            Err(DesignRefusal::StaleBase { .. }) => Err(
                "This Mac's active design changed after Theorem was checked. Check again before applying."
                    .to_string(),
            ),
            Err(refusal) => Err(refusal.to_string()),
        });
        cx.notify();
    }

    /// Read back the shared design's activation receipt and whether it is still Theorem's
    /// selection (`read_receipt`). Reads only.
    pub fn read_shared_receipt(&mut self, cx: &mut Context<Self>) {
        let Some(Job::Done(Ok(shared))) = &self.shared else {
            return;
        };
        if let Some(changed) = self.shared_source_changed(shared, cx) {
            self.shared_receipt = Some(Job::Done(Err(changed)));
            cx.notify();
            return;
        }
        let receipt_id = shared.desired.receipt_id.clone();
        self.send_to_theorem(
            |this| &mut this.shared_receipt,
            None,
            "reading the receipt",
            |_| String::new(),
            move |client| async move {
                client
                    .read_receipt(&receipt_id)
                    .await
                    .map_err(describe_service_error)
            },
            cx,
        );
    }

    /// Ask Theorem to check the draft, claim by claim (`validate`). Reads only.
    pub fn validate_draft(&mut self, cx: &mut Context<Self>) {
        let (recipe, program_id) = self.draft();
        self.send_to_theorem(
            |this| &mut this.checked,
            program_id,
            "the check",
            |_| String::new(),
            move |client| async move {
                client
                    .validate(&ProgramTarget::Inline {
                        recipe: Box::new(recipe),
                    })
                    .await
                    .map_err(describe_service_error)
            },
            cx,
        );
    }

    /// Ask Theorem how the draft differs from the workbench's revision (`compare`): the one
    /// the person last read here, or else Theorem's selection now. Reads only.
    pub fn compare_draft(&mut self, cx: &mut Context<Self>) {
        let (recipe, program_id) = self.draft();
        let seen = self.seen_workbench(cx);
        self.send_to_theorem(
            |this| &mut this.compared,
            program_id,
            "the comparison",
            |_| String::new(),
            move |client| async move {
                let revision_id = workbench_revision(&client, seen).await?.ok_or_else(|| {
                    "Theorem selects no design for the workbench, so there is nothing to compare the draft with."
                        .to_string()
                })?;
                client
                    .compare(
                        &ProgramTarget::Revision { revision_id },
                        &ProgramTarget::Inline {
                            recipe: Box::new(recipe),
                        },
                    )
                    .await
                    .map_err(describe_service_error)
            },
            cx,
        );
    }

    /// Ask for the next preview on the whole workbench (`true`) or on the specimen.
    pub fn set_stage_workbench(&mut self, workbench: bool, cx: &mut Context<Self>) {
        self.stage_workbench = workbench;
        cx.notify();
    }

    /// Stage the draft as a preview of the workbench scope (`preview`), against the revision
    /// the person last read here or else Theorem's selection now: the specimen, or the whole
    /// workbench when asked. It selects nothing. One preview is open at a time.
    pub fn stage_preview(&mut self, cx: &mut Context<Self>) {
        if self.preview_open() {
            return;
        }
        let (recipe, program_id) = self.draft();
        let seen = self.seen_workbench(cx);
        let workbench = self.stage_workbench;
        self.send_to_theorem(
            |this| &mut this.staged,
            program_id,
            "the preview",
            |staged| {
                format!(
                    " Preview {} stays open there.",
                    short_id(&staged.preview_id)
                )
            },
            move |client| async move {
                let base = workbench_revision(&client, seen).await?;
                client
                    .preview(
                        WORKBENCH_SCOPE,
                        &ProgramTarget::Inline {
                            recipe: Box::new(recipe),
                        },
                        base.as_deref(),
                        workbench,
                    )
                    .await
                    .map_err(describe_service_error)
            },
            cx,
        );
    }

    /// Close the draft's open preview (`cancel_preview`), in the environment it was staged
    /// in. Theorem's selection is not touched.
    pub fn close_preview(&mut self, cx: &mut Context<Self>) {
        let Some(Job::Done(Ok(staged))) = &self.staged else {
            return;
        };
        if staged.result.status != PreviewStatus::Open {
            return;
        }
        let now = self.controller.read(cx).pattern_language_destination();
        if now.as_ref() != Some(&staged.destination) {
            self.notice = Some(Notice::Refused(format!(
                "Preview {} is open in \"{}\", but {}, so it is not closed from here.",
                short_id(&staged.result.preview_id),
                staged.destination.label,
                destination_change(&staged.destination, now.as_ref())
            )));
            cx.notify();
            return;
        }
        let preview_id = staged.result.preview_id.clone();
        let program_id = staged.program_id.clone();
        self.send_to_theorem(
            |this| &mut this.staged,
            program_id,
            "closing the preview",
            |staged| format!(" Preview {} is closed there.", short_id(&staged.preview_id)),
            move |client| async move {
                client
                    .cancel_preview(&preview_id)
                    .await
                    .map_err(describe_service_error)
            },
            cx,
        );
    }

    /// Publish the draft to Theorem under its name as an immutable revision (`publish`). It
    /// is not activated.
    pub fn publish_draft(&mut self, cx: &mut Context<Self>) {
        let name = self.editor.name().trim().to_string();
        if name.is_empty() {
            return;
        }
        let (recipe, program_id) = self.draft();
        self.send_to_theorem(
            |this| &mut this.published,
            program_id,
            "the publish",
            |published| {
                format!(
                    " It stays published there as revision {}.",
                    short_id(&published.revision_id)
                )
            },
            move |client| async move {
                client
                    .publish(&name, &recipe, None)
                    .await
                    .map_err(describe_service_error)
            },
            cx,
        );
    }

    /// The draft as the Lab holds it now, and its program.
    fn draft(&self) -> (Recipe, Option<String>) {
        (self.editor.recipe().clone(), self.program_id.clone())
    }

    /// Whether the draft's last preview is still open.
    fn preview_open(&self) -> bool {
        matches!(&self.staged, Some(Job::Done(Ok(staged))) if staged.result.status == PreviewStatus::Open)
    }

    /// The workbench revision the person last read here, while the Lab still sends to the
    /// environment it was read from. `None`: it was not read there.
    fn seen_workbench(&self, cx: &App) -> Option<String> {
        let now = self.controller.read(cx).pattern_language_destination();
        match &self.shared {
            Some(Job::Done(Ok(shared))) if now.as_ref() == Some(&shared.source) => {
                Some(shared.desired.revision_id.clone())
            }
            _ => None,
        }
    }

    /// Send one Pattern Language call and keep its answer in `slot`. An answer from an
    /// environment the Lab no longer sends to is not shown, and `kept` names what the call
    /// left there.
    fn send_to_theorem<T, Fut>(
        &mut self,
        slot: SentSlot<T>,
        program_id: Option<String>,
        what: &'static str,
        kept: fn(&T) -> String,
        work: impl FnOnce(PatternLanguageClient) -> Fut,
        cx: &mut Context<Self>,
    ) where
        T: Send + 'static,
        Fut: Future<Output = Result<Outcome<T>, String>> + Send + 'static,
    {
        if matches!(slot(self), Some(Job::Running)) {
            return;
        }
        let (client, runtime) = {
            let controller = self.controller.read(cx);
            (
                controller.pattern_language_client(),
                controller.runtime_handle(),
            )
        };
        let (client, destination) = match client {
            Ok(client) => client,
            Err(err) => {
                *slot(self) = Some(Job::Done(Err(format!(
                    "Pattern Language is unavailable: {err}."
                ))));
                cx.notify();
                return;
            }
        };
        *slot(self) = Some(Job::Running);
        cx.notify();
        let call = spawn_io(&runtime, work(client));
        cx.spawn(async move |this, cx| {
            let result = call.answer(cx).await;
            let _ = this.update(cx, |this, cx| {
                let now = this.controller.read(cx).pattern_language_destination();
                let result = if now.as_ref() == Some(&destination) {
                    result.map(|outcome| Sent {
                        result: outcome.result,
                        receipt: outcome.receipt,
                        destination,
                        program_id,
                    })
                } else {
                    let kept = result
                        .as_ref()
                        .map(|outcome| kept(&outcome.result))
                        .unwrap_or_default();
                    Err(format!(
                        "Theorem's answer to {what} came from \"{}\", but {}, so it is not shown.{kept} Send it again.",
                        destination.label,
                        destination_change(&destination, now.as_ref())
                    ))
                };
                *slot(this) = Some(Job::Done(result));
                cx.notify();
            });
        })
        .detach();
    }

    fn set_palette_text(
        &mut self,
        param: &str,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let node = self.editor.recipe().palette.clone();
        self.edit(
            Edit::SetParam {
                node,
                param: param.to_string(),
                value: ParamValue::text(value),
            },
            None,
            window,
            cx,
        );
    }

    fn set_param_number(
        &mut self,
        node: &str,
        param: &str,
        value: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match set_number(self.editor.recipe(), node, param, value) {
            Some(edit) => {
                self.edit(edit, None, window, cx);
            }
            None => self.refuse(
                DesignRefusal::Invalid(format!("{node}.{param} is not a number parameter")),
                cx,
            ),
        }
    }

    fn select_param(
        &mut self,
        node: String,
        param: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_param = Some((node, param));
        self.mode = LabMode::Graph;
        self.sync_inputs(window, cx);
        cx.notify();
    }

    /// Apply the graph editor's value field to the selected parameter, by its kind.
    fn apply_value_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((node, param)) = self.selected_param.clone() else {
            return;
        };
        let text = self.value_input.read(cx).value().trim().to_string();
        let kind = self
            .editor
            .recipe()
            .graph
            .get(&node)
            .and_then(|n| operator(&n.op, n.version))
            .and_then(|op| op.params.iter().find(|p| p.name == param))
            .map(|p| p.kind);
        match kind {
            Some(ParamKind::Number { .. }) => match text.parse::<f64>() {
                Ok(value) => self.set_param_number(&node, &param, value, window, cx),
                Err(_) => self.refuse(
                    DesignRefusal::Invalid(format!("\"{text}\" is not a number")),
                    cx,
                ),
            },
            Some(ParamKind::Ref(_)) => {
                self.edit(
                    Edit::SetParam {
                        node,
                        param,
                        value: ParamValue::reference(text.trim_start_matches("→ ").trim()),
                    },
                    None,
                    window,
                    cx,
                );
            }
            Some(_) => {
                self.edit(
                    Edit::SetParam {
                        node,
                        param,
                        value: ParamValue::text(&text),
                    },
                    None,
                    window,
                    cx,
                );
            }
            None => self.refuse(
                DesignRefusal::Invalid(format!("{node} has no parameter {param}")),
                cx,
            ),
        }
    }

    fn step_selected_param(&mut self, direction: f64, window: &mut Window, cx: &mut Context<Self>) {
        let Some((node, param)) = self.selected_param.clone() else {
            return;
        };
        let recipe = self.editor.recipe();
        let (Some(value), Some(range)) = (
            number_param(recipe, &node, &param),
            param_range(recipe, &node, &param),
        ) else {
            return;
        };
        let value = value + direction * step_for(range.unit, range.min, range.max);
        self.set_param_number(&node, &param, value, window, cx);
    }

    /// Replace a node's operator, keeping the parameters the new operator shares.
    fn replace_operator(
        &mut self,
        node_id: &str,
        op: &'static str,
        defaults: &[(&'static str, ParamValue)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(current) = self.editor.recipe().graph.get(node_id).cloned() else {
            return;
        };
        if current.op == op {
            return;
        }
        let Some(def) = operator(op, 1) else {
            return;
        };
        let mut node = Node::new(op);
        for param in def.params {
            if let Some(value) = current.params.get(param.name) {
                node = node.with(param.name, value.clone());
            } else if let Some((_, value)) = defaults.iter().find(|(name, _)| *name == param.name) {
                node = node.with(param.name, value.clone());
            }
        }
        self.edit(
            Edit::AddNode {
                node: node_id.to_string(),
                value: node,
            },
            None,
            window,
            cx,
        );
    }

    /// Give the selected role its own copy of a shared node, as one undo step (`DL-009`:
    /// edits are scoped to a role unless the definition is explicitly shared).
    fn detach(&mut self, slot: Slot, window: &mut Window, cx: &mut Context<Self>) {
        let role = self.selected_role;
        let recipe = self.editor.recipe();
        let Some((node_id, _)) = recipe.binding(role, slot) else {
            return;
        };
        let Some(node) = recipe.graph.get(&node_id).cloned() else {
            return;
        };
        let mut new_id = format!("{}.{}", role.as_str(), slot_label(slot).to_lowercase());
        let mut n = 2;
        while recipe.graph.contains_key(&new_id) {
            new_id = format!("{}.{}{n}", role.as_str(), slot_label(slot).to_lowercase());
            n += 1;
        }
        let limits = Limits::default();
        let next = recipe
            .apply(
                &Edit::AddNode {
                    node: new_id.clone(),
                    value: node,
                },
                &limits,
            )
            .and_then(|r| {
                r.apply(
                    &Edit::Bind {
                        role,
                        slot,
                        node: Some(new_id),
                    },
                    &limits,
                )
            });
        match next {
            Ok(recipe) => {
                self.replace_recipe(recipe, window, cx);
            }
            Err(err) => self.refuse(DesignRefusal::Invalid(err.to_string()), cx),
        }
    }

    fn pick_role(&mut self, role: Role, cx: &mut Context<Self>) {
        self.selected_role = role;
        cx.notify();
    }

    fn pointer_pick(&mut self, role: Role, cx: &mut Context<Self>) {
        self.pointer_roles.push(role);
        self.pick_role(role, cx);
    }

    // ---- Direct manipulation ----

    fn handle_focus(&self, handle: Handle) -> &FocusHandle {
        match handle {
            Handle::Corner => &self.corner_focus,
            Handle::Light => &self.light_focus,
        }
    }

    /// The node and parameter a handle edits: the radius of the composer's bound shape,
    /// or the angle of the recipe's light.
    fn handle_target(&self, handle: Handle) -> Option<(String, &'static str)> {
        let recipe = self.editor.recipe();
        let target = match handle {
            Handle::Corner => (recipe.binding(Role::Composer, Slot::Shape)?.0, "radius"),
            Handle::Light => (recipe.lighting.clone()?, "angle"),
        };
        param_range(recipe, &target.0, target.1).map(|_| target)
    }

    /// A handle's current value, read from the candidate.
    pub fn handle_value(&self, handle: Handle) -> Option<f64> {
        let (node, param) = self.handle_target(handle)?;
        number_param(self.editor.recipe(), &node, param)
    }

    fn max_corner(&self) -> f64 {
        let (w, h) = self.composer_size();
        f64::from(w.min(h)) / 2.0
    }

    fn set_handle(
        &mut self,
        handle: Handle,
        value: f64,
        gesture: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((node, param)) = self.handle_target(handle) else {
            return;
        };
        let value = match handle {
            Handle::Corner => value.clamp(0.0, self.max_corner()),
            Handle::Light => wrap_degrees(value),
        };
        if let Some(edit) = set_number(self.editor.recipe(), &node, param, value) {
            self.edit(edit, gesture.as_deref(), window, cx);
        }
    }

    fn step_handle(
        &mut self,
        handle: Handle,
        direction: f64,
        large: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let step = match (handle, large) {
            (Handle::Corner, false) => 1.0,
            (Handle::Corner, true) => 8.0,
            (Handle::Light, false) => 5.0,
            (Handle::Light, true) => 15.0,
        };
        if let Some(value) = self.handle_value(handle) {
            self.set_handle(handle, value + direction * step, None, window, cx);
        }
    }

    fn dial_angle(&self, position: Point<Pixels>) -> Option<f64> {
        let bounds = self.dial_bounds.get()?;
        let center = bounds.center();
        let dx = f64::from(position.x - center.x);
        let dy = f64::from(position.y - center.y);
        Some((-dy).atan2(dx).to_degrees())
    }

    fn begin_handle_drag(
        &mut self,
        handle: Handle,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let Some(value) = self.handle_value(handle) else {
            return;
        };
        let focus = self.handle_focus(handle).clone();
        window.focus(&focus, cx);
        self.drag_serial += 1;
        self.handle_drag = Some(HandleDrag {
            handle,
            pointer: event.position,
            value,
            angle: self.dial_angle(event.position).unwrap_or(0.0),
            gesture: format!("{handle:?}-{}", self.drag_serial),
        });
        cx.notify();
    }

    fn on_pointer_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.pressed_button != Some(MouseButton::Left) {
            if self.handle_drag.is_some()
                || self.puck.drag.is_some()
                || self.selection_drag.is_some()
            {
                self.end_drags(cx);
            }
            return;
        }
        if let Some(drag) = self.selection_drag
            && let Some(point) = self.capture_point(event.position)
            && let Some(capture) = self.capture.as_mut()
            && let Some(rect) = CaptureRect::spanning(drag.anchor, point, capture.size)
            && rect != capture.selection
        {
            capture.selection = rect;
            cx.notify();
        }
        if let Some(drag) = &self.handle_drag {
            let (handle, gesture) = (drag.handle, drag.gesture.clone());
            let value = match handle {
                Handle::Corner => {
                    let dx = f64::from(event.position.x - drag.pointer.x);
                    let dy = f64::from(event.position.y - drag.pointer.y);
                    drag.value + (dy - dx) / 2.0
                }
                Handle::Light => {
                    let Some(angle) = self.dial_angle(event.position) else {
                        return;
                    };
                    drag.value + wrap_degrees(angle - drag.angle)
                }
            };
            self.set_handle(handle, value, Some(gesture), window, cx);
        }
        if let Some(drag) = self.puck.drag.as_mut() {
            let t = self.puck.epoch.elapsed().as_secs_f64();
            self.puck.x = drag
                .update(f64::from(event.position.x), t)
                .clamp(0.0, f64::from(TRACK - PUCK));
            cx.notify();
        }
    }

    fn end_drags(&mut self, cx: &mut Context<Self>) {
        if self.handle_drag.take().is_some() {
            self.editor.end_gesture();
        }
        if let Some(drag) = self.selection_drag.take()
            && self.capture_selection() != Some(drag.before)
        {
            self.analyze_capture(cx);
        }
        if let Some(drag) = self.puck.drag.take() {
            let end = f64::from(TRACK - PUCK);
            let target = if self.puck.x > end / 2.0 { end } else { 0.0 };
            self.settle_puck(Some(drag), target);
        }
        cx.notify();
    }

    fn motion_spec(&self) -> SpringSpec {
        self.resolved
            .as_ref()
            .ok()
            .and_then(|d| d.roles.get(&Role::Composer))
            .map(|r| r.motion)
            .unwrap_or_default()
    }

    fn begin_puck_drag(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        window.focus(&self.puck_focus.clone(), cx);
        // Interrupt any animation from where the puck is now (`DL-007`).
        self.puck.spring = None;
        self.puck.last_frame = None;
        let t = self.puck.epoch.elapsed().as_secs_f64();
        self.puck.drag = Some(Drag::begin(self.puck.x, f64::from(event.position.x), t));
        cx.notify();
    }

    fn settle_puck(&mut self, drag: Option<Drag>, target: f64) {
        if self.conditions.reduced_motion {
            self.puck.x = target;
            self.puck.spring = None;
            return;
        }
        let mut spring = self
            .puck
            .spring
            .take()
            .unwrap_or_else(|| Spring::new(self.motion_spec(), self.puck.x));
        match drag {
            Some(drag) => {
                drag.release(&mut spring, self.puck.x, target);
                // Pointer events that arrive in a burst can report an absurd speed; a throw
                // never leaves the track (`DL-007`: no unrequested jumps).
                spring.velocity = spring.velocity.clamp(-MAX_THROW, MAX_THROW);
            }
            None => spring.retarget(target),
        }
        self.puck.spring = Some(spring);
    }

    fn advance_puck(&mut self, window: &mut Window) {
        let Some(spring) = self.puck.spring.as_mut() else {
            return;
        };
        let now = Instant::now();
        let dt = self
            .puck
            .last_frame
            .map(|t| (now - t).as_secs_f64())
            .unwrap_or(1.0 / 60.0)
            .min(1.0 / 30.0);
        self.puck.last_frame = Some(now);
        let preference = if self.conditions.reduced_motion {
            MotionPreference::Reduced
        } else {
            MotionPreference::Full
        };
        spring.step(dt, preference);
        self.puck.x = spring.position;
        if spring.is_settled() {
            self.puck.x = spring.target;
            self.puck.spring = None;
            self.puck.last_frame = None;
        } else {
            window.request_animation_frame();
        }
    }

    /// The capture pixel under a window point, unclamped, from where the thumbnail was
    /// painted.
    fn capture_point(&self, position: Point<Pixels>) -> Option<(f64, f64)> {
        let bounds = self.capture_bounds.get()?;
        let size = self.capture.as_ref()?.size;
        let (width, height) = (f64::from(bounds.size.width), f64::from(bounds.size.height));
        if width <= 0.0 || height <= 0.0 {
            return None;
        }
        Some((
            f64::from(position.x - bounds.origin.x) / width * f64::from(size.width),
            f64::from(position.y - bounds.origin.y) / height * f64::from(size.height),
        ))
    }

    fn capture_pointer_down(
        &mut self,
        event: &MouseDownEvent,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
        if let (Some(anchor), Some(capture)) =
            (self.capture_point(event.position), self.capture.as_ref())
        {
            self.selection_drag = Some(SelectionDrag {
                anchor,
                before: capture.selection,
            });
        }
    }

    fn composer_pointer_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(bounds) = self.composer_bounds.get() else {
            return;
        };
        let Some(shape) = self
            .resolved
            .as_ref()
            .ok()
            .and_then(|d| d.roles.get(&Role::Composer))
            .map(|r| r.shape.clone())
        else {
            return;
        };
        let local = (
            f32::from(event.position.x - bounds.origin.x),
            f32::from(event.position.y - bounds.origin.y),
        );
        // The pointer target follows the painted shape: a press in the clipped corner
        // falls through to the ground behind it.
        if design_paint::shape_contains(
            &shape,
            f32::from(bounds.size.width),
            f32::from(bounds.size.height),
            local,
            0.0,
        ) {
            cx.stop_propagation();
            self.pointer_pick(Role::Composer, cx);
            let focus = self.composer_input.focus_handle(cx);
            window.focus(&focus, cx);
        }
    }

    // ---- Rendering ----

    fn chrome(cx: &App) -> Chrome {
        let theme = cx.theme();
        Chrome {
            foreground: theme.foreground,
            muted: theme.muted_foreground,
            border: theme.border,
            background: theme.background,
            secondary: theme.secondary,
            primary: theme.primary,
            ring: theme.ring,
            radius: theme.radius,
            radius_lg: theme.radius_lg,
        }
    }

    fn render_header(&self, chrome: Chrome, cx: &mut Context<Self>) -> AnyElement {
        let store = &self.controller.read(cx).appearance;
        let scope = store.design_candidate().map(|c| c.scope);
        let active = store.design_selection().active.clone();
        let saved = self.saved_revision(cx);
        let is_active = saved.is_some() && saved == active;
        let dirty = self.editor.can_undo() || scope.is_some();
        let can_save =
            self.resolved.is_ok() && !self.editor.name().trim().is_empty() && saved.is_none();
        let workbench = scope == Some(PreviewScope::Workbench);
        h_flex()
            .id("design-lab-header")
            .w_full()
            .min_w_0()
            .flex_wrap()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(chrome.border)
            .child(div().w_56().child(Input::new(&self.name_input).small()))
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        Button::new("design-lab-scope-specimen")
                            .small()
                            .ghost()
                            .label("Specimens")
                            .chosen(!workbench)
                            .tooltip("Preview only on the Lab's specimens")
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.set_scope(PreviewScope::Specimen, window, cx);
                            })),
                    )
                    .child(
                        Button::new("design-lab-scope-workbench")
                            .small()
                            .ghost()
                            .label("Whole workbench")
                            .chosen(workbench)
                            .tooltip("Preview on the running workbench until you discard or leave")
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.set_scope(PreviewScope::Workbench, window, cx);
                            })),
                    ),
            )
            .child(
                Button::new("design-lab-undo")
                    .small()
                    .ghost()
                    .icon(IconName::Undo2)
                    .tooltip("Undo (⌘Z)")
                    .disabled(!self.editor.can_undo())
                    .on_click(
                        cx.listener(|this, _: &ClickEvent, window, cx| this.undo(window, cx)),
                    ),
            )
            .child(
                Button::new("design-lab-redo")
                    .small()
                    .ghost()
                    .icon(IconName::Redo2)
                    .tooltip("Redo (⇧⌘Z)")
                    .disabled(!self.editor.can_redo())
                    .on_click(
                        cx.listener(|this, _: &ClickEvent, window, cx| this.redo(window, cx)),
                    ),
            )
            .child(div().flex_1())
            .child(
                Button::new("design-lab-cancel")
                    .small()
                    .outline()
                    .label("Discard changes")
                    .disabled(!dirty)
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.discard(window, cx);
                    })),
            )
            .child(
                Button::new("design-lab-save")
                    .small()
                    .label("Save revision")
                    .map(|b| if can_save { b.primary() } else { b.outline() })
                    .disabled(!can_save)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save(cx))),
            )
            .child(
                Button::new("design-lab-activate")
                    .small()
                    .label(if is_active { "Active" } else { "Activate" })
                    .map(|b| {
                        if saved.is_some() && !is_active {
                            b.primary()
                        } else {
                            b.outline()
                        }
                    })
                    .disabled(saved.is_none() || is_active)
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.activate(window, cx);
                    })),
            )
            .child(
                Button::new("design-lab-library-toggle")
                    .small()
                    .ghost()
                    .icon(IconName::Layers)
                    .tooltip("Library")
                    .chosen(self.library_open)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.library_open = !this.library_open;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("design-lab-inspector-toggle")
                    .small()
                    .ghost()
                    .icon(IconName::PanelRight)
                    .tooltip("Inspector")
                    .chosen(self.inspector_open)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.inspector_open = !this.inspector_open;
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    fn render_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let notice = self.notice.clone()?;
        Some(match notice {
            Notice::Info(text) => Alert::info("design-lab-notice", text)
                .small()
                .into_any_element(),
            Notice::Refused(text) => Alert::warning("design-lab-notice", text)
                .title("Not applied")
                .small()
                .into_any_element(),
            Notice::Stale { current } => v_flex()
                .gap_2()
                .child(
                    Alert::warning("design-lab-notice", stale_text(current.as_deref()))
                        .title("Active design changed")
                        .small(),
                )
                .child(
                    h_flex().child(
                        Button::new("design-lab-rebase")
                            .small()
                            .outline()
                            .label("Use the current design as the base")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.rebase(cx))),
                    ),
                )
                .into_any_element(),
        })
    }

    fn render_conditions(&self, chrome: Chrome, cx: &mut Context<Self>) -> AnyElement {
        let c = self.conditions;
        let toggle = |id: &'static str, label: &'static str, on: bool, f: fn(&mut Conditions)| {
            Button::new(id)
                .small()
                .ghost()
                .label(label)
                .chosen(on)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let mut next = this.conditions;
                    f(&mut next);
                    this.set_conditions(next, cx);
                }))
        };
        h_flex()
            .id("design-lab-conditions")
            .flex_wrap()
            .gap_1()
            .child(toggle("design-lab-scheme-light", "Light", !c.dark, |c| {
                c.dark = false
            }))
            .child(toggle("design-lab-scheme-dark", "Dark", c.dark, |c| {
                c.dark = true
            }))
            .child(div().w_2())
            .child(toggle("design-lab-width-wide", "Wide", !c.narrow, |c| {
                c.narrow = false
            }))
            .child(toggle("design-lab-width-narrow", "Narrow", c.narrow, |c| {
                c.narrow = true
            }))
            .child(div().w_2())
            .child(toggle(
                "design-lab-reduced-motion",
                "Reduce motion",
                c.reduced_motion,
                |c| c.reduced_motion = !c.reduced_motion,
            ))
            .child(toggle(
                "design-lab-reduced-transparency",
                "Reduce transparency",
                c.reduced_transparency,
                |c| c.reduced_transparency = !c.reduced_transparency,
            ))
            .child(
                div()
                    .text_xs()
                    .text_color(chrome.muted)
                    .child("High contrast is not modelled; see the contrast report."),
            )
            .into_any_element()
    }

    fn render_modes(&self, cx: &mut Context<Self>) -> AnyElement {
        let tab = |id: &'static str, label: &'static str, mode: LabMode| {
            Button::new(id)
                .small()
                .ghost()
                .label(label)
                .chosen(self.mode == mode)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.mode = mode;
                    cx.notify();
                }))
        };
        h_flex()
            .gap_1()
            .child(tab("design-lab-mode-make", "Make", LabMode::Make))
            .child(tab("design-lab-mode-graph", "Graph", LabMode::Graph))
            .child(tab(
                "design-lab-mode-understand",
                "Understand",
                LabMode::Understand,
            ))
            .child(tab("design-lab-mode-gpu", "GPU", LabMode::Gpu))
            .into_any_element()
    }

    /// A surface painted from one role's resolved shape, material and elevation.
    fn role_surface(
        &self,
        id: &'static str,
        role: Role,
        design: &ResolvedDesign,
        width: Option<f32>,
        height: f32,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let base = div()
            .id(id)
            .relative()
            .flex_shrink_0()
            .h(px(height))
            .when_some(width, |el, w| el.w(px(w)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.pointer_pick(role, cx);
                }),
            );
        let Some(surface) = design_paint::RoleSurface::resolve(design, role, self.conditions.dark)
        else {
            return base;
        };
        let short_side = width.unwrap_or(f32::MAX).min(height);
        base.rounded(px(surface.radius.min(short_side / 2.0)))
            .shadow(surface.shadows.clone())
            .text_color(surface.text)
            .child(surface.layer())
    }

    fn render_stage(
        &self,
        design: &ResolvedDesign,
        chrome: Chrome,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let scheme = self.scheme();
        let palette = design.palette.scheme(scheme).clone();
        let ground_fill = ground_fill(design, scheme);
        let stage_width = if self.conditions.narrow {
            STAGE_NARROW
        } else {
            STAGE_WIDE
        };
        let text = design_paint::role_color(&palette, ColorRole::TextPrimary);
        let secondary = design_paint::role_color(&palette, ColorRole::TextSecondary);
        v_flex()
            .id("design-lab-stage")
            .w(px(stage_width))
            .flex_shrink_0()
            .gap_4()
            .p_5()
            .rounded(chrome.radius_lg)
            .border_1()
            .border_color(chrome.border)
            .bg(ground_fill)
            .text_color(text)
            .role(AxRole::Group)
            .aria_label("Specimens")
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, _, cx| {
                    this.pointer_pick(Role::WorkspaceGround, cx);
                }),
            )
            .child(
                h_flex()
                    .items_start()
                    .gap_4()
                    .flex_wrap()
                    .child(self.render_composer(design, chrome, window, cx))
                    .child(self.render_light_dial(chrome, window, cx)),
            )
            .child(self.render_toolbar(design, cx))
            .child(
                h_flex()
                    .items_start()
                    .flex_wrap()
                    .gap_4()
                    .child(self.render_rows(design, cx))
                    .child(self.render_popover(design, secondary, cx)),
            )
            .child(self.render_status(design, &palette, chrome))
            .child(self.render_search(design, secondary, cx))
            .child(self.render_terminal(design, cx))
            .child(self.render_type(design, cx))
            .child(self.render_motion(&palette, chrome, window, cx))
            .test_support()
            .into_any_element()
    }

    fn render_composer(
        &self,
        design: &ResolvedDesign,
        chrome: Chrome,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (w, h) = self.composer_size();
        let Some(role) = design.roles.get(&Role::Composer) else {
            return div().into_any_element();
        };
        let palette = design
            .palette_for(Role::Composer)
            .scheme(self.scheme())
            .clone();
        let shape = role.shape.clone();
        // The same projection the workbench composer paints through (glass included).
        let surface =
            design_paint::RoleSurface::resolve(design, Role::Composer, self.conditions.dark)
                .map(|s| s.edge_role(ColorRole::ControlBorder));
        let radius_visual = corner_radius(&shape)
            .map(|r| (r as f32).min(w.min(h) / 2.0))
            .unwrap_or(0.0);
        let bounds_cell = self.composer_bounds.clone();
        let muted = design_paint::role_color(&palette, ColorRole::TextSecondary);
        let corner = self.handle_value(Handle::Corner);
        let max = self.max_corner();
        let (kind, _, phase) = self.stage_backdrop();
        let ink = design_paint::role_color(&palette, ColorRole::TextPrimary);
        let ground = design_paint::role_color(&palette, ColorRole::Canvas);
        let backdrop = (kind != StageBackdrop::Plain).then(|| {
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    paint_stage_backdrop(kind, phase, bounds, ink, ground, window);
                },
            )
            .absolute()
            .top(px(-BACKDROP_MARGIN))
            .left(px(-BACKDROP_MARGIN))
            .right(px(-BACKDROP_MARGIN))
            .bottom(px(-BACKDROP_MARGIN))
        });
        let specimen = div()
            .id("design-lab-specimen-composer")
            .relative()
            .w(px(w))
            .h(px(h))
            .flex_shrink_0()
            .rounded(px(radius_visual))
            .shadow(design_paint::shadows(&role.elevation, self.conditions.dark))
            .role(AxRole::Group)
            .aria_label("Composer specimen")
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.composer_pointer_down(event, window, cx);
                }),
            )
            .child(
                canvas(
                    move |bounds, _, _| bounds_cell.set(Some(bounds)),
                    move |bounds, _, window, _| {
                        if let Some(surface) = &surface {
                            surface.paint(bounds, window);
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
            .child(
                v_flex()
                    .absolute()
                    .inset_0()
                    .p_4()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .child(Input::new(&self.composer_input).appearance(false)),
                    )
                    .child(
                        h_flex()
                            .justify_between()
                            .child(Icon::new(IconName::Paperclip).small().text_color(muted))
                            .child(self.render_send(&palette)),
                    ),
            )
            .when_some(corner, |el, value| {
                el.child(self.render_corner_handle(value, max, w, chrome, window, cx))
            })
            .test_support();
        // The backdrop paints first, so the composer's shadow and material sit on it.
        div()
            .relative()
            .flex_shrink_0()
            .children(backdrop)
            .child(specimen)
            .into_any_element()
    }

    fn render_send(&self, palette: &ResolvedScheme) -> AnyElement {
        let bg = design_paint::role_color(palette, ColorRole::ActionAccent);
        let icon = palette.hex(ColorRole::IconSend).to_string();
        div()
            .id("design-lab-specimen-send")
            .size_8()
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(bg)
            .role(AxRole::Button)
            .aria_label("Send")
            .child(icon_swatch(
                "design-lab-icon-send",
                "Send icon",
                IconName::Send,
                &icon,
            ))
            .test_support()
            .into_any_element()
    }

    fn render_corner_handle(
        &self,
        value: f64,
        max: f64,
        width: f32,
        chrome: Chrome,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let r = (value.min(max)) as f32;
        let (x, y) = (width - r, r);
        let focused = self.corner_focus.is_focused(window);
        div()
            .id("design-lab-corner-handle")
            .absolute()
            .left(px(x - HANDLE_TARGET / 2.0))
            .top(px(y - HANDLE_TARGET / 2.0))
            .size(px(HANDLE_TARGET))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .track_focus(&self.corner_focus)
            .key_context(HANDLE_CONTEXT)
            .role(AxRole::Slider)
            .aria_label("Corner radius")
            .aria_value(format!("{} px", format_number(value)))
            .aria_numeric_value(value)
            .aria_min_numeric_value(0.0)
            .aria_max_numeric_value(max)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.begin_handle_drag(Handle::Corner, event, window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &StepUp, window, cx| {
                this.step_handle(Handle::Corner, 1.0, false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &StepDown, window, cx| {
                this.step_handle(Handle::Corner, -1.0, false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &StepUpLarge, window, cx| {
                this.step_handle(Handle::Corner, 1.0, true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &StepDownLarge, window, cx| {
                this.step_handle(Handle::Corner, -1.0, true, window, cx);
            }))
            .child(handle_dot(chrome, focused))
            .test_support()
            .into_any_element()
    }

    fn render_light_dial(
        &self,
        chrome: Chrome,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(angle) = self.handle_value(Handle::Light) else {
            return div().into_any_element();
        };
        // Absolute children sit inside the dial's 1 point border: place the handle about the
        // inner box's center, the same center the pointer math reads from `dial_bounds`.
        let inner = DIAL - 2.0;
        let radius = inner / 2.0 - 9.0;
        let rad = angle.to_radians();
        let hx = inner / 2.0 + radius * rad.cos() as f32;
        let hy = inner / 2.0 - radius * rad.sin() as f32;
        let bounds_cell = self.dial_bounds.clone();
        let focused = self.light_focus.is_focused(window);
        v_flex()
            .items_center()
            .gap_1()
            .child(
                div()
                    .id("design-lab-light-dial")
                    .test_support()
                    .relative()
                    .size(px(DIAL))
                    .rounded_full()
                    .border_1()
                    .border_color(chrome.border)
                    .bg(chrome.background)
                    .child(
                        canvas(
                            move |bounds, _, _| bounds_cell.set(Some(bounds)),
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(Icon::new(IconName::Sun).small().text_color(chrome.muted)),
                    )
                    .child(
                        div()
                            .id("design-lab-light-handle")
                            .absolute()
                            .left(px(hx - HANDLE_TARGET / 2.0))
                            .top(px(hy - HANDLE_TARGET / 2.0))
                            .size(px(HANDLE_TARGET))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .track_focus(&self.light_focus)
                            .key_context(HANDLE_CONTEXT)
                            .role(AxRole::Slider)
                            .aria_label("Light angle")
                            .aria_value(format!("{}°", format_number(angle)))
                            .aria_numeric_value(angle)
                            .aria_min_numeric_value(-180.0)
                            .aria_max_numeric_value(180.0)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                                    this.begin_handle_drag(Handle::Light, event, window, cx);
                                }),
                            )
                            .on_action(cx.listener(|this, _: &StepUp, window, cx| {
                                this.step_handle(Handle::Light, 1.0, false, window, cx);
                            }))
                            .on_action(cx.listener(|this, _: &StepDown, window, cx| {
                                this.step_handle(Handle::Light, -1.0, false, window, cx);
                            }))
                            .on_action(cx.listener(|this, _: &StepUpLarge, window, cx| {
                                this.step_handle(Handle::Light, 1.0, true, window, cx);
                            }))
                            .on_action(cx.listener(|this, _: &StepDownLarge, window, cx| {
                                this.step_handle(Handle::Light, -1.0, true, window, cx);
                            }))
                            .child(handle_dot(chrome, focused))
                            .test_support(),
                    ),
            )
            .child(div().text_xs().text_color(chrome.muted).child("Light"))
            .into_any_element()
    }

    fn render_toolbar(&self, design: &ResolvedDesign, cx: &mut Context<Self>) -> AnyElement {
        self.role_surface(
            "design-lab-specimen-toolbar",
            Role::Toolbar,
            design,
            Some(208.0),
            40.0,
            cx,
        )
        .role(AxRole::Toolbar)
        .aria_label("Toolbar specimen")
        .child(
            h_flex()
                .absolute()
                .inset_0()
                .px_1()
                .gap_1()
                .child(
                    Button::new("design-lab-specimen-tool-search")
                        .ghost()
                        .small()
                        .icon(IconName::Search)
                        .tooltip("Search"),
                )
                .child(
                    Button::new("design-lab-specimen-tool-files")
                        .ghost()
                        .small()
                        .icon(IconName::FolderTree)
                        .tooltip("Files"),
                )
                .child(
                    Button::new("design-lab-specimen-tool-terminal")
                        .ghost()
                        .small()
                        .icon(IconName::SquareTerminal)
                        .tooltip("Terminal"),
                )
                .child(
                    Button::new("design-lab-specimen-tool-review")
                        .ghost()
                        .small()
                        .icon(IconName::FileDiff)
                        .tooltip("Review"),
                )
                .child(
                    Button::new("design-lab-specimen-tool-settings")
                        .ghost()
                        .small()
                        .icon(IconName::Settings)
                        .tooltip("Settings"),
                ),
        )
        .test_support()
        .into_any_element()
    }

    fn render_rows(&self, design: &ResolvedDesign, cx: &mut Context<Self>) -> AnyElement {
        let scheme = self.scheme();
        let nav = design.palette_for(Role::Navigation).scheme(scheme).clone();
        let rows = [
            ("Home", IconName::House, ColorRole::IconHome, "home"),
            (
                "Projects",
                IconName::Folder,
                ColorRole::IconFolder,
                "folder",
            ),
            ("Profile", IconName::User, ColorRole::IconProfile, "profile"),
        ];
        let row_radius = design
            .roles
            .get(&Role::Row)
            .and_then(|r| corner_radius(&r.shape))
            .map(|r| (r as f32).min(14.0))
            .unwrap_or(0.0);
        let selection = design_paint::role_color(&nav, ColorRole::Selection);
        let selected_icon = nav.hex(ColorRole::IconSelection).to_string();
        let mut list = v_flex().absolute().inset_0().p_1().gap_1();
        for (i, (label, icon, color_role, key)) in rows.into_iter().enumerate() {
            let selected = self.specimen_row == i;
            let hex = if selected {
                selected_icon.clone()
            } else {
                nav.hex(color_role).to_string()
            };
            let icon_id: SharedString = if selected {
                "design-lab-icon-selection".into()
            } else {
                format!("design-lab-icon-{key}").into()
            };
            list = list.child(
                h_flex()
                    .id(SharedString::from(format!("design-lab-specimen-row-{i}")))
                    .h_8()
                    .px_2()
                    .gap_2()
                    .rounded(px(row_radius))
                    .when(selected, |el| el.bg(selection))
                    .role(AxRole::ListItem)
                    .aria_label(label)
                    .aria_selected(selected)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.specimen_row = i;
                            this.pointer_pick(Role::Row, cx);
                        }),
                    )
                    .child(icon_swatch(icon_id, format!("{label} icon"), icon, &hex))
                    .child(div().text_sm().child(label))
                    .test_support(),
            );
        }
        self.role_surface(
            "design-lab-specimen-nav",
            Role::Navigation,
            design,
            Some(184.0),
            104.0,
            cx,
        )
        .role(AxRole::List)
        .aria_label("Navigation specimen")
        .child(list)
        .test_support()
        .into_any_element()
    }

    fn render_popover(
        &self,
        design: &ResolvedDesign,
        secondary: Hsla,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.role_surface(
            "design-lab-specimen-popover",
            Role::Popover,
            design,
            Some(200.0),
            104.0,
            cx,
        )
        .role(AxRole::Group)
        .aria_label("Popover specimen")
        .child(
            v_flex()
                .absolute()
                .inset_0()
                .p_3()
                .gap_1()
                .child(div().text_sm().font_medium().child("Rename thread"))
                .child(div().text_sm().child("Move to project…"))
                .child(
                    div()
                        .text_xs()
                        .text_color(secondary)
                        .child("Floating elevation"),
                ),
        )
        .test_support()
        .into_any_element()
    }

    fn render_status(
        &self,
        design: &ResolvedDesign,
        palette: &ResolvedScheme,
        chrome: Chrome,
    ) -> AnyElement {
        // The design's status corner when it shapes the status role; the theme's otherwise.
        let radius = design
            .roles
            .get(&Role::Status)
            .filter(|r| !matches!(r.shape_origin, SlotOrigin::Default))
            .map_or(chrome.radius, |r| {
                px(corner_radius(&r.shape).unwrap_or(0.0) as f32)
            });
        let chips = [
            (
                "warning",
                "Warning",
                IconName::TriangleAlert,
                ColorRole::AttentionFg,
                ColorRole::AttentionBg,
            ),
            (
                "error",
                "Error",
                IconName::OctagonX,
                ColorRole::DangerFg,
                ColorRole::DangerBg,
            ),
            (
                "success",
                "Success",
                IconName::CircleCheck,
                ColorRole::SuccessFg,
                ColorRole::SuccessBg,
            ),
            (
                "approval",
                "Needs approval",
                IconName::ShieldCheck,
                ColorRole::ApprovalFg,
                ColorRole::ApprovalBg,
            ),
        ];
        let mut row = h_flex()
            .id("design-lab-specimen-status")
            .flex_wrap()
            .gap_2();
        for (key, label, icon, fg, bg) in chips {
            let fg_color = design_paint::role_color(palette, fg);
            row = row.child(
                h_flex()
                    .id(SharedString::from(format!(
                        "design-lab-specimen-status-{key}"
                    )))
                    .gap_1()
                    .px_2()
                    .py_0p5()
                    .rounded(radius)
                    .bg(design_paint::role_color(palette, bg))
                    .text_color(fg_color)
                    .text_xs()
                    .role(AxRole::Status)
                    .aria_label(format!("{label} status"))
                    .aria_value(fg.status_cue().unwrap_or_default())
                    .child(Icon::new(icon).xsmall().text_color(fg_color))
                    .child(label)
                    .test_support(),
            );
        }
        row.into_any_element()
    }

    fn render_search(
        &self,
        design: &ResolvedDesign,
        secondary: Hsla,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.role_surface(
            "design-lab-specimen-search",
            Role::Input,
            design,
            Some(240.0),
            34.0,
            cx,
        )
        .aria_label("Search specimen")
        .child(
            h_flex()
                .absolute()
                .inset_0()
                .px_2()
                .gap_1()
                .child(Icon::new(IconName::Search).small().text_color(secondary))
                .child(
                    div()
                        .flex_1()
                        .child(Input::new(&self.search_input).small().appearance(false)),
                ),
        )
        .test_support()
        .into_any_element()
    }

    fn render_terminal(&self, design: &ResolvedDesign, cx: &mut Context<Self>) -> AnyElement {
        let mono = cx.theme().mono_font_family.clone();
        self.role_surface(
            "design-lab-specimen-terminal",
            Role::TerminalHost,
            design,
            None,
            76.0,
            cx,
        )
        .w_full()
        .aria_label("Terminal specimen")
        .child(
            v_flex()
                .absolute()
                .inset_0()
                .p_2()
                .font_family(mono)
                .text_xs()
                .child("$ cargo test --locked")
                .child("running 42 tests")
                .child("test result: ok. 42 passed; 0 failed"),
        )
        .test_support()
        .into_any_element()
    }

    fn render_type(&self, design: &ResolvedDesign, cx: &mut Context<Self>) -> AnyElement {
        let palette = design
            .palette_for(Role::Content)
            .scheme(self.scheme())
            .clone();
        self.role_surface(
            "design-lab-specimen-type",
            Role::Content,
            design,
            None,
            72.0,
            cx,
        )
        .w_full()
        .aria_label("Type specimen")
        .child(
            v_flex()
                .absolute()
                .inset_0()
                .p_3()
                .gap_1()
                .child(div().text_base().font_semibold().child("Plan the release"))
                .child(
                    div()
                        .text_sm()
                        .text_color(design_paint::role_color(&palette, ColorRole::TextSecondary))
                        .child("Secondary text stays readable on this surface."),
                ),
        )
        .test_support()
        .into_any_element()
    }

    fn render_motion(
        &self,
        palette: &ResolvedScheme,
        chrome: Chrome,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let accent = design_paint::role_color(palette, ColorRole::ActionAccent);
        let focused = self.puck_focus.is_focused(window);
        let end = f64::from(TRACK - PUCK);
        v_flex()
            .gap_1()
            .child(
                div()
                    .id("design-lab-motion-track")
                    .relative()
                    .w(px(TRACK))
                    .h(px(PUCK + 8.0))
                    .rounded_full()
                    .bg(design_paint::role_color(palette, ColorRole::Separator))
                    .child(
                        div()
                            .id("design-lab-motion-puck")
                            .absolute()
                            .top(px(4.0))
                            .left(px(self.puck.x as f32))
                            .size(px(PUCK))
                            .rounded_full()
                            .bg(accent)
                            .border_2()
                            .border_color(if focused { chrome.ring } else { accent })
                            .cursor_pointer()
                            .track_focus(&self.puck_focus)
                            .key_context(HANDLE_CONTEXT)
                            .role(AxRole::Slider)
                            .aria_label("Motion specimen")
                            .aria_value(format!("{} px", format_number(self.puck.x.round())))
                            .aria_numeric_value(self.puck.x)
                            .aria_min_numeric_value(0.0)
                            .aria_max_numeric_value(end)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                                    this.begin_puck_drag(event, window, cx);
                                }),
                            )
                            .on_action(cx.listener(move |this, _: &StepUp, window, cx| {
                                this.settle_puck(None, end);
                                window.refresh();
                                cx.notify();
                            }))
                            .on_action(cx.listener(|this, _: &StepDown, window, cx| {
                                this.settle_puck(None, 0.0);
                                window.refresh();
                                cx.notify();
                            }))
                            .test_support(),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(design_paint::role_color(palette, ColorRole::TextSecondary))
                    .child(if self.conditions.reduced_motion {
                        "Drag or use the arrow keys. Reduced motion: moves without animating."
                    } else {
                        "Drag, throw or reverse. Arrow keys move it."
                    }),
            )
            .into_any_element()
    }

    // ---- Mode panels ----

    fn stepper(
        &self,
        node: &str,
        param: &'static str,
        label: &'static str,
        chrome: Chrome,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let recipe = self.editor.recipe();
        let range = param_range(recipe, node, param)?;
        let value = number_param(recipe, node, param)?;
        let step = step_for(range.unit, range.min, range.max);
        let key = format!("{node}-{param}");
        let down_node = node.to_string();
        let up_node = node.to_string();
        Some(
            h_flex()
                .gap_2()
                .min_w_0()
                .child(div().w_24().text_sm().child(label))
                .child(
                    Button::new(SharedString::from(format!("design-lab-step-{key}-down")))
                        .xsmall()
                        .outline()
                        .icon(IconName::Minus)
                        .tooltip(format!("Decrease {}", label.to_lowercase()))
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.set_param_number(&down_node, param, value - step, window, cx);
                        })),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("design-lab-value-{key}")))
                        .min_w_16()
                        .text_sm()
                        .text_center()
                        .role(AxRole::Label)
                        .aria_label(label)
                        .aria_value(format_with_unit(value, range.unit))
                        .child(format_with_unit(value, range.unit))
                        .test_support(),
                )
                .child(
                    Button::new(SharedString::from(format!("design-lab-step-{key}-up")))
                        .xsmall()
                        .outline()
                        .icon(IconName::Plus)
                        .tooltip(format!("Increase {}", label.to_lowercase()))
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.set_param_number(&up_node, param, value + step, window, cx);
                        })),
                )
                .child(div().text_xs().text_color(chrome.muted).child(format!(
                    "{} to {}",
                    format_with_unit(range.min.max(-9999.0), range.unit),
                    format_with_unit(range.max.min(9999.0), range.unit)
                )))
                .into_any_element(),
        )
    }

    #[cfg(not(target_os = "macos"))]
    fn render_gpu(
        &mut self,
        chrome: Chrome,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> AnyElement {
        Self::section("GPU specimens", chrome)
            .child(
                div()
                    .text_xs()
                    .text_color(chrome.muted)
                    .child("The GPU specimens need the Metal renderer."),
            )
            .into_any_element()
    }

    fn section(title: &str, chrome: Chrome) -> gpui_kit::Div {
        v_flex()
            .gap_2()
            .pt_3()
            .border_t_1()
            .border_color(chrome.border)
            .child(
                div()
                    .text_sm()
                    .font_semibold()
                    .child(title.to_string())
                    .test_text(title.to_string()),
            )
    }

    fn shared_note(
        &self,
        slot: Slot,
        design: &ResolvedDesign,
        chrome: Chrome,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let recipe = self.editor.recipe();
        let (node, _) = recipe.binding(self.selected_role, slot)?;
        let others: Vec<Role> = Role::ALL
            .into_iter()
            .filter(|r| *r != self.selected_role)
            .filter(|r| recipe.binding(*r, slot).is_some_and(|(n, _)| n == node))
            .filter(|r| design.roles.contains_key(r))
            .collect();
        if others.is_empty() {
            return None;
        }
        Some(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(div().text_xs().text_color(chrome.muted).child(format!(
                            "{node} is shared with {}.",
                            others.iter().map(|r| role_label(*r)).collect::<Vec<_>>().join(", ")
                        )))
                .child(
                    Button::new(SharedString::from(format!(
                        "design-lab-detach-{}",
                        slot_label(slot).to_lowercase()
                    )))
                    .xsmall()
                    .outline()
                    .label("Make separate")
                    .tooltip(format!(
                        "Give {} its own {}",
                        role_label(self.selected_role),
                        slot_label(slot).to_lowercase()
                    ))
                    .on_click(cx.listener(
                        move |this, _: &ClickEvent, window, cx| {
                            this.detach(slot, window, cx);
                        },
                    )),
                )
                .into_any_element(),
        )
    }

    fn render_make(
        &self,
        design: &ResolvedDesign,
        chrome: Chrome,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let recipe = self.editor.recipe();
        let role = self.selected_role;
        let palette_node = recipe.palette.clone();
        let icon_mode = text_param(recipe, &palette_node, "icon_mode")
            .unwrap_or("harmonized")
            .to_string();
        let mut panel = v_flex().id("design-lab-make").gap_3().min_w_0();

        // Colors.
        let mut modes = h_flex().gap_1();
        for mode in ["unified", "harmonized", "independent"] {
            let node = palette_node.clone();
            modes = modes.child(
                Button::new(SharedString::from(format!("design-lab-icon-mode-{mode}")))
                    .xsmall()
                    .ghost()
                    .label(capitalize(mode))
                    .chosen(icon_mode == mode)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.edit(
                            Edit::SetParam {
                                node: node.clone(),
                                param: "icon_mode".into(),
                                value: ParamValue::text(mode),
                            },
                            None,
                            window,
                            cx,
                        );
                    })),
            );
        }
        panel = panel.child(
            Self::section("Colors", chrome)
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().w_24().text_sm().child("Canvas"))
                        .child(div().w_40().child(Input::new(&self.canvas_input).small())),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().w_24().text_sm().child("Accent"))
                        .child(div().w_40().child(Input::new(&self.accent_input).small()))
                        .child(
                            div()
                                .text_xs()
                                .text_color(chrome.muted)
                                .child("Press Return to apply"),
                        ),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().w_24().text_sm().child("Icons"))
                        .child(modes),
                ),
        );

        // Shape.
        if let Some((node, _)) = recipe.binding(role, Slot::Shape) {
            let op = recipe
                .graph
                .get(&node)
                .map(|n| n.op.clone())
                .unwrap_or_default();
            let families: [(&str, &'static str); 5] = [
                ("Rounded", "shape.rounded_rect"),
                ("Continuous", "shape.continuous_rect"),
                ("Superellipse", "shape.truncated_superellipse"),
                ("Capsule", "shape.capsule"),
                ("Sharp", "shape.rect"),
            ];
            let mut row = h_flex().gap_1().flex_wrap();
            for (label, family) in families {
                let node = node.clone();
                row = row.child(
                    Button::new(SharedString::from(format!(
                        "design-lab-shape-{}",
                        label.to_lowercase()
                    )))
                    .xsmall()
                    .ghost()
                    .label(label)
                    .chosen(op == family)
                    .on_click(cx.listener(
                        move |this, _: &ClickEvent, window, cx| {
                            this.replace_operator(
                                &node,
                                family,
                                &[("radius", ParamValue::px(12.0))],
                                window,
                                cx,
                            );
                        },
                    )),
                );
            }
            let mut section = Self::section(&format!("Shape · {}", role_label(role)), chrome)
                .child(
                    div()
                        .text_xs()
                        .text_color(chrome.muted)
                        .child(format!("{node} ({op})")),
                )
                .child(row);
            for (param, label) in [
                ("radius", "Corner"),
                ("smoothing", "Smoothing"),
                ("exponent", "Exponent"),
                ("amount", "Inset"),
            ] {
                if let Some(stepper) = self.stepper(&node, param, label, chrome, cx) {
                    section = section.child(stepper);
                }
            }
            if let Some(note) = self.shared_note(Slot::Shape, design, chrome, cx) {
                section = section.child(note);
            }
            panel = panel.child(section);
        }

        // Material.
        if let Some((node, _)) = recipe.binding(role, Slot::Material) {
            let op = recipe
                .graph
                .get(&node)
                .map(|n| n.op.clone())
                .unwrap_or_default();
            let color = ["role", "tint", "from"]
                .iter()
                .find_map(|p| text_param(recipe, &node, p))
                .unwrap_or("elevated")
                .to_string();
            let families: [(&str, &'static str); 5] = [
                ("Pigment", "material.pigment"),
                ("Paper", "material.paper"),
                ("Gradient", "material.gradient"),
                ("Frost", "material.frost"),
                ("Glass", "material.glass"),
            ];
            let mut row = h_flex().gap_1().flex_wrap();
            for (label, family) in families {
                let node = node.clone();
                let color = color.clone();
                row = row.child(
                    Button::new(SharedString::from(format!(
                        "design-lab-material-{}",
                        label.to_lowercase()
                    )))
                    .xsmall()
                    .ghost()
                    .label(label)
                    .chosen(op == family)
                    .on_click(cx.listener(
                        move |this, _: &ClickEvent, window, cx| {
                            let c = ParamValue::text(&color);
                            this.replace_operator(
                                &node,
                                family,
                                &[
                                    ("role", c.clone()),
                                    ("tint", c.clone()),
                                    ("from", c),
                                    ("to", ParamValue::text("panel")),
                                ],
                                window,
                                cx,
                            );
                        },
                    )),
                );
            }
            let effective = design
                .roles
                .get(&role)
                .map(|r| (&r.material_origin, r.material != r.effective_material));
            let mut section = Self::section(&format!("Material · {}", role_label(role)), chrome)
                .child(
                    div()
                        .text_xs()
                        .text_color(chrome.muted)
                        .child(format!("{node} ({op})")),
                )
                .child(row);
            // What this window actually draws for the role, glass included: the
            // capability is visible per role, never inferred from the pixels.
            if let (Some(surface), Some(environment)) = (
                design_paint::RoleSurface::resolve(design, role, self.conditions.dark),
                self.glass_environment,
            ) {
                let (w, h) = self.composer_size();
                let status = surface.status(&environment, gpui_kit::size(px(w), px(h)));
                section = section.child(
                    div()
                        .id("design-lab-material-status")
                        .text_xs()
                        .text_color(chrome.muted)
                        .child(status.clone())
                        .test_text(status),
                );
            }
            if let Some((SlotOrigin::Fallback { reason, .. }, _)) = effective {
                let note = format!("Drawn as a fallback: {reason}");
                section = section.child(
                    div()
                        .text_xs()
                        .text_color(chrome.muted)
                        .child(note.clone())
                        .test_text(note),
                );
            }
            for (param, label) in [
                ("opacity", "Opacity"),
                ("tint_opacity", "Tint"),
                ("blur", "Blur"),
                ("refraction", "Refraction"),
                ("edge_light", "Edge light"),
                ("grain", "Grain"),
            ] {
                if let Some(stepper) = self.stepper(&node, param, label, chrome, cx) {
                    section = section.child(stepper);
                }
            }
            if let Some(note) = self.shared_note(Slot::Material, design, chrome, cx) {
                section = section.child(note);
            }
            panel = panel.child(section);
        }

        // Elevation.
        if let Some((node, _)) = recipe.binding(role, Slot::Elevation) {
            let level = text_param(recipe, &node, "level")
                .unwrap_or("raised")
                .to_string();
            let mut row = h_flex().gap_1().flex_wrap();
            for choice in ["ground", "recessed", "raised", "floating", "overlay"] {
                let node = node.clone();
                row = row.child(
                    Button::new(SharedString::from(format!("design-lab-elevation-{choice}")))
                        .xsmall()
                        .ghost()
                        .label(capitalize(choice))
                        .chosen(level == choice)
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.edit(
                                Edit::SetParam {
                                    node: node.clone(),
                                    param: "level".into(),
                                    value: ParamValue::text(choice),
                                },
                                None,
                                window,
                                cx,
                            );
                        })),
                );
            }
            let mut section =
                Self::section(&format!("Elevation · {}", role_label(role)), chrome).child(row);
            if let Some(resolved) = design.roles.get(&role) {
                section = section.child(
                    div()
                        .id("design-lab-elevation-profile")
                        .text_xs()
                        .text_color(chrome.muted)
                        .child(elevation_text(&resolved.elevation))
                        .test_support(),
                );
            }
            if let Some(note) = self.shared_note(Slot::Elevation, design, chrome, cx) {
                section = section.child(note);
            }
            panel = panel.child(section);
        }

        // Light.
        if let Some(light) = recipe.lighting.clone() {
            let mut section = Self::section("Light", chrome);
            for (param, label) in [
                ("angle", "Angle"),
                ("intensity", "Strength"),
                ("softness", "Softness"),
            ] {
                if let Some(stepper) = self.stepper(&light, param, label, chrome, cx) {
                    section = section.child(stepper);
                }
            }
            panel = panel.child(section);
        }

        // Motion.
        let motion_node = recipe
            .binding(role, Slot::Motion)
            .or_else(|| recipe.binding(Role::WorkspaceGround, Slot::Motion))
            .map(|(n, _)| n);
        if let Some(node) = motion_node {
            let mut section = Self::section("Motion", chrome);
            for (param, label) in [
                ("stiffness", "Stiffness"),
                ("damping", "Damping"),
                ("mass", "Mass"),
            ] {
                if let Some(stepper) = self.stepper(&node, param, label, chrome, cx) {
                    section = section.child(stepper);
                }
            }
            panel = panel.child(section);
        }

        // Contrast.
        let scheme = design.palette.scheme(self.scheme());
        let mut report = v_flex().id("design-lab-contrast").gap_1();
        for (fg, bg, ratio, target) in dl::palette::contrast_report(scheme) {
            let pass = ratio + 1e-9 >= target;
            report = report.child(
                h_flex()
                    .gap_2()
                    .text_xs()
                    .child(div().flex_1().min_w_0().child(format!(
                        "{} on {}",
                        color_label(fg),
                        color_label(bg).to_lowercase()
                    )))
                    .child(div().child(format!("{ratio:.2}:1 (needs {target}:1)")))
                    .child(if pass {
                        Tag::success().xsmall().child("Meets")
                    } else {
                        Tag::danger().xsmall().child("Below")
                    }),
            );
        }
        panel = panel.child(Self::section("Contrast", chrome).child(report));
        panel.into_any_element()
    }

    fn render_graph(&self, chrome: Chrome, cx: &mut Context<Self>) -> AnyElement {
        let recipe = self.editor.recipe();
        let mut panel = v_flex().id("design-lab-graph").gap_3().min_w_0();

        if let Some((node, param)) = self.selected_param.clone() {
            let hint = param_range(recipe, &node, &param)
                .map(|r| {
                    format!(
                        "{} to {}",
                        format_with_unit(r.min.max(-9999.0), r.unit),
                        format_with_unit(r.max.min(9999.0), r.unit)
                    )
                })
                .or_else(|| {
                    recipe
                        .graph
                        .get(&node)
                        .and_then(|n| operator(&n.op, n.version))
                        .and_then(|op| op.params.iter().find(|p| p.name == param))
                        .map(|p| kind_hint(p.kind))
                })
                .unwrap_or_default();
            panel = panel.child(
                v_flex()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .child(format!("{node} · {param}")),
                    )
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                Button::new("design-lab-graph-decrement")
                                    .xsmall()
                                    .outline()
                                    .icon(IconName::Minus)
                                    .tooltip("Decrease")
                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                        this.step_selected_param(-1.0, window, cx);
                                    })),
                            )
                            .child(div().w_48().child(Input::new(&self.value_input).small()))
                            .child(
                                Button::new("design-lab-graph-increment")
                                    .xsmall()
                                    .outline()
                                    .icon(IconName::Plus)
                                    .tooltip("Increase")
                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                        this.step_selected_param(1.0, window, cx);
                                    })),
                            )
                            .child(
                                Button::new("design-lab-graph-apply")
                                    .xsmall()
                                    .outline()
                                    .label("Apply")
                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                        this.apply_value_input(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("design-lab-graph-reset")
                                    .xsmall()
                                    .ghost()
                                    .label("Use default")
                                    .on_click(cx.listener(
                                        move |this, _: &ClickEvent, window, cx| {
                                            if let Some((node, param)) = this.selected_param.clone()
                                            {
                                                this.edit(
                                                    Edit::ClearParam { node, param },
                                                    None,
                                                    window,
                                                    cx,
                                                );
                                            }
                                        },
                                    )),
                            ),
                    )
                    .child(div().text_xs().text_color(chrome.muted).child(hint)),
            );
        } else {
            panel = panel.child(
                div()
                    .text_sm()
                    .text_color(chrome.muted)
                    .child("Choose a parameter to edit it."),
            );
        }

        // Nodes.
        let mut nodes = v_flex().gap_2();
        for (id, node) in &recipe.graph {
            let mut params = v_flex().gap_0p5();
            if let Some(def) = operator(&node.op, node.version) {
                for param in def.params {
                    let set = node.params.get(param.name);
                    let shown = match set {
                        Some(value) => format_value(value),
                        None => param
                            .default
                            .filter(|d| d.is_finite())
                            .map(|d| format!("{} (default)", format_number(d)))
                            .unwrap_or_else(|| "unset".to_string()),
                    };
                    let selected = self
                        .selected_param
                        .as_ref()
                        .is_some_and(|(n, p)| n == id && p == param.name);
                    let node_id = id.clone();
                    let name = param.name.to_string();
                    params = params.child(
                        h_flex()
                            .id(SharedString::from(format!(
                                "design-lab-graph-param-{id}-{}",
                                param.name
                            )))
                            .gap_2()
                            .px_2()
                            .py_0p5()
                            .rounded(chrome.radius)
                            .text_xs()
                            .cursor_pointer()
                            .when(selected, |el| el.bg(chrome.secondary))
                            .role(AxRole::Button)
                            .aria_label(format!("{id} {}", param.name))
                            .aria_value(shown.clone())
                            .aria_selected(selected)
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.select_param(node_id.clone(), name.clone(), window, cx);
                            }))
                            .child(div().w_24().child(param.name))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(chrome.muted)
                                    .child(shown),
                            )
                            .test_support(),
                    );
                }
            }
            nodes = nodes.child(
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_2()
                            .text_sm()
                            .child(div().font_medium().child(id.clone()))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(chrome.muted)
                                    .child(node.op.clone()),
                            )
                            .when_some(node.pattern.clone(), |el, p| {
                                el.child(Tag::secondary().xsmall().child(format!("from {p}")))
                            }),
                    )
                    .child(params),
            );
        }
        panel = panel.child(Self::section("Nodes", chrome).child(nodes));

        // Bindings for the selected role.
        let role = self.selected_role;
        let mut bindings = v_flex().gap_2();
        for slot in [Slot::Shape, Slot::Material, Slot::Elevation, Slot::Motion] {
            let bound = recipe
                .roles
                .get(&role)
                .and_then(|b| b.slots.get(&slot))
                .cloned();
            let mut row = h_flex()
                .gap_1()
                .flex_wrap()
                .child(div().w_20().text_xs().child(slot_label(slot)));
            let compatible: Vec<String> = recipe
                .graph
                .iter()
                .filter(|(_, n)| {
                    operator(&n.op, n.version).is_some_and(|op| op.output == slot.port())
                })
                .map(|(id, _)| id.clone())
                .collect();
            row = row.child(
                Button::new(SharedString::from(format!(
                    "design-lab-bind-{}-{}-inherit",
                    role.as_str(),
                    slot_label(slot).to_lowercase()
                )))
                .xsmall()
                .ghost()
                .label("Inherit")
                .chosen(bound.is_none())
                .on_click(cx.listener(
                    move |this, _: &ClickEvent, window, cx| {
                        this.edit(
                            Edit::Bind {
                                role,
                                slot,
                                node: None,
                            },
                            None,
                            window,
                            cx,
                        );
                    },
                )),
            );
            for id in compatible {
                let selected = bound.as_deref() == Some(id.as_str());
                let target = id.clone();
                row = row.child(
                    Button::new(SharedString::from(format!(
                        "design-lab-bind-{}-{}-{id}",
                        role.as_str(),
                        slot_label(slot).to_lowercase()
                    )))
                    .xsmall()
                    .ghost()
                    .label(id)
                    .chosen(selected)
                    .on_click(cx.listener(
                        move |this, _: &ClickEvent, window, cx| {
                            this.edit(
                                Edit::Bind {
                                    role,
                                    slot,
                                    node: Some(target.clone()),
                                },
                                None,
                                window,
                                cx,
                            );
                        },
                    )),
                );
            }
            bindings = bindings.child(row);
        }
        panel = panel.child(
            Self::section(&format!("Bindings · {}", role_label(role)), chrome).child(bindings),
        );
        panel.into_any_element()
    }

    fn render_understand(&self, chrome: Chrome, cx: &mut Context<Self>) -> AnyElement {
        let mut panel = v_flex().id("design-lab-understand").gap_3().min_w_0();
        let scale = self.infer_scale;
        panel = panel.child(
            Self::section(&format!("Infer {} from a screenshot", role_label(self.selected_role).to_lowercase()), chrome)
                .child(
                    div()
                        .text_xs()
                        .text_color(chrome.muted)
                        .child("Choose a PNG of one surface on its ground. Inference proposes candidates; nothing changes until you use one."),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .child(
                            Button::new("design-lab-infer")
                                .small()
                                .outline()
                                .icon(IconName::Image)
                                .label("Infer from image…")
                                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.prompt_infer(window, cx))),
                        )
                        .child(div().w_2())
                        .child(
                            Button::new("design-lab-infer-scale-1")
                                .xsmall()
                                .ghost()
                                .label("1x")
                                .chosen(scale == 1.0)
                                .tooltip("The image is at 1 pixel per point")
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.infer_scale = 1.0;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("design-lab-infer-scale-2")
                                .xsmall()
                                .ghost()
                                .label("2x")
                                .chosen(scale == 2.0)
                                .tooltip("The image is a Retina capture")
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.infer_scale = 2.0;
                                    cx.notify();
                                })),
                        ),
                ),
        );
        if let Some(capture) = &self.capture {
            panel = panel.child(self.render_capture(capture, chrome, cx));
        }
        match &self.inference {
            Some(Job::Running) => {
                panel = panel.child(
                    div()
                        .id("design-lab-inferring")
                        .text_xs()
                        .text_color(chrome.muted)
                        .child("Fitting shapes and materials…")
                        .test_support(),
                );
            }
            Some(Job::Done(Ok(local))) => {
                panel = panel.child(self.render_local_inference(local, chrome, cx));
            }
            Some(Job::Done(Err(err))) => {
                panel = panel.child(
                    Alert::warning("design-lab-infer-error", err.clone())
                        .title("Could not infer")
                        .small(),
                );
            }
            None => {}
        }
        if self.capture.is_some() {
            panel = panel.child(self.render_pattern_language(chrome, cx));
        }
        panel = panel.child(
            Self::section("Reuse", chrome).child(
                h_flex().child(
                    Button::new("design-lab-save-pattern")
                        .small()
                        .outline()
                        .label(format!(
                            "Save {} as pattern",
                            role_label(self.selected_role).to_lowercase()
                        ))
                        .on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.save_role_pattern(cx)),
                        ),
                ),
            ),
        );
        panel.into_any_element()
    }

    /// The capture and its selection (closeout step 6). Dragging across the thumbnail selects
    /// the part analyzed here and sent to Theorem; nothing outside it leaves this Mac.
    fn render_capture(
        &self,
        capture: &LabCapture,
        chrome: Chrome,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        const MAX_WIDTH: f64 = 320.0;
        const MAX_HEIGHT: f64 = 200.0;
        let size = capture.size;
        let k = (MAX_WIDTH / f64::from(size.width))
            .min(MAX_HEIGHT / f64::from(size.height))
            .min(2.0);
        let scaled = move |v: u32| px((f64::from(v) * k) as f32);
        let selection = capture.selection;
        let whole = selection.covers(size);
        let bounds_cell = self.capture_bounds.clone();
        let note = if whole {
            format!(
                "Whole image, {} × {} px. Drag across it to analyze and send only part of it.",
                size.width, size.height
            )
        } else {
            format!(
                "Selection {} × {} px of {} × {}. Only the selection is analyzed and sent.",
                selection.width, selection.height, size.width, size.height
            )
        };
        v_flex()
            .id("design-lab-capture")
            .gap_1()
            .child(
                div().border_1().border_color(chrome.border).child(
                    div()
                        .id("design-lab-capture-thumbnail")
                        .relative()
                        .w(scaled(size.width))
                        .h(scaled(size.height))
                        .cursor_crosshair()
                        .on_mouse_down(MouseButton::Left, cx.listener(Self::capture_pointer_down))
                        .child(img(capture.image.clone()).size_full())
                        .child(
                            canvas(
                                move |bounds, _, _| bounds_cell.set(Some(bounds)),
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full(),
                        )
                        .when(!whole, |el| {
                            el.child(
                                div()
                                    .absolute()
                                    .left(scaled(selection.x))
                                    .top(scaled(selection.y))
                                    .w(scaled(selection.width))
                                    .h(scaled(selection.height))
                                    .border_2()
                                    .border_color(chrome.ring),
                            )
                        })
                        .test_support(),
                ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(chrome.muted)
                            .child(note.clone())
                            .test_text(note),
                    )
                    .child(
                        Button::new("design-lab-capture-whole")
                            .xsmall()
                            .ghost()
                            .label("Whole image")
                            .disabled(whole)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.select_whole_capture(cx)
                            })),
                    ),
            )
            .into_any_element()
    }

    fn estimate_row(
        name: &str,
        value: &str,
        origin: &Origin,
        interval: Option<(f64, f64)>,
        chrome: Chrome,
    ) -> gpui_kit::Div {
        h_flex()
            .gap_2()
            .text_xs()
            .child(div().w_32().child(name.to_string()))
            .child(div().flex_1().min_w_0().child(value.to_string()))
            .child(Tag::secondary().xsmall().child(origin_label(origin)))
            .when_some(interval, |el, (lo, hi)| {
                el.child(
                    div()
                        .text_color(chrome.muted)
                        .child(format!("{lo:.2} to {hi:.2}")),
                )
            })
    }

    /// A result for the captured role (`DL-011`): its label, an optional note and details,
    /// what applying it to the role changes, and two commands. Apply composes the result's
    /// role onto the design being edited; Replace swaps in the whole result, its fitted
    /// palette and pins included.
    fn proposal(
        &self,
        id: SharedString,
        label: String,
        note: Option<String>,
        details: Option<AnyElement>,
        result: Recipe,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let chrome = Self::chrome(cx);
        let role = self.capture.as_ref().map_or(self.selected_role, |c| c.role);
        let role_name = role_label(role).to_lowercase();
        let composition = compose_role(self.editor.recipe(), &result, role);
        let (lines, can_apply) = match &composition {
            Ok(c) if c.changes.is_empty() && c.pins.is_empty() => (
                vec![format!("The {role_name} already looks like this.")],
                false,
            ),
            Ok(c) => {
                let mut lines: Vec<String> = c
                    .changes
                    .iter()
                    .map(|change| {
                        let before = match &change.before {
                            Some((node, Some(from))) => format!(
                                "{} (from the {})",
                                describe_node(node),
                                role_label(*from).to_lowercase()
                            ),
                            Some((node, None)) => describe_node(node),
                            None => "none".to_string(),
                        };
                        format!(
                            "{}: {before} → {}",
                            slot_label(change.slot),
                            describe_node(&change.after)
                        )
                    })
                    .collect();
                lines.extend(c.pins.iter().map(|p| {
                    let schemes: Vec<String> = [("light", &p.pin.light), ("dark", &p.pin.dark)]
                        .into_iter()
                        .filter_map(|(scheme, hex)| {
                            hex.as_ref().map(|h| format!("{h} in {scheme}"))
                        })
                        .collect();
                    format!("{} color: {}", color_label(p.role), schemes.join(", "))
                }));
                if !c.inherited_by.is_empty() {
                    let names: Vec<String> = c
                        .inherited_by
                        .iter()
                        .map(|r| role_label(*r).to_lowercase())
                        .collect();
                    lines.push(format!(
                        "Also changes the {}, which draws from the {role_name}.",
                        names.join(", ")
                    ));
                }
                lines.push("The palette, light and other roles stay as they are.".to_string());
                (lines, true)
            }
            Err(refusal) => (vec![capitalize(&refusal.to_string())], false),
        };
        let preview = self.result_preview(
            &id,
            role,
            &result,
            composition.as_ref().ok().filter(|_| can_apply),
            cx,
        );
        let dark = self.conditions.dark;
        let mut specimens = h_flex()
            .id(SharedString::from(format!("{id}-specimens")))
            .items_start()
            .flex_wrap()
            .gap_2()
            .role(AxRole::Group)
            .aria_label(format!("The {role_name} now and after each command"));
        if let Ok(now) = &self.resolved {
            specimens = specimens.child(result_specimen(
                format!("{id}-now").into(),
                "Now",
                Ok(now),
                role,
                dark,
                chrome,
            ));
        }
        if let Some(applied) = &preview.applied {
            specimens = specimens.child(result_specimen(
                format!("{id}-applied").into(),
                "After Apply",
                applied.as_ref(),
                role,
                dark,
                chrome,
            ));
        }
        specimens = specimens.child(result_specimen(
            format!("{id}-replaced").into(),
            "After Replace",
            preview.replaced.as_ref(),
            role,
            dark,
            chrome,
        ));
        let diff_text = lines.join(" ");
        let mut diff = v_flex().gap_0p5().text_xs();
        for line in lines {
            diff = diff.child(div().child(line));
        }
        let apply_result = result.clone();
        v_flex()
            .id(id.clone())
            .gap_1()
            .p_2()
            .rounded(chrome.radius)
            .border_1()
            .border_color(chrome.border)
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .font_medium()
                            .child(label),
                    )
                    .when_some(note, |el, note| {
                        el.child(div().text_xs().text_color(chrome.muted).child(note))
                    }),
            )
            .when_some(details, |el, details| el.child(details))
            .child(specimens)
            .child(
                diff.id(SharedString::from(format!("{id}-diff")))
                    .text_color(chrome.muted)
                    .test_text(diff_text)
                    .test_support(),
            )
            .child(
                h_flex()
                    .gap_1()
                    .justify_end()
                    .child(
                        Button::new(SharedString::from(format!("{id}-replace")))
                            .xsmall()
                            .ghost()
                            .label("Replace design")
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.replace_recipe(result.clone(), window, cx);
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("{id}-compose")))
                            .xsmall()
                            .outline()
                            .label(format!("Apply to {role_name}"))
                            .disabled(!can_apply)
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.compose_result(&apply_result, role, window, cx);
                            })),
                    ),
            )
    }

    /// What `result`'s card would leave the design as, resolved under the Lab's conditions:
    /// after Apply when `composition` changes the role, and after Replace. Each is resolved
    /// from the recipe the editor would then hold, so the picture is what the command makes
    /// or why the command would be refused.
    fn result_preview(
        &self,
        id: &SharedString,
        role: Role,
        result: &Recipe,
        composition: Option<&RoleComposition>,
        cx: &App,
    ) -> Rc<ResultPreview> {
        if let Some(preview) = self.previews.borrow().get(id)
            && preview.role == role
            && preview.result == *result
        {
            return preview.clone();
        }
        let options = self.specimen_options(cx);
        let current = self.editor.recipe();
        let preview = Rc::new(ResultPreview {
            role,
            result: result.clone(),
            applied: composition.map(|c| {
                c.apply(current)
                    .and_then(|recipe| resolve_recipe(&recipe.normalized(), &options))
            }),
            replaced: resolve_recipe(&result.normalized(), &options),
        });
        self.previews
            .borrow_mut()
            .insert(id.clone(), preview.clone());
        preview
    }

    fn render_local_inference(
        &self,
        local: &LocalInference,
        chrome: Chrome,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let inference = &local.inference;
        let mut list = v_flex().gap_2();
        for (i, candidate) in inference.candidates.iter().enumerate() {
            let mut estimates = v_flex().gap_0p5();
            for e in &candidate.estimates {
                estimates = estimates.child(Self::estimate_row(
                    &e.name, &e.value, &e.origin, e.interval, chrome,
                ));
            }
            list = list.child(
                self.proposal(
                    SharedString::from(format!("design-lab-candidate-{i}")),
                    candidate.label.clone(),
                    Some(format!("residual {:.2}", candidate.residual)),
                    Some(estimates.into_any_element()),
                    candidate.recipe.clone(),
                    cx,
                )
                .test_support(),
            );
        }
        let count = inference.candidates.len();
        let method = format!(
            "Fitted by {}. Residual: {}.",
            inference.method.version, inference.method.objective
        );
        let mut section = Self::section(
            &format!(
                "{count} shape {}",
                if count == 1 {
                    "candidate"
                } else {
                    "candidates"
                }
            ),
            chrome,
        )
        .child(Self::destination_row(
            "design-lab-inference-destination",
            Tag::secondary().xsmall().child("This Mac"),
            "Analyzed here. Nothing was sent.".into(),
            chrome,
        ))
        .child(
            div()
                .id("design-lab-inference-method")
                .text_xs()
                .text_color(chrome.muted)
                .child(method.clone())
                .test_text(method)
                .test_support(),
        )
        .child(list);
        if !local.material_alternatives.is_empty() {
            let mut materials = v_flex().gap_2();
            for (kind, recipe) in &local.material_alternatives {
                let note = local.material.hypothesis(kind).map(|h| {
                    format!(
                        "opacity {:.2} to {:.2}",
                        h.opacity_interval.0, h.opacity_interval.1
                    )
                });
                materials = materials.child(
                    self.proposal(
                        SharedString::from(format!("design-lab-material-{kind}")),
                        capitalize(kind),
                        note,
                        None,
                        recipe.clone(),
                        cx,
                    )
                    .test_support(),
                );
            }
            section = section
                .child(
                    div()
                        .text_xs()
                        .text_color(chrome.muted)
                        .child("This image fits more than one material. Each one below is the best shape with that material."),
                )
                .child(materials);
        }
        if !inference.unidentifiable.is_empty() {
            section = section.child(div().text_xs().text_color(chrome.muted).child(format!(
                "Not identifiable from this image: {}.",
                inference.unidentifiable.join(", ")
            )));
        }
        if !inference.next_evidence.is_empty() {
            section = section.child(div().text_xs().text_color(chrome.muted).child(format!(
                "To narrow it down: {}.",
                inference.next_evidence.join("; ")
            )));
        }
        section.into_any_element()
    }

    /// Where a result comes from or a capture goes: a tag naming it and a line saying what
    /// that means, so local and shared work are never confused.
    fn destination_row(
        id: &'static str,
        tag: Tag,
        text: String,
        chrome: Chrome,
    ) -> impl IntoElement {
        h_flex()
            .id(id)
            .gap_1p5()
            .items_start()
            .child(tag)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_xs()
                    .text_color(chrome.muted)
                    .child(text.clone())
                    .test_text(text),
            )
            .test_support()
    }

    fn render_pattern_language(&self, chrome: Chrome, cx: &mut Context<Self>) -> AnyElement {
        let running = matches!(self.service, Some(Job::Running));
        let destination = self.controller.read(cx).pattern_language_destination();
        let (tag, to) = match &destination {
            Some(d) => (
                Tag::info().xsmall().child(d.label.clone()),
                format!(
                    "Shared: sends the selected pixels to \"{}\", where Pattern Language stores them as evidence and records a design run you and Theo can both read. Nothing changes here until you use a result.",
                    d.label
                ),
            ),
            None => (
                Tag::secondary().xsmall().child("Not connected"),
                "No Theorem environment is connected, so nothing can be sent. The analysis above stays on this Mac.".to_string(),
            ),
        };
        let mut section =
            Self::section("Pattern Language", chrome)
                .id("design-lab-pattern-language")
                .child(Self::destination_row(
                    "design-lab-pattern-language-destination",
                    tag,
                    to,
                    chrome,
                ))
                .child(
                    h_flex().child(
                        Button::new("design-lab-ask-pattern-language")
                            .small()
                            .outline()
                            .label(if running {
                                "Asking Pattern Language…"
                            } else {
                                "Ask Pattern Language"
                            })
                            .loading(running)
                            .disabled(running)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.ask_pattern_language(cx)
                            })),
                    ),
                );
        match &self.service {
            Some(Job::Done(Err(err))) => {
                section = section.child(
                    div()
                        .w_full()
                        .child(
                            Alert::warning("design-lab-pattern-language-error", err.clone())
                                .title("Pattern Language did not answer")
                                .small(),
                        )
                        .test_text(err.clone()),
                );
            }
            Some(Job::Done(Ok(service))) => {
                let sent = &service.sent;
                let what = if sent.rect.covers(sent.source) {
                    format!(
                        "the whole image, {} × {} px",
                        sent.source.width, sent.source.height
                    )
                } else {
                    format!(
                        "the selection, {} × {} px of {} × {}",
                        sent.rect.width, sent.rect.height, sent.source.width, sent.source.height
                    )
                };
                let sent_note = format!(
                    "Sent {what} ({} bytes, pixels only) to \"{}\". Theorem stored it as evidence {}.",
                    sent.bytes,
                    service.destination.label,
                    short_id(&service.evidence.evidence_id)
                );
                section = section.child(
                    div()
                        .id("design-lab-pattern-language-sent")
                        .child(
                            div()
                                .text_xs()
                                .text_color(chrome.muted)
                                .child(sent_note.clone())
                                .test_text(sent_note),
                        )
                        .test_support(),
                );
                let mut written = service.import_receipt.writes.len();
                let mut active_changed = service.import_receipt.active_changed;
                match &service.inferred {
                    Err(err) => {
                        section = section
                            .child(
                                div()
                                    .w_full()
                                    .child(
                                        Alert::warning(
                                            "design-lab-pattern-language-infer-error",
                                            err.clone(),
                                        )
                                        .title("Pattern Language did not infer")
                                        .small(),
                                    )
                                    .test_text(err.clone()),
                            )
                            .child({
                                let kept = "The evidence stays in Theorem; asking again uses it.";
                                div()
                                    .text_xs()
                                    .text_color(chrome.muted)
                                    .child(kept)
                                    .test_text(kept)
                            });
                    }
                    Ok(inferred) => {
                        written += inferred.receipt.writes.len();
                        active_changed |= inferred.receipt.active_changed;
                        let run = &inferred.result;
                        let mut estimates = v_flex().gap_0p5();
                        for e in &run.estimates {
                            estimates = estimates.child(Self::estimate_row(
                                &e.name, &e.value, &e.origin, e.interval, chrome,
                            ));
                        }
                        section = section
                    .child(
                        div()
                            .id("design-lab-pattern-language-run")
                            .text_xs()
                            .text_color(chrome.muted)
                            .child(format!(
                                "Run {} over evidence {}. The evidence determined {:.0}% of the estimates (coverage, not a probability).",
                                short_id(&run.run_node_id),
                                short_id(&service.evidence.evidence_id),
                                run.determined_fraction * 100.0
                            ))
                            .test_support(),
                    )
                    .child(
                        self.proposal(
                            SharedString::from("design-lab-pattern-language-program"),
                            "Inferred program".into(),
                            Some(short_id(&run.program_id).to_string()),
                            Some(estimates.into_any_element()),
                            run.recipe.clone(),
                            cx,
                        )
                        .test_support(),
                    );
                        for (i, alt) in run.alternatives.iter().enumerate() {
                            section = section.child(
                                self.proposal(
                                    SharedString::from(format!(
                                        "design-lab-pattern-language-alt-{i}"
                                    )),
                                    capitalize(&alt.label),
                                    Some(short_id(&alt.program_id).to_string()),
                                    None,
                                    alt.recipe.clone(),
                                    cx,
                                )
                                .test_support(),
                            );
                        }
                        if !run.unidentifiable.is_empty() {
                            section = section.child(
                                div().text_xs().text_color(chrome.muted).child(format!(
                                    "Not identifiable from this evidence: {}.",
                                    run.unidentifiable.join(", ")
                                )),
                            );
                        }
                        if !run.next_evidence.is_empty() {
                            section =
                                section.child(div().text_xs().text_color(chrome.muted).child(
                                    format!("To narrow it down: {}.", run.next_evidence.join("; ")),
                                ));
                        }
                        for note in run.failures.iter().chain(&run.limitations) {
                            section = section.child(
                                div().text_xs().text_color(chrome.muted).child(note.clone()),
                            );
                        }
                    }
                }
                section = section.child(div().text_xs().text_color(chrome.muted).child(
                    if active_changed {
                        format!("Theorem recorded {written} records and changed the active design.")
                    } else {
                        format!(
                            "Theorem recorded {written} records. The active design is unchanged."
                        )
                    },
                ));
            }
            Some(Job::Running) | None => {}
        }
        section.test_support().into_any_element()
    }

    /// The design Theorem's workbench scope selected, what this Mac paints, and the
    /// controls to preview or apply it (closeout step 3).
    fn render_shared_design(&self, chrome: Chrome, cx: &mut Context<Self>) -> AnyElement {
        let running = matches!(self.shared, Some(Job::Running));
        let muted = |text: String| {
            div()
                .text_xs()
                .text_color(chrome.muted)
                .child(text.clone())
                .test_text(text)
        };
        let mut section = v_flex()
            .id("design-lab-shared")
            .gap_1p5()
            .child(div().text_sm().font_semibold().child("Shared design"))
            .child(muted(
                "The design Theorem selected for the workbench. Preview shows it here; Apply makes it this Mac's active design."
                    .into(),
            ))
            .child(
                h_flex().child(
                    Button::new("design-lab-shared-read")
                        .small()
                        .outline()
                        .label(if running {
                            "Checking Theorem…"
                        } else {
                            "Check Theorem"
                        })
                        .loading(running)
                        .disabled(running)
                        .on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.read_shared_design(cx)),
                        ),
                ),
            );
        match &self.shared {
            Some(Job::Done(Err(err))) => {
                section = section.child(
                    div()
                        .w_full()
                        .child(
                            Alert::warning("design-lab-shared-error", err.clone())
                                .title("Could not read the shared design")
                                .small(),
                        )
                        .test_text(err.clone()),
                );
            }
            Some(Job::Done(Ok(shared))) => {
                let desired = &shared.desired;
                section = section.child(
                    div()
                        .id("design-lab-shared-selection")
                        .child(muted(format!(
                            "\"{}\", revision {}, approved by {}, read from \"{}\".",
                            desired.recipe.name,
                            short_id(&desired.revision_id),
                            desired.approved_by,
                            shared.source.label
                        )))
                        .test_support(),
                );
                section = section.child(self.render_shared_receipt(chrome, cx));
                match self
                    .controller
                    .read(cx)
                    .appearance
                    .desired_vs_effective(desired)
                {
                    Ok(compare) => {
                        let shows = compare
                            .effective_program
                            .as_deref()
                            .map(|p| format!("program {}", short_id(p)))
                            .unwrap_or_else(|| "the built-in theme".to_string());
                        section = section.child(
                            v_flex()
                                .id("design-lab-shared-compare")
                                .gap_0p5()
                                .child(muted(format!(
                                    "Wants program {}.",
                                    short_id(&compare.desired_program)
                                )))
                                .child(muted(format!("This Mac shows {shows}.")))
                                .child(
                                    h_flex()
                                        .child(if compare.applied {
                                            Tag::success().xsmall().child("Applied")
                                        } else {
                                            Tag::secondary().xsmall().child("Not applied")
                                        })
                                        .test_text(if compare.applied {
                                            "Applied"
                                        } else {
                                            "Not applied"
                                        }),
                                )
                                .children(compare.projected.iter().map(|p| {
                                    muted(format!(
                                        "{}: {} is drawn as {} here.",
                                        role_label(p.role),
                                        p.requested,
                                        p.effective
                                    ))
                                }))
                                .test_support(),
                        );
                        section = section.child(
                            h_flex()
                                .gap_1()
                                .child(
                                    Button::new("design-lab-shared-preview")
                                        .small()
                                        .outline()
                                        .label("Preview")
                                        .tooltip("Preview the shared design on the workbench")
                                        .disabled(compare.applied)
                                        .on_click(cx.listener(
                                            |this, _: &ClickEvent, window, cx| {
                                                this.preview_shared_design(window, cx)
                                            },
                                        )),
                                )
                                .child(
                                    Button::new("design-lab-shared-apply")
                                        .small()
                                        .primary()
                                        .label("Apply")
                                        .tooltip("Make the shared design this Mac's active design")
                                        .disabled(compare.applied)
                                        .on_click(cx.listener(
                                            |this, _: &ClickEvent, window, cx| {
                                                this.apply_shared_design(window, cx)
                                            },
                                        )),
                                ),
                        );
                    }
                    Err(refusal) => {
                        let text = refusal.to_string();
                        section = section.child(
                            div()
                                .w_full()
                                .child(
                                    Alert::warning("design-lab-shared-refused", text.clone())
                                        .title("This Mac will not use the shared design")
                                        .small(),
                                )
                                .test_text(text),
                        );
                    }
                }
            }
            Some(Job::Running) | None => {}
        }
        match &self.shared_applied {
            Some(Ok(receipt)) if receipt.read_back_as_written => {
                section = section.child(
                    div()
                        .id("design-lab-shared-receipt")
                        .child(muted(format!(
                            "Applied as revision {} (receipt {}). Storage reads back what was written.",
                            short_id(&receipt.revision),
                            receipt.local.sequence
                        )))
                        .test_support(),
                );
            }
            Some(Ok(receipt)) => {
                let text = format!(
                    "Applied as revision {} (receipt {}), but storage reads back something else{}.",
                    short_id(&receipt.revision),
                    receipt.local.sequence,
                    receipt
                        .readback
                        .error
                        .as_deref()
                        .map(|e| format!(": {e}"))
                        .unwrap_or_default()
                );
                section = section.child(
                    div()
                        .id("design-lab-shared-receipt")
                        .w_full()
                        .child(
                            Alert::warning("design-lab-shared-readback", text.clone())
                                .title("Storage does not match the apply")
                                .small(),
                        )
                        .test_text(text)
                        .test_support(),
                );
            }
            Some(Err(err)) => {
                section = section.child(
                    div()
                        .w_full()
                        .child(
                            Alert::warning("design-lab-shared-apply-error", err.clone())
                                .title("The shared design was not applied")
                                .small(),
                        )
                        .test_text(err.clone()),
                );
            }
            None => {}
        }
        section.test_support().into_any_element()
    }

    /// The shared design's activation receipt, read back on request.
    fn render_shared_receipt(&self, chrome: Chrome, cx: &mut Context<Self>) -> AnyElement {
        let reading = is_running(&self.shared_receipt);
        let mut block = v_flex()
            .id("design-lab-shared-receipt-state")
            .gap_0p5()
            .child(
                h_flex().child(
                    Button::new("design-lab-shared-receipt-read")
                        .small()
                        .ghost()
                        .label(if reading {
                            "Reading receipt…"
                        } else {
                            "Read receipt"
                        })
                        .tooltip("Read the activation receipt and whether it is still current")
                        .loading(reading)
                        .disabled(reading)
                        .on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.read_shared_receipt(cx)),
                        ),
                ),
            );
        match &self.shared_receipt {
            Some(Job::Done(Ok(sent))) => {
                let reading = &sent.result;
                let receipt = &reading.receipt;
                let now = if reading.current_is_this_receipt {
                    "It is still Theorem's workbench selection.".to_string()
                } else {
                    match &reading.current {
                        Some(current) => format!(
                            "Theorem has since selected {} (receipt {}).",
                            current
                                .revision_id
                                .as_deref()
                                .map(|r| format!("revision {}", short_id(r)))
                                .unwrap_or_else(|| "no revision".into()),
                            short_id(&current.receipt_id)
                        ),
                        None => "Theorem's workbench selects nothing now.".to_string(),
                    }
                };
                block = block
                    .child(muted_text(
                        chrome,
                        format!(
                            "Receipt {}: {}, approved by {}, requested by {}.",
                            short_id(&receipt.receipt_id),
                            receipt
                                .revision_id
                                .as_deref()
                                .map(|r| format!("revision {}", short_id(r)))
                                .unwrap_or_else(|| "the scope cleared".into()),
                            receipt.approved_by,
                            receipt.requested_by
                        ),
                    ))
                    .child(muted_text(chrome, now));
            }
            Some(Job::Done(Err(err))) => {
                block = block.child(failure(
                    "design-lab-shared-receipt-error",
                    "Could not read the receipt",
                    err,
                ));
            }
            Some(Job::Running) | None => {}
        }
        block.test_support().into_any_element()
    }

    /// Send the draft to Theorem: check it, compare it with the workbench's design, stage a
    /// preview, publish it. None of these selects or activates anything.
    fn render_send_to_theorem(&self, chrome: Chrome, cx: &mut Context<Self>) -> AnyElement {
        let muted = |text: String| muted_text(chrome, text);
        let destination = self.controller.read(cx).pattern_language_destination();
        let connected = destination.is_some();
        let current = self.program_id.as_deref();
        let changed = |sent_program: &Option<String>, since: &str| -> Option<AnyElement> {
            (sent_program.as_deref() != current).then(|| {
                muted(format!("The draft has changed since it was {since}.")).into_any_element()
            })
        };
        let (checking, comparing, staging, publishing) = (
            is_running(&self.checked),
            is_running(&self.compared),
            is_running(&self.staged),
            is_running(&self.published),
        );
        let open = self.preview_open();
        let name = self.editor.name().trim().to_string();

        let mut section = v_flex()
            .id("design-lab-send")
            .gap_1p5()
            .child(div().text_sm().font_semibold().child("Send to Theorem"))
            .child(muted(match &destination {
                Some(destination) => format!(
                    "The draft goes to \"{}\". Checking, comparing and previewing select nothing; publishing saves a revision that is not active.",
                    destination.label
                ),
                None => {
                    "No Theorem environment is connected, so there is nowhere to send the draft."
                        .into()
                }
            }))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_1()
                    .child(
                        Button::new("design-lab-send-validate")
                            .small()
                            .outline()
                            .label(if checking { "Checking…" } else { "Check" })
                            .tooltip("Ask Theorem to check the draft, claim by claim")
                            .loading(checking)
                            .disabled(checking || !connected)
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| this.validate_draft(cx)),
                            ),
                    )
                    .child(
                        Button::new("design-lab-send-compare")
                            .small()
                            .outline()
                            .label(if comparing { "Comparing…" } else { "Compare" })
                            .tooltip("Ask Theorem how the draft differs from the workbench's design")
                            .loading(comparing)
                            .disabled(comparing || !connected)
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| this.compare_draft(cx)),
                            ),
                    ),
            );

        match &self.checked {
            Some(Job::Done(Ok(sent))) => {
                let report = &sent.result;
                let mut block = v_flex()
                    .id("design-lab-send-check")
                    .gap_0p5()
                    .child(muted(format!(
                        "Theorem checked program {} in \"{}\".",
                        short_id(&report.program_id),
                        sent.destination.label
                    )))
                    .children(changed(&sent.program_id, "checked"));
                for (kind, counts) in &report.summary {
                    block = block.child(muted(format!("{kind:?}: {}.", claim_counts(counts))));
                }
                for claim in report
                    .claims
                    .iter()
                    .filter(|c| c.status == ClaimStatus::Failed)
                {
                    block = block.child(muted(format!(
                        "Failed: {}{}: {}",
                        claim.check,
                        claim
                            .subject
                            .as_deref()
                            .map(|s| format!(" ({s})"))
                            .unwrap_or_default(),
                        claim.detail
                    )));
                }
                section = section.child(block.child(muted(report.note.clone())).test_support());
            }
            Some(Job::Done(Err(err))) => {
                section = section.child(failure(
                    "design-lab-send-check-error",
                    "The draft was not checked",
                    err,
                ));
            }
            Some(Job::Running) | None => {}
        }

        match &self.compared {
            Some(Job::Done(Ok(sent))) => {
                let comparison = &sent.result;
                let mut block = v_flex()
                    .id("design-lab-send-comparison")
                    .gap_0p5()
                    .child(muted(format!(
                        "Compared with {} in \"{}\".",
                        comparison
                            .a
                            .revision_id
                            .as_deref()
                            .map(|r| format!("revision {}", short_id(r)))
                            .unwrap_or_else(|| comparison.a.kind.clone()),
                        sent.destination.label
                    )))
                    .children(changed(&sent.program_id, "compared"));
                if comparison.same_program {
                    block = block.child(muted("The draft is that revision's program.".into()));
                }
                for node in &comparison.nodes {
                    block = block.child(muted(format!(
                        "Node {}: {} → {}.",
                        node.node,
                        node.a_op.as_deref().unwrap_or("absent"),
                        node.b_op.as_deref().unwrap_or("absent")
                    )));
                }
                for param in &comparison.params {
                    let affects: Vec<String> =
                        param.affects.iter().map(|r| role_label(*r)).collect();
                    block = block.child(muted(format!(
                        "{}.{}: {} → {}{}.",
                        param.node,
                        param.param,
                        param
                            .a
                            .as_ref()
                            .map_or_else(|| "unset".into(), format_value),
                        param
                            .b
                            .as_ref()
                            .map_or_else(|| "unset".into(), format_value),
                        if affects.is_empty() {
                            String::new()
                        } else {
                            format!(" ({})", affects.join(", "))
                        }
                    )));
                }
                if !comparison.pins_only_in_a.is_empty() || !comparison.pins_only_in_b.is_empty() {
                    block = block.child(muted(format!(
                        "Pins only in Theorem's design: {}; only in the draft: {}.",
                        comparison.pins_only_in_a.len(),
                        comparison.pins_only_in_b.len()
                    )));
                }
                for color in &comparison.colors {
                    block = block.child(muted(format!(
                        "{}, {}: {} → {}.",
                        color_label(color.role),
                        scheme_label(color.scheme),
                        color.a,
                        color.b
                    )));
                }
                for role in &comparison.roles {
                    block = block.child(muted(format!(
                        "{} {}: {} → {}.",
                        role_label(role.role),
                        role.field,
                        json_text(&role.a),
                        json_text(&role.b)
                    )));
                }
                let visual = &comparison.visual;
                let pixels = format!(
                    "Rendered by {}: {}% of pixels differ by more than {} (largest {})",
                    visual.renderer,
                    format_number(visual.pixels.over_threshold * 100.0),
                    visual.pixels.threshold,
                    visual.pixels.max_channel,
                );
                block = block.child(muted(match &visual.features {
                    Some(features) => format!(
                        "{pixels}; ground ΔE {}, fill ΔE {}, size off by {} px.",
                        format_number(features.ground_delta_e),
                        format_number(features.fill_delta_e),
                        format_number(features.size_error_px)
                    ),
                    None => format!("{pixels}."),
                }));
                for limitation in &visual.limitations {
                    block = block.child(muted(format!("{}.", capitalize(limitation))));
                }
                block = block.child(muted(comparison.note.clone()));
                section = section.child(block.test_support());
            }
            Some(Job::Done(Err(err))) => {
                section = section.child(failure(
                    "design-lab-send-compare-error",
                    "The draft was not compared",
                    err,
                ));
            }
            Some(Job::Running) | None => {}
        }

        section = section
            .child(
                Checkbox::new("design-lab-send-workbench")
                    .xsmall()
                    .checked(self.stage_workbench)
                    .label("Whole workbench")
                    .tooltip("Stage the preview on the whole workbench instead of the specimen")
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.set_stage_workbench(*checked, cx)
                    })),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_1()
                    .child(
                        Button::new("design-lab-send-preview")
                            .small()
                            .outline()
                            .label(if staging {
                                "Waiting for Theorem…"
                            } else {
                                "Stage preview"
                            })
                            .tooltip(if open {
                                "Close the open preview first"
                            } else {
                                "Stage the draft as a preview in Theorem; it selects nothing"
                            })
                            .loading(staging)
                            .disabled(staging || open || !connected)
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| this.stage_preview(cx)),
                            ),
                    )
                    .when(open, |row| {
                        row.child(
                            Button::new("design-lab-send-close-preview")
                                .small()
                                .ghost()
                                .label("Close preview")
                                .tooltip("Close the preview in Theorem")
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.close_preview(cx)
                                })),
                        )
                    }),
            );
        match &self.staged {
            Some(Job::Done(Ok(sent))) => {
                let staged = &sent.result;
                let block = v_flex().id("design-lab-send-preview-state").gap_0p5();
                let block = match staged.status {
                    PreviewStatus::Open => block
                        .child(muted(format!(
                            "Preview {} is open in \"{}\" on the {}, against {}. It selects nothing.",
                            short_id(&staged.preview_id),
                            sent.destination.label,
                            if staged.workbench {
                                "whole workbench"
                            } else {
                                "specimen"
                            },
                            staged
                                .base_revision_id
                                .as_deref()
                                .map(|r| format!("revision {}", short_id(r)))
                                .unwrap_or_else(|| "no active revision".into())
                        )))
                        .children(changed(&sent.program_id, "staged"))
                        .child(muted(staged.presentation.clone())),
                    PreviewStatus::Cancelled => block.child(muted(format!(
                        "Preview {} is closed. Theorem's selection did not change.",
                        short_id(&staged.preview_id)
                    ))),
                };
                section = section.child(block.test_support());
            }
            Some(Job::Done(Err(err))) => {
                section = section.child(failure(
                    "design-lab-send-preview-error",
                    "The preview did not change",
                    err,
                ));
            }
            Some(Job::Running) | None => {}
        }

        section = section.child(
            h_flex().child(
                Button::new("design-lab-send-publish")
                    .small()
                    .outline()
                    .label(if publishing {
                        "Publishing…"
                    } else {
                        "Publish"
                    })
                    .tooltip(if name.is_empty() {
                        "Name the design to publish it".to_string()
                    } else {
                        format!("Publish \"{name}\" to Theorem as a revision; it is not activated")
                    })
                    .loading(publishing)
                    .disabled(publishing || !connected || name.is_empty())
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.publish_draft(cx))),
            ),
        );
        match &self.published {
            Some(Job::Done(Ok(sent))) => {
                let published = &sent.result;
                let mut block = v_flex()
                    .id("design-lab-send-published")
                    .gap_0p5()
                    .child(muted(if published.already_present {
                        format!(
                            "\"{}\" already holds this program as revision {}; nothing was written.",
                            sent.destination.label,
                            short_id(&published.revision_id)
                        )
                    } else {
                        format!(
                            "Published \"{}\" as revision {} (program {}) in \"{}\".",
                            published.name,
                            short_id(&published.revision_id),
                            short_id(&published.program_id),
                            sent.destination.label
                        )
                    }))
                    .children(changed(&sent.program_id, "published"));
                block = block.child(muted(if published.active {
                    "Theorem reports it as the active revision.".into()
                } else {
                    "It is not active. Activating it is not available from the Lab yet.".into()
                }));
                section = section.child(block.test_support());
            }
            Some(Job::Done(Err(err))) => {
                section = section.child(failure(
                    "design-lab-send-publish-error",
                    "The draft was not published",
                    err,
                ));
            }
            Some(Job::Running) | None => {}
        }
        section.test_support().into_any_element()
    }

    fn render_library(&self, chrome: Chrome, cx: &mut Context<Self>) -> AnyElement {
        let store = &self.controller.read(cx).appearance;
        let selection = store.design_selection().clone();
        let revisions: Vec<(String, String)> = store
            .design_library()
            .in_order()
            .map(|r| (r.id.clone(), r.name.clone()))
            .collect();
        let saved_patterns: Vec<Pattern> =
            store.design_library().patterns.values().cloned().collect();
        let parent = self.editor.parent().map(str::to_string);
        let mut list = v_flex().gap_0p5();
        for (id, name) in revisions.into_iter().rev() {
            let is_active = selection.active.as_deref() == Some(id.as_str());
            let is_last_good = selection.last_good.as_deref() == Some(id.as_str());
            let open = parent.as_deref() == Some(id.as_str());
            let target = id.clone();
            list = list.child(
                h_flex()
                    .id(SharedString::from(format!(
                        "design-lab-revision-{}",
                        short_id(&id)
                    )))
                    .gap_1()
                    .px_2()
                    .py_1()
                    .rounded(chrome.radius)
                    .cursor_pointer()
                    .when(open, |el| el.bg(chrome.secondary))
                    .role(AxRole::ListItem)
                    .aria_label(format!("Revision {name}"))
                    .aria_selected(open)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.load_revision(&target, window, cx);
                    }))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_sm().truncate().child(name))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(chrome.muted)
                                    .child(short_id(&id).to_string()),
                            ),
                    )
                    .when(is_active, |el| {
                        el.child(Tag::success().xsmall().child("Active"))
                    })
                    .when(is_last_good, |el| {
                        el.child(Tag::secondary().xsmall().child("Last good"))
                    })
                    .test_support(),
            );
        }
        let mut patterns = v_flex().gap_0p5();
        let all_patterns: Vec<Pattern> = dl::pattern::starter_patterns()
            .into_iter()
            .chain(saved_patterns)
            .collect();
        let composing = matches!(self.composed, Some(Job::Running));
        for pattern in all_patterns {
            let id = pattern.id.clone();
            let name = pattern.name.clone();
            let applies: Vec<String> = pattern.applies_to.iter().map(|r| role_label(*r)).collect();
            let chosen = self.compose_parts.iter().any(|p| p.id == id);
            let part = pattern.clone();
            patterns = patterns.child(
                h_flex()
                    .gap_1()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_sm().truncate().child(name.clone()))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(chrome.muted)
                                    .truncate()
                                    .child(applies.join(", ")),
                            ),
                    )
                    .child(
                        Button::new(SharedString::from(format!("design-lab-pattern-add-{id}")))
                            .xsmall()
                            .ghost()
                            .icon(IconName::Plus)
                            .accessibility_label(format!("Add \"{name}\" to a new pattern"))
                            .tooltip(if chosen {
                                format!("\"{name}\" is already part of the new pattern")
                            } else {
                                format!("Add \"{name}\" to a new pattern, after the parts chosen")
                            })
                            .disabled(chosen || composing)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.add_compose_part(part.clone(), cx);
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("design-lab-pattern-{id}")))
                            .xsmall()
                            .ghost()
                            .label("Apply")
                            .tooltip(format!("Apply \"{name}\" to the candidate"))
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.apply_pattern(pattern.clone(), window, cx);
                            })),
                    ),
            );
        }
        v_flex()
            .id("design-lab-library")
            .test_support()
            .w(rems(LIBRARY_WIDTH_REMS))
            .flex_shrink_0()
            .h_full()
            .min_h_0()
            .overflow_y_scroll()
            .gap_3()
            .p_3()
            .border_r_1()
            .border_color(chrome.border)
            .child(div().text_sm().font_semibold().child("Revisions"))
            .child(
                if list_is_empty(&selection, parent.as_deref())
                    && store.design_library().history.is_empty()
                {
                    div()
                        .text_xs()
                        .text_color(chrome.muted)
                        .child("No saved revisions yet.")
                        .into_any_element()
                } else {
                    list.into_any_element()
                },
            )
            .child(self.render_shared_design(chrome, cx))
            .child(self.render_send_to_theorem(chrome, cx))
            .child(div().text_sm().font_semibold().child("Starters"))
            .child(
                h_flex().child(
                    Button::new("design-lab-starter-calm")
                        .small()
                        .ghost()
                        .label("Calm")
                        .tooltip("Start from the Calm recipe")
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.load_starter(window, cx)
                        })),
                ),
            )
            .child(div().text_sm().font_semibold().child("Patterns"))
            .child(patterns)
            .child(self.render_compose(chrome, cx))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_1()
                    .child(
                        Button::new("design-lab-import")
                            .small()
                            .outline()
                            .icon(IconName::Download)
                            .label("Import…")
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.prompt_import(window, cx)
                            })),
                    )
                    .child(
                        Button::new("design-lab-export")
                            .small()
                            .outline()
                            .icon(IconName::Upload)
                            .label("Export…")
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| this.prompt_export(cx)),
                            ),
                    )
                    .child(
                        Button::new("design-lab-export-web")
                            .small()
                            .outline()
                            .icon(IconName::Upload)
                            .label("Export for Theorem UI…")
                            .tooltip("Write this design as Theorem UI appearance overrides")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.prompt_export_web(cx)
                            })),
                    ),
            )
            .into_any_element()
    }

    /// Compose: the chosen patterns in order, the new pattern's name, where it is saved, and
    /// the last composition (`PL-006`, `PL-AT-07`).
    fn render_compose(&self, chrome: Chrome, cx: &mut Context<Self>) -> AnyElement {
        let running = matches!(self.composed, Some(Job::Running));
        let muted = |text: String| {
            div()
                .text_xs()
                .text_color(chrome.muted)
                .child(text.clone())
                .test_text(text)
        };
        let destination = self.controller.read(cx).pattern_language_destination();
        let named = !self.compose_name.read(cx).value().trim().is_empty();
        let ready = self.compose_parts.len() >= 2 && named;
        let mut parts = v_flex().id("design-lab-compose-parts").gap_0p5();
        for (i, pattern) in self.compose_parts.iter().enumerate() {
            let text = format!("{}. {}", i + 1, pattern.name);
            parts = parts.child(
                h_flex()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .truncate()
                            .child(text.clone())
                            .test_text(text),
                    )
                    .child(
                        Button::new(SharedString::from(format!("design-lab-compose-remove-{i}")))
                            .xsmall()
                            .ghost()
                            .icon(IconName::X)
                            .accessibility_label(format!("Remove \"{}\"", pattern.name))
                            .tooltip(format!("Remove \"{}\" from the new pattern", pattern.name))
                            .disabled(running)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.remove_compose_part(i, cx)
                            })),
                    ),
            );
        }
        let mut section = v_flex()
            .id("design-lab-compose")
            .gap_1p5()
            .child(div().text_sm().font_semibold().child("Compose"))
            .child(muted(if self.compose_parts.is_empty() {
                "Add patterns with + in the order they apply, then name the new pattern.".into()
            } else {
                "Applied in this order. Theorem saves the new pattern; nothing changes here until you apply it.".into()
            }))
            .child(parts.test_support())
            .child(Input::new(&self.compose_name).small())
            .child(muted(match &destination {
                Some(destination) => format!("Saves to \"{}\".", destination.label),
                None => "No Theorem environment is connected, so there is nowhere to save it."
                    .into(),
            }))
            .child(
                h_flex().child(
                    Button::new("design-lab-compose-send")
                        .small()
                        .primary()
                        .label(if running {
                            "Composing…"
                        } else {
                            "Compose in Theorem"
                        })
                        .loading(running)
                        .disabled(running || !ready || destination.is_none())
                        .on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.compose_patterns(cx)),
                        ),
                ),
            );
        match &self.composed {
            Some(Job::Done(Err(err))) => {
                section = section.child(
                    div()
                        .w_full()
                        .child(
                            Alert::warning("design-lab-compose-error", err.clone())
                                .title("The pattern was not composed")
                                .small(),
                        )
                        .test_text(err.clone()),
                );
            }
            Some(Job::Done(Ok(result))) => {
                section = section.child(self.render_composed(result, chrome, cx));
            }
            Some(Job::Running) | None => {}
        }
        section.test_support().into_any_element()
    }

    /// The pattern Theorem composed: its order, the exact versions it was built from, its
    /// parameters, and its corners at other sizes from one program, with Apply.
    fn render_composed(
        &self,
        result: &ComposedResult,
        chrome: Chrome,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = |text: String| {
            div()
                .text_xs()
                .text_color(chrome.muted)
                .child(text.clone())
                .test_text(text)
        };
        let composed = &result.composed;
        let pattern = &composed.pattern;
        let built_from = composed
            .depends_on
            .iter()
            .map(|(id, content)| format!("{id} {}", short_id(content)))
            .collect::<Vec<_>>()
            .join(", ");
        let mut card = v_flex()
            .id("design-lab-composed")
            .gap_1()
            .p_2()
            .rounded(chrome.radius)
            .border_1()
            .border_color(chrome.border)
            .child(div().text_sm().font_semibold().child(pattern.name.clone()))
            .child(muted(format!(
                "Saved in \"{}\" as {}@{}.",
                result.destination.label,
                pattern.id,
                short_id(&composed.content_id)
            )))
            .child(muted(format!("{}.", pattern.construction)))
            .child(muted(format!("Built from {built_from}.")))
            .child(muted(format!(
                "{} parameters, each named for the part it came from:",
                pattern.params.len()
            )));
        for (name, param) in &pattern.params {
            card = card.child(muted(format!("{name} = {}", format_value(&param.default))));
        }
        match self.composed_reuse(&composed.pattern, cx).as_ref() {
            Ok(reuse) => {
                card = card.child(muted(format!(
                    "One program, {}, at each size; nothing is rebuilt:",
                    short_id(&reuse.program_id)
                )));
                for line in reuse_lines(reuse) {
                    card = card.child(muted(line));
                }
            }
            Err(err) => {
                card = card.child(muted(format!(
                    "Applying it to this design does not resolve: {err}"
                )));
            }
        }
        card.child(
            h_flex().child(
                Button::new("design-lab-composed-apply")
                    .small()
                    .outline()
                    .label("Apply")
                    .tooltip(format!("Apply \"{}\" to the candidate", pattern.name))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.apply_composed(window, cx)
                    })),
            ),
        )
        .test_support()
        .into_any_element()
    }

    fn render_inspector(
        &self,
        design: &ResolvedDesign,
        chrome: Chrome,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let role = self.selected_role;
        let recipe = self.editor.recipe();
        let mut roles = h_flex().flex_wrap().gap_1();
        for r in Role::ALL {
            roles = roles.child(
                Button::new(SharedString::from(format!(
                    "design-lab-role-{}",
                    r.as_str()
                )))
                .xsmall()
                .ghost()
                .label(role_label(r))
                .chosen(r == role)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.pick_role(r, cx))),
            );
        }
        let mut body = v_flex().gap_3();
        match recipe.inspect(design, role) {
            Ok(inspection) => {
                let revision = self
                    .saved_revision(cx)
                    .map(|id| format!("revision {}", short_id(&id)))
                    .unwrap_or_else(|| "unsaved candidate".to_string());
                body = body.child(
                    v_flex()
                        .gap_0p5()
                        .child(div().text_base().font_semibold().child(role_label(role)))
                        .child(div().text_xs().text_color(chrome.muted).child(format!(
                            "{} · {revision} · program {}",
                            inspection.recipe,
                            short_id(&inspection.program_id)
                        ))),
                );
                let resolved = &inspection.resolved;
                let mut slots = v_flex().gap_0p5();
                for (slot, origin) in [
                    (Slot::Shape, &resolved.shape_origin),
                    (Slot::Material, &resolved.material_origin),
                    (Slot::Elevation, &resolved.elevation_origin),
                    (Slot::Motion, &resolved.motion_origin),
                ] {
                    slots = slots.child(
                        h_flex()
                            .id(SharedString::from(format!(
                                "design-lab-inspector-slot-{}",
                                slot_label(slot).to_lowercase()
                            )))
                            .gap_2()
                            .text_xs()
                            .aria_label(slot_label(slot))
                            .aria_value(slot_origin_text(origin))
                            .child(div().w_20().child(slot_label(slot)))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(chrome.muted)
                                    .child(slot_origin_text(origin)),
                            )
                            .test_support(),
                    );
                }
                body = body.child(Self::section("Where it comes from", chrome).child(slots));

                let mut params = v_flex().gap_0p5();
                for p in &inspection.parameters {
                    let node = p.node.clone();
                    let param = p.param.clone();
                    let shown = format_value(&p.value);
                    params = params.child(
                        h_flex()
                            .id(SharedString::from(format!(
                                "design-lab-inspector-param-{}-{}",
                                p.node, p.param
                            )))
                            .gap_2()
                            .px_1()
                            .rounded(chrome.radius)
                            .text_xs()
                            .cursor_pointer()
                            .role(AxRole::Button)
                            .aria_label(format!("{} {}", p.node, p.param))
                            .aria_value(shown.clone())
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.select_param(node.clone(), param.clone(), window, cx);
                            }))
                            .child(
                                div()
                                    .w_24()
                                    .truncate()
                                    .child(format!("{}.{}", p.node, p.param)),
                            )
                            .child(div().flex_1().min_w_0().child(shown))
                            .when_some(p.pattern.clone(), |el, pattern| {
                                el.child(Tag::secondary().xsmall().child(pattern))
                            })
                            .test_support(),
                    );
                }
                body = body.child(Self::section("Parameters", chrome).child(params));

                if !inspection.shared_with.is_empty() {
                    let mut shared = h_flex().flex_wrap().gap_1();
                    for r in &inspection.shared_with {
                        shared = shared.child(Tag::secondary().xsmall().child(role_label(*r)));
                    }
                    body = body.child(
                        Self::section("Editing these also changes", chrome).child(
                            div()
                                .id("design-lab-inspector-shared")
                                .test_support()
                                .child(shared),
                        ),
                    );
                }

                // The inspection lists each color role once per scheme. One row per
                // (role, scheme) keeps every row's element id unique: two rows sharing an id
                // share one pending-click state, and the earlier row's capture handler clears
                // the later row's press, so its pin could never be clicked. A pin set here
                // fixes only that scheme and keeps the other scheme's pin.
                let palette = design.palette_for(role);
                let mut color_roles: Vec<ColorRole> = Vec::new();
                for (color_role, _, _) in &inspection.colors {
                    if !color_roles.contains(color_role) {
                        color_roles.push(*color_role);
                    }
                }
                let mut colors = v_flex().gap_0p5();
                for color_role in color_roles {
                    let held = recipe
                        .pins
                        .iter()
                        .find(|p| p.scope == Scope::Global && p.role == color_role)
                        .map(|p| p.pin.clone());
                    for scheme in [Scheme::Light, Scheme::Dark] {
                        let Some(color) = palette.scheme(scheme).colors.get(&color_role) else {
                            continue;
                        };
                        let hex = color.hex.clone();
                        let is_pinned = held
                            .as_ref()
                            .is_some_and(|pin| pin.for_scheme(scheme).is_some());
                        let next =
                            scheme_pin(held.clone(), scheme, (!is_pinned).then(|| hex.clone()));
                        let key = format!("{}-{}", color_role.as_str(), scheme_label(scheme));
                        let label =
                            format!("{} ({})", color_label(color_role), scheme_label(scheme));
                        colors = colors.child(
                            h_flex()
                                .id(SharedString::from(format!("design-lab-color-{key}")))
                                .gap_2()
                                .text_xs()
                                .aria_label(label.clone())
                                .aria_value(hex.clone())
                                .child(
                                    div()
                                        .size_3p5()
                                        .rounded_sm()
                                        .border_1()
                                        .border_color(chrome.border)
                                        .bg(design_paint::color(&hex)),
                                )
                                .child(div().w_32().truncate().child(label.clone()))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_color(chrome.muted)
                                        .truncate()
                                        .child(color_origin_text(&color.origin)),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "design-lab-pin-{key}"
                                    )))
                                    .xsmall()
                                    .ghost()
                                    .icon(if is_pinned {
                                        IconName::PinOff
                                    } else {
                                        IconName::Pin
                                    })
                                    .accessibility_label(if is_pinned {
                                        format!("Unpin {label}")
                                    } else {
                                        format!("Pin {label}")
                                    })
                                    .tooltip(if is_pinned {
                                        "Unpin: derive it again"
                                    } else {
                                        "Pin this color for this scheme"
                                    })
                                    .on_click(cx.listener(
                                        move |this, _: &ClickEvent, window, cx| {
                                            this.edit(
                                                Edit::Pin {
                                                    scope: Scope::Global,
                                                    role: color_role,
                                                    pin: next.clone(),
                                                },
                                                None,
                                                window,
                                                cx,
                                            );
                                        },
                                    )),
                                )
                                .test_support(),
                        );
                    }
                }
                body = body.child(Self::section("Colors", chrome).child(colors));
            }
            Err(err) => {
                body = body.child(
                    div()
                        .text_xs()
                        .text_color(chrome.muted)
                        .child(err.to_string()),
                );
            }
        }
        v_flex()
            .id("design-lab-inspector")
            .w(rems(INSPECTOR_WIDTH_REMS))
            .flex_shrink_0()
            .h_full()
            .min_h_0()
            .overflow_y_scroll()
            .gap_3()
            .p_3()
            .border_l_1()
            .border_color(chrome.border)
            .aria_label("Inspector")
            .child(roles)
            .child(body)
            .test_support()
            .into_any_element()
    }

    fn render_diagnostics(&self, chrome: Chrome, cx: &mut Context<Self>) -> AnyElement {
        let store = &self.controller.read(cx).appearance;
        let selection = store.design_selection().clone();
        let recovery = store.design_recovery().cloned();
        let candidate_scope = store.design_candidate().map(|c| c.scope);
        let last_receipt = selection.receipts.last().cloned();
        let last_good = selection
            .last_good
            .clone()
            .filter(|id| selection.active.as_deref() != Some(id.as_str()));
        let palette_notes: Vec<String> = self
            .resolved
            .as_ref()
            .map(|d| {
                d.palette
                    .diagnostics
                    .iter()
                    .map(palette_diagnostic_text)
                    .collect()
            })
            .unwrap_or_default();
        let mut strip = v_flex()
            .id("design-lab-diagnostics")
            .gap_1()
            .px_3()
            .py_2()
            .border_t_1()
            .border_color(chrome.border)
            .text_xs()
            .text_color(chrome.muted);
        strip = strip.child(
            h_flex()
                .flex_wrap()
                .gap_3()
                .child(format!(
                    "Program {}",
                    self.program_id.as_deref().map(short_id).unwrap_or("none")
                ))
                .child(format!(
                    "Based on {}",
                    self.base_seen
                        .as_deref()
                        .map(|id| format!("revision {}", short_id(id)))
                        .unwrap_or_else(|| "the built-in theme".into())
                ))
                .child(match candidate_scope {
                    Some(PreviewScope::Workbench) => "Previewing on the whole workbench",
                    Some(PreviewScope::Specimen) => "Previewing on specimens",
                    None => "Nothing staged",
                })
                .when_some(last_receipt, |el, r| {
                    el.child(format!(
                        "Last change: receipt {} by {}",
                        r.sequence,
                        authority_text(&r.authority)
                    ))
                }),
        );
        for note in palette_notes {
            strip = strip.child(div().child(note));
        }
        if let Err(refusal) = &self.resolved {
            strip = strip.child(
                div()
                    .text_color(chrome.foreground)
                    .child(format!("The candidate does not resolve: {refusal}")),
            );
        }
        if let Some(recovery) = recovery {
            strip = strip.child(
                Alert::warning(
                    "design-lab-recovery",
                    format!(
                        "{} could not be shown: {}",
                        short_id(&recovery.failed),
                        recovery.reason
                    ),
                )
                .title("Design recovery")
                .small(),
            );
        }
        let has_active = selection.active.is_some();
        strip = strip.when(has_active || last_good.is_some(), |el| {
            el.child(
                h_flex()
                    .gap_1()
                    .when(has_active, |el| {
                        el.child(
                            Button::new("design-lab-restore-builtin")
                                .xsmall()
                                .outline()
                                .label("Use built-in theme")
                                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                    this.restore(None, "design-lab.restore-builtin", window, cx);
                                })),
                        )
                    })
                    .when_some(last_good, |el, id| {
                        el.child(
                            Button::new("design-lab-restore-last-good")
                                .xsmall()
                                .outline()
                                .label("Restore last good")
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    this.restore(
                                        Some(id.clone()),
                                        "design-lab.restore-last-good",
                                        window,
                                        cx,
                                    );
                                })),
                        )
                    }),
            )
        });
        strip.into_any_element()
    }
}

impl EventEmitter<DismissEvent> for DesignLabView {}

impl Focusable for DesignLabView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for DesignLabView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.advance_puck(window);
        self.advance_backdrop(window);
        self.glass_environment = Some(crate::gpu::glass::GlassEnvironment::current(window));
        let chrome = Self::chrome(cx);
        let compact = window.viewport_size().width < window.rem_size() * COMPACT_BELOW_REMS;
        let show_library = !compact || self.library_open;
        let header = self.render_header(chrome, cx);
        let notice = self.render_notice(cx);
        let conditions = self.render_conditions(chrome, cx);
        let backdrop_choice = self.render_backdrop_choice(chrome, cx);
        let modes = self.render_modes(cx);
        let library = show_library.then(|| self.render_library(chrome, cx));
        let diagnostics = self.render_diagnostics(chrome, cx);
        let (stage, panel, inspector) = match &self.resolved {
            Ok(design) => {
                let design = design.clone();
                // The GPU specimens draw in the app's appearance, not the candidate's,
                // so that mode leads with them instead of the component stage.
                let stage = (self.mode != LabMode::Gpu)
                    .then(|| self.render_stage(&design, chrome, window, cx));
                let panel = match self.mode {
                    LabMode::Make => self.render_make(&design, chrome, cx),
                    LabMode::Graph => self.render_graph(chrome, cx),
                    LabMode::Understand => self.render_understand(chrome, cx),
                    LabMode::Gpu => self.render_gpu(chrome, window, cx),
                };
                let inspector = self
                    .inspector_open
                    .then(|| self.render_inspector(&design, chrome, cx));
                (stage, panel, inspector)
            }
            Err(refusal) => (
                // A full row of its own: the graph to repair it follows below.
                Some(
                    div()
                        .w_full()
                        .child(
                            Alert::warning("design-lab-unresolved", refusal.to_string())
                                .title("The candidate does not resolve"),
                        )
                        .into_any_element(),
                ),
                self.render_graph(chrome, cx),
                None,
            ),
        };
        v_flex()
            .id("design-lab")
            .key_context(LAB_CONTEXT)
            .track_focus(&self.focus_handle)
            .size_full()
            .min_w_0()
            .min_h_0()
            .bg(chrome.background)
            .text_color(chrome.foreground)
            .on_action(cx.listener(|this, _: &Undo, window, cx| this.undo(window, cx)))
            .on_action(cx.listener(|this, _: &Redo, window, cx| this.redo(window, cx)))
            .on_action(cx.listener(|this, _: &Close, window, cx| {
                this.controller
                    .update(cx, |ctrl, cx| ctrl.leave_focused_surface(Some(window), cx));
                // The workbench hands focus back to what is now shown: the Lab is no longer
                // in the frame, so an action dispatched from it would find no route.
                cx.emit(DismissEvent);
            }))
            .on_mouse_move(cx.listener(Self::on_pointer_move))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| this.end_drags(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| this.end_drags(cx)),
            )
            .child(header)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .children(library)
                    .child(
                        v_flex()
                            .id("design-lab-center")
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .overflow_y_scroll()
                            .gap_3()
                            .p_4()
                            .child(h_flex().flex_wrap().gap_3().child(modes).child(conditions))
                            .child(backdrop_choice)
                            .children(notice)
                            // The mode's panel sits beside the specimens when the column
                            // has room, so choosing a mode shows its controls without
                            // scrolling; in a narrower column it wraps below the stage.
                            .child(
                                div()
                                    .id("design-lab-workspace")
                                    .flex()
                                    .flex_row()
                                    .flex_wrap()
                                    .items_start()
                                    .gap_4()
                                    .min_w_0()
                                    .children(stage)
                                    .child(
                                        div()
                                            .id("design-lab-mode-panel")
                                            .flex_1()
                                            .min_w(rems(MODE_PANEL_MIN_REMS))
                                            .child(panel)
                                            .test_support(),
                                    ),
                            ),
                    )
                    .children(inspector),
            )
            .child(diagnostics)
            .test_support()
    }
}

// ---- Helpers ----

fn editor_from_store(
    controller: &Entity<DesktopController>,
    cx: &App,
) -> (DesignEditor, Option<String>) {
    let store = &controller.read(cx).appearance;
    let base = store.design_selection().active.clone();
    let mut editor = match store.committed_design() {
        Some(design) => DesignEditor::new(
            design.name.clone(),
            design.recipe.clone(),
            design.revision.clone(),
        ),
        None => DesignEditor::new("Calm", Recipe::calm(), None),
    };
    // A candidate left from an earlier visit is unsaved work: reopen it one undo step
    // away from the committed design.
    if let Some(candidate) = store.design_candidate() {
        if candidate.design.recipe != *editor.recipe() {
            let _ = editor.replace(candidate.design.recipe.clone());
        }
        editor.set_name(candidate.design.name.clone());
    }
    (editor, base)
}

fn handle_dot(chrome: Chrome, focused: bool) -> impl IntoElement {
    div()
        .size(px(HANDLE_VISUAL))
        .rounded_full()
        .bg(chrome.background)
        .border_2()
        .border_color(if focused { chrome.ring } else { chrome.primary })
}

fn icon_swatch(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    icon: IconName,
    hex: &str,
) -> impl IntoElement {
    div()
        .id(id.into())
        .flex()
        .items_center()
        .role(AxRole::Image)
        .aria_label(label)
        .aria_value(hex.to_string())
        .child(Icon::new(icon).small().text_color(design_paint::color(hex)))
        .test_support()
}

fn list_is_empty(
    selection: &platinum_core::design::DesignSelection,
    _parent: Option<&str>,
) -> bool {
    selection.active.is_none() && selection.last_good.is_none()
}

/// The first 12 digits of a content id's digest (`dl1-sha256:…` or `sha256:…`), for display
/// and element ids; any other id's first 12 characters.
pub(crate) fn short_id(id: &str) -> &str {
    let id = id.split_once("sha256:").map_or(id, |(_, digest)| digest);
    &id[..id.len().min(12)]
}

fn stale_text(current: Option<&str>) -> String {
    match current {
        Some(id) => format!(
            "Revision {} became active after you started. Activating would replace it.",
            short_id(id)
        ),
        None => "The built-in theme became active after you started. Activating would replace it."
            .to_string(),
    }
}

fn wrap_degrees(value: f64) -> f64 {
    let wrapped = (value + 180.0).rem_euclid(360.0) - 180.0;
    if wrapped == -180.0 { 180.0 } else { wrapped }
}

fn step_for(unit: Unit, min: f64, max: f64) -> f64 {
    match unit {
        Unit::Px => 1.0,
        Unit::Degrees => 5.0,
        Unit::Ratio => 0.05,
        Unit::Seconds => 0.05,
        Unit::None => {
            let span = max - min;
            if span <= 2.0 {
                0.05
            } else if span <= 100.0 {
                1.0
            } else {
                10.0
            }
        }
    }
}

fn format_number(value: f64) -> String {
    if (value - value.round()).abs() < 1e-9 {
        format!("{}", value.round() as i64)
    } else {
        let text = format!("{value:.2}");
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

fn format_with_unit(value: f64, unit: Unit) -> String {
    match unit {
        Unit::Px => format!("{} px", format_number(value)),
        Unit::Degrees => format!("{}°", format_number(value)),
        Unit::Seconds => format!("{} s", format_number(value)),
        Unit::Ratio | Unit::None => format_number(value),
    }
}

/// A node in words: its operator and its literal parameters, such as
/// "Rounded rect, radius 12 px". References to other nodes are left out.
fn describe_node(node: &Node) -> String {
    let op = node
        .op
        .rsplit('.')
        .next()
        .unwrap_or(&node.op)
        .replace('_', " ");
    let params: Vec<String> = node
        .params
        .iter()
        .filter(|(_, v)| !matches!(v, ParamValue::Ref { .. }))
        .map(|(name, v)| format!("{} {}", name.replace('_', " "), format_value(v)))
        .collect();
    if params.is_empty() {
        capitalize(&op)
    } else {
        format!("{}, {}", capitalize(&op), params.join(", "))
    }
}

fn format_value(value: &ParamValue) -> String {
    match value {
        ParamValue::Number { value, unit } => format_with_unit(*value, unit.unwrap_or(Unit::None)),
        ParamValue::Text { value } => value.clone(),
        ParamValue::Expr { .. } => "expression".to_string(),
        ParamValue::Ref { node } => format!("→ {node}"),
    }
}

/// A resolved field's value from Theorem, as text: strings bare, everything else as JSON.
fn json_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Null => "none".to_string(),
        other => other.to_string(),
    }
}

/// One claim kind's counts: what passed, then what failed, is pending or is not supported.
fn claim_counts(counts: &ClaimCounts) -> String {
    let mut parts = vec![format!("{} passed", counts.passed)];
    for (n, what) in [
        (counts.failed, "failed"),
        (counts.pending, "pending"),
        (counts.unsupported, "not supported"),
    ] {
        if n > 0 {
            parts.push(format!("{n} {what}"));
        }
    }
    parts.join(", ")
}

fn is_running<T>(job: &Option<Job<T>>) -> bool {
    matches!(job, Some(Job::Running))
}

/// A line of secondary text, recorded for mounted tests as it paints.
fn muted_text(chrome: Chrome, text: String) -> AnyElement {
    div()
        .text_xs()
        .text_color(chrome.muted)
        .child(text.clone())
        .test_text(text)
        .into_any_element()
}

/// Why a Theorem call did not do what was asked, as a warning.
fn failure(id: &'static str, title: &'static str, reason: &str) -> AnyElement {
    div()
        .w_full()
        .child(Alert::warning(id, reason.to_string()).title(title).small())
        .test_text(reason.to_string())
        .into_any_element()
}

/// A parameter's value as the graph editor's text field shows it.
fn editable_value(value: &ParamValue) -> String {
    match value {
        ParamValue::Number { value, .. } => format_number(*value),
        ParamValue::Text { value } => value.clone(),
        ParamValue::Expr { .. } => String::new(),
        ParamValue::Ref { node } => node.clone(),
    }
}

fn kind_hint(kind: ParamKind) -> String {
    match kind {
        ParamKind::Number { .. } => "A number".to_string(),
        ParamKind::Choice(options) => format!("One of: {}", options.join(", ")),
        ParamKind::Color => "A color, such as #7b3a2c".to_string(),
        ParamKind::ColorRole => "A color role, such as elevated or panel".to_string(),
        ParamKind::Ref(_) => "Another node's id".to_string(),
    }
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

fn slug(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-').to_string();
    if out.is_empty() {
        "design".to_string()
    } else {
        out
    }
}

/// Sentence-case name of a role.
pub fn role_label(role: Role) -> String {
    capitalize(&role.as_str().replace('_', " "))
}

fn color_label(role: ColorRole) -> String {
    capitalize(&role.as_str().replace('_', " "))
}

fn slot_label(slot: Slot) -> &'static str {
    match slot {
        Slot::Shape => "Shape",
        Slot::Material => "Material",
        Slot::Elevation => "Elevation",
        Slot::Motion => "Motion",
    }
}

fn scheme_label(scheme: Scheme) -> &'static str {
    match scheme {
        Scheme::Light => "light",
        Scheme::Dark => "dark",
    }
}

/// A role's pin after one scheme's value is set (`Some`) or cleared (`None`); the
/// other scheme keeps its value. `None` once neither scheme is pinned, which removes
/// the pin and lets the role derive again.
fn scheme_pin(held: Option<Pin>, scheme: Scheme, hex: Option<String>) -> Option<Pin> {
    let mut pin = held.unwrap_or(Pin {
        light: None,
        dark: None,
    });
    match scheme {
        Scheme::Light => pin.light = hex,
        Scheme::Dark => pin.dark = hex,
    }
    (pin.light.is_some() || pin.dark.is_some()).then_some(pin)
}

fn with_pattern(text: String, pattern: &Option<String>) -> String {
    match pattern {
        Some(pattern) => format!("{text}, from pattern {pattern}"),
        None => text,
    }
}

fn slot_origin_text(origin: &SlotOrigin) -> String {
    match origin {
        SlotOrigin::Bound { node, pattern } => with_pattern(format!("Bound to {node}"), pattern),
        SlotOrigin::Inherited {
            from,
            node,
            pattern,
        } => with_pattern(
            format!(
                "Inherited from {} ({node})",
                role_label(*from).to_lowercase()
            ),
            pattern,
        ),
        SlotOrigin::Default => "Default".to_string(),
        SlotOrigin::Fallback { node, reason } => match node {
            Some(node) => format!("Fallback for {node}: {reason}"),
            None => format!("Fallback: {reason}"),
        },
    }
}

fn color_origin_text(origin: &ColorOrigin) -> String {
    match origin {
        ColorOrigin::Seed { field } => format!("From {field}"),
        ColorOrigin::Derived { from, rule } => {
            format!(
                "Derived from {} ({rule})",
                color_label(*from).to_lowercase()
            )
        }
        ColorOrigin::Status { hue } => format!("Status hue {hue:.0}°"),
        ColorOrigin::Pinned { scope } => format!("Pinned ({scope})"),
        ColorOrigin::ContrastSolved {
            from,
            against,
            target,
        } => format!(
            "From {}, adjusted to {target}:1 against {}",
            color_label(*from).to_lowercase(),
            color_label(*against).to_lowercase()
        ),
    }
}

fn palette_diagnostic_text(diagnostic: &PaletteDiagnostic) -> String {
    match diagnostic {
        PaletteDiagnostic::UnsatisfiablePin {
            role,
            scheme,
            against,
            ratio,
            target,
            suggestion,
        } => format!(
            "The pinned {} reaches {ratio:.2}:1 against {} in {} (needs {target}:1). {suggestion}",
            color_label(*role).to_lowercase(),
            color_label(*against).to_lowercase(),
            scheme_label(*scheme)
        ),
        PaletteDiagnostic::ContrastUnreachable {
            role,
            scheme,
            ratio,
            target,
        } => format!(
            "{} reaches only {ratio:.2}:1 in {} (needs {target}:1).",
            color_label(*role),
            scheme_label(*scheme)
        ),
        PaletteDiagnostic::AccentNearStatus {
            status,
            hue_distance,
        } => format!(
            "The accent is {hue_distance:.0}° from {}; status relies on its glyph and label.",
            color_label(*status).to_lowercase()
        ),
        PaletteDiagnostic::InvalidPin { role, value } => format!(
            "The pin for {} (\"{value}\") is not a color.",
            color_label(*role).to_lowercase()
        ),
    }
}

fn composition_text(diagnostic: &CompositionDiagnostic) -> String {
    match diagnostic {
        CompositionDiagnostic::Conflict(conflict) => format!(
            "{} and {} disagree on {} ({} vs {}).",
            conflict.earlier,
            conflict.later,
            conflict.target,
            conflict.earlier_value,
            conflict.later_value
        ),
        CompositionDiagnostic::OutsideApplicability { pattern, role } => format!(
            "{pattern} changed {}, which it does not declare.",
            role_label(*role).to_lowercase()
        ),
        CompositionDiagnostic::Replaced {
            pattern,
            node,
            old_op,
            new_op,
        } => format!("{pattern} replaced {node} ({old_op} with {new_op})."),
    }
}

fn origin_label(origin: &Origin) -> &'static str {
    match origin {
        Origin::Observed => "Observed",
        Origin::Fitted => "Fitted",
        Origin::Prior => "Prior",
        Origin::Unidentifiable => "Not identifiable",
        Origin::SourceVerified => "From source",
    }
}

/// What a result card's commands would leave the design as (`DL-011`). See
/// [`DesignLabView::result_preview`].
struct ResultPreview {
    role: Role,
    result: Recipe,
    /// After Apply, when applying changes the role.
    applied: Option<Result<ResolvedDesign, DesignRefusal>>,
    /// After Replace.
    replaced: Result<ResolvedDesign, DesignRefusal>,
}

/// The workspace ground as `design` paints it in `scheme`: its material, or the canvas color
/// when the design does not style the ground.
fn ground_fill(design: &ResolvedDesign, scheme: Scheme) -> Background {
    let palette = design.palette_for(Role::WorkspaceGround).scheme(scheme);
    design
        .roles
        .get(&Role::WorkspaceGround)
        .map(|g| design_paint::material_fill(&g.effective_material, palette))
        .unwrap_or_else(|| design_paint::role_color(palette, ColorRole::Canvas).into())
}

/// A small picture of `role` as `design` draws it, on that design's ground, captioned with
/// when it applies (`DL-011`). Its description names the material and corners in words. A
/// design that does not resolve says why instead of drawing.
fn result_specimen(
    id: SharedString,
    caption: &'static str,
    design: Result<&ResolvedDesign, &DesignRefusal>,
    role: Role,
    dark: bool,
    chrome: Chrome,
) -> AnyElement {
    let (w, h) = RESULT_SPECIMEN;
    let role_name = role_label(role).to_lowercase();
    let scheme = if dark { Scheme::Dark } else { Scheme::Light };
    let surface = design
        .ok()
        .and_then(|d| design_paint::RoleSurface::resolve(d, role, dark));
    let (pad, description) = match (design, surface) {
        (Ok(design), Some(surface)) => {
            let corners = if surface.radius > 0.0 {
                format!("{:.0} px corners", surface.radius)
            } else {
                "square corners".to_string()
            };
            let description = format!(
                "{caption}: the {role_name}. {}; {corners}.",
                surface.material_status
            );
            let swatch = div()
                .relative()
                .w(px(w))
                .h(px(h))
                .rounded(px(surface.radius.min(h / 2.0)))
                .shadow(surface.shadows.clone())
                .child(surface.layer());
            (
                div().p_1p5().bg(ground_fill(design, scheme)).child(swatch),
                description,
            )
        }
        (Ok(_), None) => (
            div().p_1p5().child(div().w(px(w)).h(px(h))),
            format!("{caption}: this design does not style the {role_name}."),
        ),
        (Err(refusal), _) => (
            div().p_1p5().child(
                div()
                    .w(px(w))
                    .h(px(h))
                    .text_xs()
                    .text_color(chrome.muted)
                    .child("Not drawable"),
            ),
            format!("{caption}: the design would not resolve, because {refusal}."),
        ),
    };
    v_flex()
        .items_center()
        .gap_0p5()
        .child(
            pad.id(id)
                .flex_shrink_0()
                .rounded(chrome.radius)
                .border_1()
                .border_color(chrome.border)
                .role(AxRole::Image)
                .aria_label(description.clone())
                .test_text(description)
                .test_support(),
        )
        .child(div().text_xs().text_color(chrome.muted).child(caption))
        .into_any_element()
}

fn elevation_text(elevation: &dl::material::ResolvedElevation) -> String {
    let shadow = |s: &Option<dl::material::Shadow>| {
        s.map(|s| {
            format!(
                "y {} blur {} opacity {}",
                format_number(s.offset_y),
                format_number(s.blur),
                format_number(s.opacity)
            )
        })
        .unwrap_or_else(|| "none".into())
    };
    format!(
        "Height {} px. Contact: {}. Ambient: {}.",
        format_number(elevation.height),
        shadow(&elevation.contact),
        shadow(&elevation.ambient)
    )
}

fn authority_text(authority: &ActivationAuthority) -> String {
    serde_json::to_value(authority)
        .ok()
        .and_then(|v| {
            v.get("control")
                .or_else(|| v.get("agent"))
                .and_then(|c| c.as_str().map(str::to_string))
        })
        .unwrap_or_else(|| "an unknown authority".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scheme_pin_keeps_the_other_scheme_and_clears_to_none() {
        let light = scheme_pin(None, Scheme::Light, Some("#112233".into())).expect("pinned");
        assert_eq!(light.light.as_deref(), Some("#112233"));
        assert_eq!(light.dark, None);
        let both = scheme_pin(Some(light), Scheme::Dark, Some("#445566".into())).expect("pinned");
        assert_eq!(both.light.as_deref(), Some("#112233"));
        assert_eq!(both.dark.as_deref(), Some("#445566"));
        let dark_only = scheme_pin(Some(both), Scheme::Light, None).expect("dark kept");
        assert_eq!(dark_only.light, None);
        assert_eq!(dark_only.dark.as_deref(), Some("#445566"));
        assert_eq!(scheme_pin(Some(dark_only), Scheme::Dark, None), None);
    }

    #[test]
    fn degrees_wrap_into_one_turn() {
        assert_eq!(wrap_degrees(190.0), -170.0);
        assert_eq!(wrap_degrees(-190.0), 170.0);
        assert_eq!(wrap_degrees(-180.0), 180.0);
        assert_eq!(wrap_degrees(90.0), 90.0);
    }

    #[test]
    fn numbers_format_without_noise() {
        assert_eq!(format_number(14.0), "14");
        assert_eq!(format_number(0.6), "0.6");
        assert_eq!(format_number(1.25), "1.25");
        assert_eq!(format_with_unit(14.0, Unit::Px), "14 px");
    }

    #[test]
    fn slugs_are_stable() {
        assert_eq!(slug("Calm composer"), "calm-composer");
        assert_eq!(slug("  "), "design");
        assert_eq!(short_id("sha256:0123456789abcdef"), "0123456789ab");
        // The design language's ids: every one shared "dl1-sha256:" plus one digit, so two
        // revisions could share a list element id.
        assert_eq!(
            short_id(&dl::canonical::content_id_of_bytes(b"x")),
            &dl::canonical::content_id_of_bytes(b"x")["dl1-sha256:".len()..][..12]
        );
        assert_eq!(short_id("evidence-1"), "evidence-1");
    }
}

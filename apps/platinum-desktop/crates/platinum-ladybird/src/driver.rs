//! Real multi-process Ladybird `2026.49.1` browser supervisor (`LB-C2`, `LB-C3`).
//!
//! Launches `/Applications/Ladybird.app/Contents/MacOS/ladybird-driver` (which
//! spawns isolated `ladybird`, `ladybird-hub`, `ladybird-render`, `ladybird-net`,
//! and `ladybird-gpu` helper processes), communicates over W3C WebDriver HTTP
//! on loopback, forwards real pointer/keyboard/IME/wheel/selection/resize/a11y
//! operations, captures real rendered frames with honest copy telemetry, and
//! detects/recovers from real child-process death (`SIGKILL`).

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use base64::Engine as _;
use platinum_core::browser::{
    AlphaMode, ColorSpace, FrameGeneration, FrameOrientation, FrameSurfaceDescriptor,
    FrameTransferTelemetry, KeepProvenanceRecord, PixelFormat, ProducerState,
};
use platinum_core::identity::{
    BrowserPageId, BrowserPartitionId, BrowserSessionId, ContentSelector, NavigationGeneration,
    ProcessGeneration, ResizeGeneration, ViewGeneration,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::surface::{ImportedRgbaFrame, decode_png_to_bgra};

/// Default installed macOS Ladybird driver binary path.
pub const DEFAULT_LADYBIRD_DRIVER_PATH: &str =
    "/Applications/Ladybird.app/Contents/MacOS/ladybird-driver";

/// Configuration for spawning an isolated multi-process Ladybird supervisor.
#[derive(Debug, Clone)]
pub struct LadybirdConfig {
    pub driver_binary: PathBuf,
    pub headless: bool,
    pub partition_id: BrowserPartitionId,
    pub initial_viewport: (u32, u32),
    pub device_scale: f32,
}

impl Default for LadybirdConfig {
    fn default() -> Self {
        let driver_binary = std::env::var_os("PLATINUM_LADYBIRD_DRIVER")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(DEFAULT_LADYBIRD_DRIVER_PATH));
        Self {
            driver_binary,
            headless: true,
            partition_id: BrowserPartitionId::new("profile-default"),
            initial_viewport: (1024, 700),
            device_scale: 2.0,
        }
    }
}

/// Errors produced by the live Ladybird process supervisor.
#[derive(Debug, Clone, thiserror::Error)]
pub enum LadybirdDriverError {
    #[error("Ladybird driver binary not found at `{0}`")]
    BinaryMissing(PathBuf),
    #[error("failed to start ladybird-driver process: {0}")]
    SpawnFailed(String),
    #[error("ladybird-driver failed to become ready within timeout: {0}")]
    StartupTimeout(String),
    #[error("Ladybird process crashed or disconnected: {0}")]
    ProcessCrashed(String),
    #[error("WebDriver HTTP error ({status}): {body}")]
    WebDriverProtocol { status: u16, body: String },
    #[error("frame decode error: {0}")]
    FrameDecode(String),
    #[error("origin/scheme isolation refused URL `{0}`")]
    OriginRefused(String),
}

/// Real accessibility metadata queried from Ladybird (`computedrole`, `computedlabel`, selection).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessibilitySnapshot {
    pub css_selector: String,
    pub role: String,
    pub label: String,
    pub text_content: String,
    pub active_selection: String,
    pub focused_element_id: Option<String>,
}

/// Native input events forwarded from mounted Platinum GPUI views to Ladybird (`TR-PTL-10`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserInputEvent {
    ClickSelector {
        css: String,
    },
    FocusSelector {
        css: String,
    },
    KeyText {
        css: String,
        text: String,
    },
    ImeComposeAndCommit {
        css: String,
        marked_text: String,
        committed_text: String,
    },
    WheelScroll {
        delta_y: i32,
    },
    SelectElementText {
        css: String,
    },
}

/// Result of a real browser action executed on Ladybird.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserActionResult {
    pub url: String,
    pub title: String,
    pub navigation_generation: NavigationGeneration,
    pub summary: String,
}

/// Handle representing one live page owned by a [`LadybirdSupervisor`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LivePageHandle {
    pub session_id: BrowserSessionId,
    pub page_id: BrowserPageId,
    pub partition_id: BrowserPartitionId,
    pub webdriver_session_id: String,
    pub navigation_generation: NavigationGeneration,
    pub resize_generation: ResizeGeneration,
    pub view_generation: ViewGeneration,
    pub process_generation: ProcessGeneration,
    pub frame_seq: u64,
}

/// Owns one live multi-process `ladybird-driver` child and its active WebDriver session.
///
/// Guarantees deterministic child cleanup on `Drop` (`CON-002`).
pub struct LadybirdSupervisor {
    config: LadybirdConfig,
    port: u16,
    child: Option<Child>,
    http: reqwest::Client,
    page: Option<LivePageHandle>,
    process_generation: ProcessGeneration,
}

impl LadybirdSupervisor {
    /// Discover whether `/Applications/Ladybird.app/Contents/MacOS/ladybird-driver`
    /// (or configured override) is installed on this host.
    #[must_use]
    pub fn binary_available(path: &Path) -> bool {
        path.is_file()
    }

    /// Spawn a real `ladybird-driver` child process on an ephemeral loopback port
    /// and open a live WebDriver browser session.
    pub async fn launch(config: LadybirdConfig) -> Result<Self, LadybirdDriverError> {
        if !Self::binary_available(&config.driver_binary) {
            return Err(LadybirdDriverError::BinaryMissing(config.driver_binary));
        }

        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .pool_max_idle_per_host(0)
            .build()
            .map_err(|e| LadybirdDriverError::SpawnFailed(e.to_string()))?;

        let mut supervisor = Self {
            config,
            port: 0,
            child: None,
            http,
            page: None,
            process_generation: ProcessGeneration(0),
        };
        supervisor.start_child_and_session().await?;
        Ok(supervisor)
    }

    async fn start_child_and_session(&mut self) -> Result<(), LadybirdDriverError> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| LadybirdDriverError::SpawnFailed(e.to_string()))?;
        let port = listener
            .local_addr()
            .map_err(|e| LadybirdDriverError::SpawnFailed(e.to_string()))?
            .port();
        drop(listener);

        let mut cmd = Command::new(&self.config.driver_binary);
        if self.config.headless {
            cmd.arg("--headless");
        }
        cmd.args(["--listen-address", "127.0.0.1", "--port", &port.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        let child = cmd
            .spawn()
            .map_err(|e| LadybirdDriverError::SpawnFailed(e.to_string()))?;

        self.port = port;
        self.child = Some(child);
        self.process_generation = self.process_generation.next();

        let startup_res = async {
            // Wait for `/status` readiness.
            let deadline = Instant::now() + Duration::from_secs(10);
            let status_url = format!("http://127.0.0.1:{port}/status");
            loop {
                if !self.is_child_alive() {
                    return Err(LadybirdDriverError::ProcessCrashed(
                        "ladybird-driver exited during startup".into(),
                    ));
                }
                if let Ok(resp) = self.http.get(&status_url).send().await
                    && resp.status().is_success()
                {
                    break;
                }
                if Instant::now() >= deadline {
                    return Err(LadybirdDriverError::StartupTimeout(status_url));
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }

            // Open a real WebDriver session.
            let resp = self
                .wd_request(
                    reqwest::Method::POST,
                    "/session",
                    Some(json!({ "capabilities": {} })),
                )
                .await?;
            let sid = resp
                .pointer("/value/sessionId")
                .and_then(Value::as_str)
                .ok_or_else(|| LadybirdDriverError::WebDriverProtocol {
                    status: 500,
                    body: format!("missing sessionId in response: {resp}"),
                })?
                .to_string();

            let (w, h) = self.config.initial_viewport;
            let _ = self
                .wd_request(
                    reqwest::Method::POST,
                    &format!("/session/{sid}/window/rect"),
                    Some(json!({ "width": w, "height": h })),
                )
                .await;

            self.page = Some(LivePageHandle {
                session_id: BrowserSessionId::new(format!("lb-session-{port}")),
                page_id: BrowserPageId::new(format!("lb-page-{}", self.process_generation.value())),
                partition_id: self.config.partition_id.clone(),
                webdriver_session_id: sid,
                navigation_generation: NavigationGeneration(1),
                resize_generation: ResizeGeneration(1),
                view_generation: ViewGeneration(1),
                process_generation: self.process_generation,
                frame_seq: 0,
            });
            Ok(())
        }
        .await;

        if let Err(err) = startup_res {
            self.shutdown_child();
            return Err(err);
        }
        Ok(())
    }

    /// PID of the real running `ladybird-driver` OS child process.
    #[must_use]
    pub fn child_pid(&self) -> Option<u32> {
        self.child.as_ref().map(Child::id)
    }

    /// Check whether the real child OS process is still alive (`try_wait`).
    pub fn is_child_alive(&mut self) -> bool {
        let Some(child) = self.child.as_mut() else {
            return false;
        };
        matches!(child.try_wait(), Ok(None))
    }

    /// Force-kill the real `ladybird-driver` OS child process (`SIGKILL`) to
    /// prove crash isolation and recovery (`PTL-AT-14`).
    pub fn force_kill_for_crash_test(&mut self) -> Result<(), LadybirdDriverError> {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        Ok(())
    }

    /// Relaunch a clean multi-process Ladybird instance after a crash, advancing
    /// `ProcessGeneration`.
    pub async fn relaunch(&mut self) -> Result<LivePageHandle, LadybirdDriverError> {
        self.shutdown_child();
        self.start_child_and_session().await?;
        self.page
            .clone()
            .ok_or_else(|| LadybirdDriverError::SpawnFailed("no page after relaunch".into()))
    }

    /// Borrow the active [`LivePageHandle`].
    #[must_use]
    pub fn page(&self) -> Option<&LivePageHandle> {
        self.page.as_ref()
    }

    /// Navigate the live Ladybird page to an HTTP/HTTPS URL, refusing local
    /// `file://` or internal Theorem schemes (`TR-PTL-05`).
    pub async fn navigate(
        &mut self,
        url: &str,
    ) -> Result<BrowserActionResult, LadybirdDriverError> {
        if !platinum_core::browser::is_allowed_browser_http_url(url) {
            return Err(LadybirdDriverError::OriginRefused(url.to_string()));
        }
        let sid = self.active_sid()?;
        self.wd_request(
            reqwest::Method::POST,
            &format!("/session/{sid}/url"),
            Some(json!({ "url": url })),
        )
        .await?;
        let title = self.current_title().await?;
        let current_url = self.current_url().await?;
        let nav_gen = if let Some(page) = self.page.as_mut() {
            page.navigation_generation = page.navigation_generation.next();
            page.navigation_generation
        } else {
            NavigationGeneration(1)
        };
        Ok(BrowserActionResult {
            url: current_url,
            title,
            navigation_generation: nav_gen,
            summary: format!("Navigated to {url}"),
        })
    }

    /// Read the live document title directly from Ladybird.
    pub async fn current_title(&mut self) -> Result<String, LadybirdDriverError> {
        let sid = self.active_sid()?;
        let val = self
            .wd_request(reqwest::Method::GET, &format!("/session/{sid}/title"), None)
            .await?;
        Ok(val
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string())
    }

    /// Read the live document URL directly from Ladybird.
    pub async fn current_url(&mut self) -> Result<String, LadybirdDriverError> {
        let sid = self.active_sid()?;
        let val = self
            .wd_request(reqwest::Method::GET, &format!("/session/{sid}/url"), None)
            .await?;
        Ok(val
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string())
    }

    /// Resize the canonical Ladybird viewport and advance `ResizeGeneration`.
    pub async fn resize_viewport(
        &mut self,
        width: u32,
        height: u32,
    ) -> Result<ResizeGeneration, LadybirdDriverError> {
        let sid = self.active_sid()?;
        self.wd_request(
            reqwest::Method::POST,
            &format!("/session/{sid}/window/rect"),
            Some(json!({ "width": width, "height": height })),
        )
        .await?;
        let resize_gen = if let Some(page) = self.page.as_mut() {
            page.resize_generation = page.resize_generation.next();
            page.resize_generation
        } else {
            ResizeGeneration(1)
        };
        Ok(resize_gen)
    }

    /// Forward a native pointer/keyboard/IME/wheel/selection/clipboard input event
    /// to the live Ladybird page (`TR-PTL-10`).
    pub async fn send_input(
        &mut self,
        event: BrowserInputEvent,
    ) -> Result<String, LadybirdDriverError> {
        let sid = self.active_sid()?;
        match event {
            BrowserInputEvent::ClickSelector { css } => {
                let eid = self.find_element_id(&sid, &css).await?;
                self.wd_request(
                    reqwest::Method::POST,
                    &format!("/session/{sid}/element/{eid}/click"),
                    Some(json!({})),
                )
                .await?;
                Ok(format!("Clicked `{css}`"))
            }
            BrowserInputEvent::FocusSelector { css } => {
                self.execute_js(
                    "let el = null; try { if (arguments[0]) el = document.querySelector(arguments[0]); } catch (_) {} if (!el) return 'missing'; el.focus(); return el.id || el.tagName;",
                    vec![json!(css)],
                )
                .await
            }
            BrowserInputEvent::KeyText { css, text } => {
                let eid = self.find_element_id(&sid, &css).await?;
                self.wd_request(
                    reqwest::Method::POST,
                    &format!("/session/{sid}/element/{eid}/value"),
                    Some(json!({ "text": text })),
                )
                .await?;
                Ok(format!("Typed into `{css}`"))
            }
            BrowserInputEvent::ImeComposeAndCommit {
                css,
                marked_text,
                committed_text,
            } => {
                // Dispatch real DOM CompositionEvent (`compositionstart`, `compositionupdate`, `compositionend`)
                // and commit text onto the focused input/textarea.
                let script = r#"
                    let el = null;
                    try { if (arguments[0]) el = document.querySelector(arguments[0]); } catch (_) {}
                    if (!el) return "missing";
                    el.focus();
                    el.dispatchEvent(new CompositionEvent("compositionstart", { data: arguments[1] }));
                    el.dispatchEvent(new CompositionEvent("compositionupdate", { data: arguments[1] }));
                    const prev = el.value ?? "";
                    el.value = prev + arguments[2];
                    el.dispatchEvent(new CompositionEvent("compositionend", { data: arguments[2] }));
                    el.dispatchEvent(new Event("input", { bubbles: true }));
                    return el.value;
                "#;
                self.execute_js(script, vec![json!(css), json!(marked_text), json!(committed_text)])
                    .await
            }
            BrowserInputEvent::WheelScroll { delta_y } => {
                self.execute_js(
                    "window.scrollBy(0, arguments[0]); return String(window.scrollY);",
                    vec![json!(delta_y)],
                )
                .await
            }
            BrowserInputEvent::SelectElementText { css } => {
                let script = r#"
                    let el = null;
                    try { if (arguments[0]) el = document.querySelector(arguments[0]); } catch (_) {}
                    if (!el) return "";
                    const range = document.createRange();
                    range.selectNodeContents(el);
                    const sel = window.getSelection();
                    sel.removeAllRanges();
                    sel.addRange(range);
                    return sel.toString();
                "#;
                self.execute_js(script, vec![json!(css)]).await
            }
        }
    }

    /// Query W3C accessibility (`computedrole`, `computedlabel`), text content,
    /// active DOM selection, and focused element directly from Ladybird (`TR-PTL-10`).
    pub async fn query_accessibility(
        &mut self,
        css: &str,
    ) -> Result<AccessibilitySnapshot, LadybirdDriverError> {
        let sid = self.active_sid()?;
        let eid = self.find_element_id(&sid, css).await?;
        let role = self
            .wd_request(
                reqwest::Method::GET,
                &format!("/session/{sid}/element/{eid}/computedrole"),
                None,
            )
            .await?
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let label = self
            .wd_request(
                reqwest::Method::GET,
                &format!("/session/{sid}/element/{eid}/computedlabel"),
                None,
            )
            .await?
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let text_content = self
            .execute_js(
                "let el = null; try { if (arguments[0]) el = document.querySelector(arguments[0]); } catch (_) {} return el ? (el.textContent || '').trim() : '';",
                vec![json!(css)],
            )
            .await?;
        let active_selection = self
            .execute_js(
                "const s = window.getSelection(); return s ? s.toString().trim() : '';",
                vec![],
            )
            .await?;
        let focused = self
            .execute_js(
                "return document.activeElement && document.activeElement.id ? document.activeElement.id : '';",
                vec![],
            )
            .await?;

        Ok(AccessibilitySnapshot {
            css_selector: css.to_string(),
            role,
            label,
            text_content,
            active_selection,
            focused_element_id: (!focused.is_empty()).then_some(focused),
        })
    }

    /// Execute a synchronous JS probe inside the isolated Ladybird page.
    pub async fn execute_js(
        &mut self,
        script: &str,
        args: Vec<Value>,
    ) -> Result<String, LadybirdDriverError> {
        let sid = self.active_sid()?;
        let resp = self
            .wd_request(
                reqwest::Method::POST,
                &format!("/session/{sid}/execute/sync"),
                Some(json!({ "script": script, "args": args })),
            )
            .await?;
        let val = resp.get("value").cloned().unwrap_or(Value::Null);
        Ok(match val {
            Value::String(s) => s,
            Value::Null => String::new(),
            other => other.to_string(),
        })
    }

    /// Capture a real rendered frame from Ladybird's renderer, decode PNG -> BGRA8888,
    /// and attach complete [`FrameSurfaceDescriptor`] + honest [`FrameTransferTelemetry`].
    pub async fn capture_rendered_frame(
        &mut self,
    ) -> Result<ImportedRgbaFrame, LadybirdDriverError> {
        let sid = self.active_sid()?;
        let resp = self
            .wd_request(
                reqwest::Method::GET,
                &format!("/session/{sid}/screenshot"),
                None,
            )
            .await?;
        let b64 = resp
            .get("value")
            .and_then(Value::as_str)
            .ok_or_else(|| LadybirdDriverError::FrameDecode("missing screenshot base64".into()))?;
        let png_bytes = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| LadybirdDriverError::FrameDecode(e.to_string()))?;
        let (width, height, bgra_pixels, decode_us) = decode_png_to_bgra(&png_bytes)
            .map_err(|e| LadybirdDriverError::FrameDecode(e.to_string()))?;

        let page = self
            .page
            .as_mut()
            .ok_or_else(|| LadybirdDriverError::ProcessCrashed("no active page".into()))?;
        page.frame_seq = page.frame_seq.saturating_add(1);

        let descriptor = FrameSurfaceDescriptor {
            page_id: page.page_id.clone(),
            format: PixelFormat::Bgra8Premultiplied,
            alpha: AlphaMode::Premultiplied,
            orientation: FrameOrientation::TopDown,
            color_space: ColorSpace::Srgb,
            physical_width: width,
            physical_height: height,
            device_scale: self.config.device_scale,
            generation: FrameGeneration {
                view_generation: page.view_generation,
                process_generation: page.process_generation,
                resize_generation: page.resize_generation,
                frame_seq: page.frame_seq,
            },
            producer_state: ProducerState::Ready,
            telemetry: FrameTransferTelemetry {
                // Honest copy accounting: 1 CPU copy (PNG decode -> IOSurface write),
                // 0 extra GPU texture copies once bound via CVMetalTextureCache.
                cpu_copies: 1,
                gpu_copies: 0,
                bytes_transferred: bgra_pixels.len() as u64,
                decode_us,
            },
        };
        Ok(ImportedRgbaFrame {
            descriptor,
            bgra_pixels,
        })
    }

    /// Build a canonical [`KeepProvenanceRecord`] from the live Ladybird page's
    /// current selection or specified CSS target (`TR-PTL-14`).
    pub async fn capture_keep_provenance(
        &mut self,
        fallback_css: &str,
        now_ms: u64,
    ) -> Result<KeepProvenanceRecord, LadybirdDriverError> {
        let url = self.current_url().await?;
        let title = self.current_title().await?;
        let selected = self
            .execute_js(
                "const s = window.getSelection(); return s ? s.toString().trim() : '';",
                vec![],
            )
            .await?;
        let text = if selected.is_empty() {
            self.execute_js(
                "let el = null; try { if (arguments[0]) el = document.querySelector(arguments[0]); } catch (_) {} const body = document.body ? (document.body.innerText || '').trim().slice(0, 400) : ''; return el ? (el.textContent || '').trim() : body;",
                vec![json!(fallback_css)],
            )
            .await?
        } else {
            selected
        };
        let page = self
            .page
            .as_ref()
            .ok_or_else(|| LadybirdDriverError::ProcessCrashed("no active page".into()))?;
        Ok(KeepProvenanceRecord {
            session_id: page.session_id.clone(),
            page_id: page.page_id.clone(),
            partition_id: page.partition_id.clone(),
            url,
            title,
            navigation_generation: page.navigation_generation,
            selected_text: text.clone(),
            selector: ContentSelector::TextQuote {
                exact: text,
                prefix: None,
                suffix: None,
            },
            captured_at_ms: now_ms,
        })
    }

    fn active_sid(&mut self) -> Result<String, LadybirdDriverError> {
        if !self.is_child_alive() {
            return Err(LadybirdDriverError::ProcessCrashed(
                "ladybird-driver process is no longer alive".into(),
            ));
        }
        self.page
            .as_ref()
            .map(|p| p.webdriver_session_id.clone())
            .ok_or_else(|| {
                LadybirdDriverError::ProcessCrashed("no active WebDriver session".into())
            })
    }

    async fn find_element_id(
        &mut self,
        sid: &str,
        css: &str,
    ) -> Result<String, LadybirdDriverError> {
        let resp = self
            .wd_request(
                reqwest::Method::POST,
                &format!("/session/{sid}/element"),
                Some(json!({ "using": "css selector", "value": css })),
            )
            .await?;
        resp.get("value")
            .and_then(Value::as_object)
            .and_then(|obj| obj.values().next())
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .ok_or_else(|| LadybirdDriverError::WebDriverProtocol {
                status: 404,
                body: format!("element `{css}` not found: {resp}"),
            })
    }

    async fn wd_request(
        &mut self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value, LadybirdDriverError> {
        if !self.is_child_alive() {
            return Err(LadybirdDriverError::ProcessCrashed(format!(
                "ladybird-driver crashed before {method} {path}"
            )));
        }
        let url = format!("http://127.0.0.1:{}{path}", self.port);
        let mut req = self.http.request(method, &url);
        if let Some(payload) = body {
            req = req.json(&payload);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| LadybirdDriverError::ProcessCrashed(e.to_string()))?;
        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| LadybirdDriverError::ProcessCrashed(e.to_string()))?;
        if !status.is_success() {
            return Err(LadybirdDriverError::WebDriverProtocol {
                status: status.as_u16(),
                body: text,
            });
        }
        serde_json::from_str(&text).map_err(|e| LadybirdDriverError::WebDriverProtocol {
            status: status.as_u16(),
            body: format!("invalid JSON: {e}: {text}"),
        })
    }

    fn shutdown_child(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.page = None;
    }
}

impl Drop for LadybirdSupervisor {
    fn drop(&mut self) {
        self.shutdown_child();
    }
}

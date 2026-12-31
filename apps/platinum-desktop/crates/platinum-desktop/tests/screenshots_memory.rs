//! Offscreen screenshots of the memory surfaces, in the dark and light presets,
//! against a local test owner. No person's data is read.
//!
//! `PLATINUM_SCREENSHOT_DIR=/path cargo test --locked -p platinum-desktop --test screenshots_memory`

use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Entity, HeadlessAppContext, SharedString,
    WindowBounds, WindowOptions, px, size,
};
use platinum_core::ids::{EnvironmentId, ScopedThreadKey, ThreadId};
use platinum_core::stream::RunPhase;
use platinum_desktop::actions::bind_keys_and_menus;
use platinum_desktop::memory_controller::{Decision, MemoryAction};
use platinum_desktop::settings_view::SOURCES_PAGE_IX;
use platinum_desktop::{
    ActiveSurface, DesktopController, DesktopLaunchConfig, WorkbenchView, builtin_theme_presets,
};
use platinum_theorem::auth::MemoryCredentialStore;
use platinum_theorem::chat_client::{TheoremChatClient, TheoremChatConfig};
use platinum_theorem::local_server::{LocalProviderMode, LocalTheoremServer};
use platinum_theorem::memory::{BeliefUseView, BeliefsQuery, TheoremMemoryClient};
use tempfile::TempDir;

fn main() {
    let out = std::env::var("PLATINUM_SCREENSHOT_DIR").expect("PLATINUM_SCREENSHOT_DIR");
    std::fs::create_dir_all(&out).expect("output folder");
    let themes = [("Platinum Slate", "dark"), ("Platinum Paper", "light")];
    // With a real node named, preserve the archive path first, then run mounted
    // Incognito lifecycle and synthetic belief correction acceptance against it.
    if let Ok(url) = std::env::var("THEOREM_REAL_URL") {
        let token = std::env::var("THEOREM_REAL_TOKEN").expect("THEOREM_REAL_TOKEN");
        for (preset, mode) in themes {
            capture_restore(Path::new(&out), preset, mode, &url, &token);
        }
        for (preset, mode) in themes {
            capture_real_incognito(Path::new(&out), preset, mode, &url, &token);
        }
        for (preset, mode) in themes {
            capture_real_belief_correction(Path::new(&out), preset, mode, &url, &token);
        }
        return;
    }
    for (preset, mode) in themes {
        capture(Path::new(&out), preset, mode);
    }
}

struct Stage {
    cx: HeadlessAppContext,
    win: AnyWindowHandle,
    view: Entity<WorkbenchView>,
    ctrl: Entity<DesktopController>,
    out: std::path::PathBuf,
    mode: &'static str,
}

impl Stage {
    fn visible(&mut self, id: &str) -> bool {
        let id = SharedString::from(id.to_string());
        self.cx
            .update_window(self.win, |_, window, cx| {
                window.render_frame(cx);
                window.try_find(id).is_some()
            })
            .expect("window")
    }

    fn until(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            // The app's polling runs on the test clock, which only moves when told.
            self.cx.advance_clock(Duration::from_millis(20));
            self.cx.run_until_parked();
            if done(self) {
                return;
            }
            assert!(Instant::now() < deadline, "never saw {what}");
            thread::sleep(Duration::from_millis(30));
        }
    }

    fn shown(&mut self, id: &str) {
        self.until(id, |s| s.visible(id));
    }

    fn click(&mut self, id: &str) {
        self.shown(id);
        let id = SharedString::from(id.to_string());
        self.cx
            .update_window(self.win, |_, window, cx| {
                window.click(id, cx);
                window.render_frame(cx);
            })
            .expect("window");
        self.cx.run_until_parked();
    }

    fn drive(
        &mut self,
        f: impl FnOnce(&mut DesktopController, &mut gpui_kit::Context<DesktopController>),
    ) {
        let ctrl = self.ctrl.clone();
        self.cx.update(|cx| {
            ctrl.update(cx, |c, cx| {
                f(c, cx);
                cx.notify();
            })
        });
        self.cx.run_until_parked();
    }

    fn connect(&mut self, url: &str, token: &str) {
        let (url, token) = (url.to_string(), token.to_string());
        self.drive(move |c, cx| {
            c.connect_environment(
                EnvironmentId::new("local"),
                "This computer",
                url,
                Some(token),
                cx,
            )
            .expect("connect");
        });
    }

    fn sources_page(&mut self) {
        self.click("platinum-nav-settings");
        let view = self.view.clone();
        self.cx.update(|cx| {
            let settings = view.read(cx).settings_view();
            settings.update(cx, |sv, cx| sv.select_page(SOURCES_PAGE_IX, cx));
        });
        self.shown("platinum-sources");
    }

    fn shot(&mut self, name: &str) {
        // Let spinners and arriving answers settle.
        for _ in 0..10 {
            self.cx.advance_clock(Duration::from_millis(100));
            thread::sleep(Duration::from_millis(30));
            self.cx.run_until_parked();
        }
        self.cx
            .update_window(self.win, |_, window, cx| {
                window.render_frame(cx);
                window.render_frame(cx);
            })
            .expect("window");
        let path = self.out.join(format!("{name}-{}.png", self.mode));
        self.cx
            .capture_screenshot(self.win)
            .expect("screenshot")
            .save(&path)
            .expect("save");
        println!("saved {}", path.display());
    }

    fn close(self) {
        let Stage {
            mut cx,
            win,
            view,
            ctrl,
            ..
        } = self;
        let released = ctrl.downgrade();
        cx.update_window(win, |_, window, _| window.remove_window())
            .expect("close window");
        drop(view);
        drop(ctrl);
        cx.run_until_parked();
        // A dropped view's state, and the controller handle it holds, is freed only when an
        // effect cycle ends; parking the executor alone does not end one.
        cx.update(|_| ());
        released.assert_released();
    }
}

/// Recursively scan every file under `dir` for a synthetic marker string.
fn dir_contains_marker(dir: &Path, needle: &str) -> bool {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(next) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&next) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.is_file() {
                let bytes = std::fs::read(&path).unwrap_or_default();
                if String::from_utf8_lossy(&bytes).contains(needle) {
                    return true;
                }
            }
        }
    }
    false
}

/// A `launchctl` and `lsof` that answer for a node job that exists only here.
fn pretend_node_job(dir: &Path, port: u16) -> platinum_desktop::local_node::NodeJobs {
    use std::os::unix::fs::PermissionsExt as _;
    let agents = dir.join("agents");
    std::fs::create_dir_all(&agents).expect("agents");
    let job = serde_json::json!({
        "Label": "test.theorem.node",
        "ProgramArguments": ["theorem", "node", "run", "--port", port.to_string()],
    });
    std::fs::write(agents.join("node.plist"), job.to_string()).expect("plist");
    let script = |name: &str, body: &str| {
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("script");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("mode");
        path
    };
    platinum_desktop::local_node::NodeJobs {
        launchctl: script("launchctl", "echo ' pid = 4242'"),
        lsof: script("lsof", "echo 4242"),
        agents_dir: agents,
    }
}

/// Export with a passphrase from a real node, then restore the file into it.
fn capture_restore(out: &Path, preset: &'static str, mode: &'static str, url: &str, token: &str) {
    let tmp = TempDir::new().expect("temp dir");
    let mut s = window(out, preset, mode, tmp.path());
    s.connect(url, token);
    s.sources_page();
    s.shown("platinum-archive-export");
    let file = tmp.path().join("memory.theorem-archive");
    let passphrase = "synthetic passphrase";
    let target = file.clone();
    s.drive(move |c, cx| {
        c.run_memory(
            MemoryAction::Export {
                path: target,
                passphrase: Some(passphrase.into()),
            },
            cx,
        );
    });
    let ctrl = s.ctrl.clone();
    let said = move |s: &mut Stage, start: &'static str| {
        s.cx.update(|cx| {
            let memory = &ctrl.read(cx).memory;
            assert_eq!(memory.failure, None);
            memory
                .archive
                .summary
                .as_deref()
                .filter(|said| said.starts_with(start))
                .map(str::to_string)
        })
    };
    s.until("the export", |s| said(s, "Saved ").is_some());
    println!("{}", said(&mut s, "Saved ").expect("saved"));

    // The wrong passphrase reads nothing.
    let chosen = file.clone();
    s.drive(move |c, cx| {
        c.run_memory(
            MemoryAction::PreviewRestore {
                path: chosen,
                passphrase: Some("not it".into()),
            },
            cx,
        );
    });
    let ctrl = s.ctrl.clone();
    s.until("the refusal", |s| {
        s.cx.update(|cx| ctrl.read(cx).memory.failure.is_some())
    });
    s.cx.update(|cx| {
        let failure = ctrl.read(cx).memory.failure.clone().expect("refused");
        println!("wrong passphrase: {}", failure.message);
        assert!(ctrl.read(cx).memory.archive.staged.is_none());
    });
    s.shot("09a-restore-wrong-passphrase");

    let chosen = file.clone();
    s.drive(move |c, cx| {
        c.memory.failure = None;
        c.run_memory(
            MemoryAction::PreviewRestore {
                path: chosen,
                passphrase: Some(passphrase.into()),
            },
            cx,
        );
    });
    s.shown("platinum-archive-preview");
    s.shot("09b-restore-preview");
    s.click("platinum-archive-restore");
    s.click("platinum-memory-confirm-0");
    let ctrl = s.ctrl.clone();
    s.until("the restore", |s| {
        s.cx.update(|cx| {
            let memory = &ctrl.read(cx).memory;
            assert_eq!(memory.failure, None);
            memory
                .archive
                .summary
                .as_deref()
                .is_some_and(|said| said.starts_with("Restored "))
        })
    });
    s.cx.update(|cx| {
        println!("{:?}", ctrl.read(cx).memory.archive.summary);
    });
    s.shot("09c-restored");
}

/// Verify Incognito lifecycle (enter, memory-read block, refused exit + retry,
/// clean exit with ordinary draft restore, and close/reopen isolation) against a
/// real mounted Theorem node.
fn capture_real_incognito(
    out: &Path,
    preset: &'static str,
    mode: &'static str,
    url: &str,
    token: &str,
) {
    let tmp = TempDir::new().expect("temp dir");
    let mut s = window(out, preset, mode, tmp.path());
    s.connect(url, token);

    let title = format!("Synthetic incognito proof ({mode})");
    let ctrl = s.ctrl.clone();
    let thread = s.cx.update(|cx| {
        ctrl.update(cx, |c, cx| {
            c.create_thread(Some(title), cx).expect("create thread")
        })
    });

    let ordinary_draft = format!("Synthetic ordinary draft ({mode})");
    let draft_thread = thread.clone();
    let draft_text = ordinary_draft.clone();
    s.drive(move |c, _| {
        c.sync_draft_from_editor(&draft_thread, draft_text, 0..0, false);
    });

    // Enter Incognito: banner appears, ordinary draft is hidden, memory reads are blocked.
    s.click("platinum-composer-incognito");
    s.shown("platinum-composer-incognito-banner");
    let ctrl = s.ctrl.clone();
    s.cx.update(|cx| {
        let c = ctrl.read(cx);
        assert!(c.incognito.is_active(), "incognito must be active");
        assert_eq!(
            c.drafts
                .draft(&thread)
                .map(|d| d.text.as_str())
                .unwrap_or(""),
            "",
            "incognito draft starts empty"
        );
    });

    s.drive(|c, cx| c.run_memory(MemoryAction::LoadReviews, cx));
    s.shown("platinum-memory-failure");
    let ctrl = s.ctrl.clone();
    s.cx.update(|cx| {
        let failure = ctrl
            .read(cx)
            .memory
            .failure
            .as_ref()
            .expect("memory refused in incognito");
        assert!(
            failure.message.contains("Incognito"),
            "expected Incognito refusal, got {}",
            failure.message
        );
    });
    s.drive(|c, _| c.memory.failure = None);

    // Send a synthetic private turn on the real node so the thread is registered
    // for owner-side Incognito cleanup (whether generative models are on or off).
    let private_marker = format!("SYNTHETIC-INCOGNITO-{mode}-QUARTZ");
    let send_thread = thread.clone();
    s.drive(move |c, cx| {
        c.send_prompt_async(send_thread, Some(private_marker), cx)
            .expect("private turn admitted locally");
    });
    let ctrl = s.ctrl.clone();
    let wait_thread = thread.clone();
    s.until("private turn to settle", |s| {
        s.cx.update(|cx| {
            ctrl.read(cx).catalog.thread(&wait_thread).is_some_and(|t| {
                t.active_run_id.is_none()
                    && matches!(
                        t.run_phase,
                        RunPhase::Completed | RunPhase::Failed | RunPhase::UnknownOutcome
                    )
            })
        })
    });
    let ctrl = s.ctrl.clone();
    s.cx.update(|cx| {
        assert!(
            ctrl.read(cx).incognito.threads().contains(&thread),
            "thread must be tracked for owner-side incognito cleanup"
        );
    });
    assert!(
        !dir_contains_marker(tmp.path(), "SYNTHETIC-INCOGNITO"),
        "private turn marker leaked to profile disk while active"
    );
    s.shot("10a-incognito-active");

    // Refused exit & Retry against the real mounted server: temporarily supply an
    // invalid synthetic token so DELETE /api/memory/v1/incognito/{thread} fails
    // with 401 and keeps Incognito open with the Retry control.
    let env_id = EnvironmentId::new("local");
    let invalid_client = TheoremChatClient::new(TheoremChatConfig::new(
        env_id.clone(),
        url,
        "synthetic-invalid-incognito-retry-token",
    ))
    .expect("invalid synthetic client");
    let ctrl = s.ctrl.clone();
    let saved_client = s.cx.update(|cx| {
        ctrl.update(cx, |c, _| {
            let entry = c.environments.get_mut(&env_id).expect("local environment");
            std::mem::replace(&mut entry.client, invalid_client)
        })
    });

    s.click("platinum-composer-incognito-close");
    s.shown("platinum-incognito-error");
    s.shown("platinum-incognito-retry");
    let ctrl = s.ctrl.clone();
    s.cx.update(|cx| {
        assert!(
            ctrl.read(cx).incognito.is_active(),
            "refused close must keep Incognito active"
        );
    });
    s.shot("10b-incognito-end-retry");

    // Restore the valid owner client and retry exit through the UI Retry control.
    let restore_env = env_id.clone();
    s.drive(move |c, _| {
        let entry = c
            .environments
            .get_mut(&restore_env)
            .expect("local environment");
        entry.client = saved_client;
    });
    s.click("platinum-incognito-retry");
    let ctrl = s.ctrl.clone();
    s.until("incognito retry exit", |s| {
        s.cx.update(|cx| !ctrl.read(cx).incognito.is_active())
    });
    assert!(!s.visible("platinum-composer-incognito-banner"));
    assert!(!s.visible("platinum-incognito-error"));
    let ctrl = s.ctrl.clone();
    s.cx.update(|cx| {
        let c = ctrl.read(cx);
        assert_eq!(
            c.drafts
                .draft(&thread)
                .map(|d| d.text.as_str())
                .unwrap_or(""),
            ordinary_draft,
            "ordinary draft must return after Incognito ends"
        );
        let record = c.catalog.thread(&thread).expect("thread after exit");
        assert!(
            !format!("{:?}", record.messages).contains("SYNTHETIC-INCOGNITO"),
            "private marker must not remain in thread messages after exit"
        );
    });
    assert!(
        !dir_contains_marker(tmp.path(), "SYNTHETIC-INCOGNITO"),
        "private marker leaked to profile disk after exit"
    );
    s.shot("10c-incognito-exited");

    // Close/reopen isolation: enter Incognito again, type a second synthetic private
    // marker, close the workbench completely, reopen on the same profile, and verify
    // no private state persists on disk or in the reopened workbench.
    s.click("platinum-composer-incognito");
    s.shown("platinum-composer-incognito-banner");
    let reopen_marker = format!("SYNTHETIC-INCOGNITO-REOPEN-{mode}-OPAL");
    let marker_thread = thread.clone();
    s.drive(move |c, _| {
        c.sync_draft_from_editor(&marker_thread, reopen_marker, 0..0, false);
    });
    assert!(
        !dir_contains_marker(tmp.path(), "SYNTHETIC-INCOGNITO"),
        "second private marker leaked before close"
    );
    s.close();
    assert!(
        !dir_contains_marker(tmp.path(), "SYNTHETIC-INCOGNITO"),
        "private marker leaked on close"
    );

    let mut reopened = window(out, preset, mode, tmp.path());
    reopened.connect(url, token);
    let reopen_thread = thread.clone();
    reopened.drive(move |c, cx| {
        let project = c.active_project.clone().expect("active project on reopen");
        c.refresh_project_threads(&env_id, &project)
            .expect("refresh threads on reopen");
        c.select_thread(reopen_thread, cx);
    });
    let ctrl = reopened.ctrl.clone();
    reopened.cx.update(|cx| {
        let c = ctrl.read(cx);
        assert!(
            !c.incognito.is_active(),
            "reopened workbench must not resume Incognito"
        );
        assert_eq!(
            c.drafts
                .draft(&thread)
                .map(|d| d.text.as_str())
                .unwrap_or(""),
            ordinary_draft,
            "ordinary draft must survive close/reopen without private draft"
        );
        let record = c.catalog.thread(&thread).expect("reopened thread");
        assert!(
            !format!("{:?}", record.messages).contains("SYNTHETIC-INCOGNITO"),
            "private marker must not appear on reopened thread"
        );
    });
    assert!(!reopened.visible("platinum-composer-incognito-banner"));
    assert!(
        !dir_contains_marker(tmp.path(), "SYNTHETIC-INCOGNITO"),
        "private marker leaked after reopen"
    );
    reopened.shot("10d-incognito-reopened-isolated");
    println!("incognito lifecycle passed ({mode})");
}

/// Build a same-owner synthetic seed archive from an exported template archive
/// so a real models-off node can restore a non-empty belief for inspection and
/// live correction without adding crate dependencies or touching real data.
const SEED_ARCHIVE_SCRIPT: &str = r#"
from datetime import datetime, timezone
import hashlib, json, struct, sys, zipfile

_B3_IV = [
    0x6A09E667, 0xBB67AE85, 0x3C6EF372, 0xA54FF53A,
    0x510E527F, 0x9B05688C, 0x1F83D9AB, 0x5BE0CD19,
]
_B3_PERM = [2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8]
_M32 = 0xFFFFFFFF

def blake3_short_hex(data: bytes) -> str:
    assert len(data) <= 64
    def ror(x, n):
        return ((x >> n) | (x << (32 - n))) & _M32
    def g(s, a, b, c, d, mx, my):
        s[a] = (s[a] + s[b] + mx) & _M32; s[d] = ror(s[d] ^ s[a], 16)
        s[c] = (s[c] + s[d]) & _M32;      s[b] = ror(s[b] ^ s[c], 12)
        s[a] = (s[a] + s[b] + my) & _M32; s[d] = ror(s[d] ^ s[a], 8)
        s[c] = (s[c] + s[d]) & _M32;      s[b] = ror(s[b] ^ s[c], 7)
    m = list(struct.unpack("<16I", data.ljust(64, b"\x00")))
    s = [*_B3_IV, *_B3_IV[:4], 0, 0, len(data), 11]
    for r in range(7):
        g(s, 0, 4, 8, 12, m[0], m[1]); g(s, 1, 5, 9, 13, m[2], m[3])
        g(s, 2, 6, 10, 14, m[4], m[5]); g(s, 3, 7, 11, 15, m[6], m[7])
        g(s, 0, 5, 10, 15, m[8], m[9]); g(s, 1, 6, 11, 12, m[10], m[11])
        g(s, 2, 7, 8, 13, m[12], m[13]); g(s, 3, 4, 9, 14, m[14], m[15])
        if r < 6:
            m = [m[i] for i in _B3_PERM]
    out = [(s[i] ^ s[i + 8]) & _M32 for i in range(8)]
    return struct.pack("<8I", *out).hex()

template_path, out_path, subject_id, predicate, value, mode = sys.argv[1:7]
with zipfile.ZipFile(template_path, "r") as zf:
    entries = {name: zf.read(name) for name in zf.namelist()}
manifest = json.loads(entries.pop("manifest.json"))
tenant = manifest["tenant"]
owner = manifest["owner_id"]
for name in list(entries):
    if name.endswith(".json") and name not in {"payload/coverage.json", "payload/branches.json"}:
        entries[name] = b"[]"

seed_dt = datetime(2026, 11, 30, 12, 0, 0, tzinfo=timezone.utc)
seed_ms = int(seed_dt.timestamp() * 1000)
cal = {
    "date": "2026-11-30",
    "time_of_day": "12:00:00",
    "timezone": "UTC",
    "precision": "second",
    "instant_ms": seed_ms,
}
issue_obj = {
    "tenant": tenant,
    "owner": owner,
    "holder": "theorem",
    "subject_id": subject_id,
    "predicate": predicate,
    "scope": "global",
}
issue_key = f"{tenant}|{owner}|theorem|{subject_id}|{predicate}|global"
quote = f"Prefer {value} for synthetic review ({mode})."
quote_bytes = quote.encode("utf-8")
ev_id = f"ev:seed:platinum-real:{mode}"
claim_id = f"claim:seed:platinum-real:{mode}"
just_id = f"just:seed:platinum-real:{mode}"

evidence = {
    "id": ev_id,
    "tenant": tenant,
    "owner": owner,
    "origin_family": f"fam:seed:platinum-real:{mode}",
    "source_id": f"seed:platinum-real:{mode}",
    "import_id": f"import:seed:platinum-real:{mode}",
    "source_revision": "1",
    "span": {
        "start_byte": 0,
        "end_byte": len(quote_bytes),
        "quote": quote,
        "quote_digest": "blake3:" + blake3_short_hex(quote_bytes),
    },
    "speaker": owner,
    "subject_id": subject_id,
    "mentioned_entity_ids": [],
    "coauthors": [],
    "occurred_at": cal,
    "seen_at": cal,
    "recorded_at": cal,
    "commit_seq": 1,
    "visibility": "owner_only",
    "permitted_uses": ["*"],
    "policy_epoch": 1,
    "untraceable": False,
    "derived_from_evidence_ids": [],
    "deleted": False,
    "revoked": False,
}
claim = {
    "id": claim_id,
    "issue_key": issue_obj,
    "subject_id": subject_id,
    "predicate": predicate,
    "value": value,
    "display_value": value,
    "polarity": "affirm",
    "scope": "global",
    "exclusivity": "exclusive",
    "crm_record_ref": None,
    "mentioned_entity_ids": [],
    "summary_source_evidence_ids": [],
    "inseparable_mixed_summary": False,
}
justification = {
    "id": just_id,
    "tenant": tenant,
    "owner": owner,
    "issue_key": issue_key,
    "claim_id": claim_id,
    "rule_id": "rule:seed_synthetic_belief",
    "rule_revision": "1",
    "premise_evidence_ids": [ev_id],
    "premise_claim_ids": [],
    "required_decision_ids": [],
    "assumptions": [],
    "applicability_conditions": [],
    "independent_assertion": False,
    "undercut_by_ids": [],
    "valid_interval": {"valid_from": cal},
    "branch": "main",
    "policy_epoch": 1,
    "active": True,
}

def wrap(rec_id, kind, payload):
    return {
        "id": rec_id,
        "kind": kind,
        "local_revision": 1,
        "owner_id": owner,
        "branch": "main",
        "payload": payload,
        "raw_payload": None,
        "source_ref": None,
        "incognito": False,
        "deleted": False,
        "requires_reauthorization": False,
    }

entries["payload/spans.json"] = json.dumps([wrap(ev_id, "span", evidence)]).encode()
entries["payload/claims.json"] = json.dumps([wrap(claim_id, "claim", claim)]).encode()
entries["payload/justifications.json"] = json.dumps([wrap(just_id, "justification", justification)]).encode()
for kind in manifest["counts"]:
    manifest["counts"][kind] = 0
manifest["counts"]["spans"] = 1
manifest["counts"]["claims"] = 1
manifest["counts"]["justifications"] = 1
manifest["exported_at_ms"] = seed_ms
manifest["files"] = {k: hashlib.sha256(v).hexdigest() for k, v in sorted(entries.items())}
manifest["sha256"] = hashlib.sha256(
    "".join(f"{k}={v}\n" for k, v in sorted(manifest["files"].items())).encode()
).hexdigest()

with zipfile.ZipFile(out_path, "w") as zf:
    zf.writestr("manifest.json", json.dumps(manifest))
    for name, content in entries.items():
        zf.writestr(name, content)
"#;

fn build_seed_belief_archive(
    template: &Path,
    out: &Path,
    subject_id: &str,
    predicate: &str,
    value: &str,
    mode: &str,
) {
    let status = Command::new("python3")
        .args(["-I", "-B", "-c", SEED_ARCHIVE_SCRIPT])
        .arg(template)
        .arg(out)
        .arg(subject_id)
        .arg(predicate)
        .arg(value)
        .arg(mode)
        .status()
        .expect("python3 seed archive builder");
    assert!(status.success(), "seed archive builder failed: {status}");
}

/// Restore a non-empty synthetic belief into the real mounted node through the
/// Sources UI, inspect it beside chat, correct it via `MemoryAction::Decide`,
/// and verify the updated belief and revision on fresh readback.
fn capture_real_belief_correction(
    out: &Path,
    preset: &'static str,
    mode: &'static str,
    url: &str,
    token: &str,
) {
    let tmp = TempDir::new().expect("temp dir");
    let mut s = window(out, preset, mode, tmp.path());
    s.connect(url, token);
    s.sources_page();
    s.shown("platinum-archive-export");

    let template = tmp.path().join("template.theorem-archive");
    let export_target = template.clone();
    s.drive(move |c, cx| {
        c.run_memory(
            MemoryAction::Export {
                path: export_target,
                passphrase: None,
            },
            cx,
        );
    });
    let ctrl = s.ctrl.clone();
    s.until("template archive export", |s| {
        s.cx.update(|cx| {
            let memory = &ctrl.read(cx).memory;
            assert_eq!(memory.failure, None);
            memory
                .archive
                .summary
                .as_deref()
                .is_some_and(|said| said.starts_with("Saved "))
        })
    });

    let subject_id = format!("note:platinum-real-{mode}");
    let predicate = "preferred_window";
    let initial_value = "Tuesday morning";
    let corrected_value = "Thursday afternoon";
    let seed = tmp.path().join("seed-belief.theorem-archive");
    build_seed_belief_archive(
        &template,
        &seed,
        &subject_id,
        predicate,
        initial_value,
        mode,
    );

    s.drive(move |c, cx| {
        c.run_memory(
            MemoryAction::PreviewRestore {
                path: seed,
                passphrase: None,
            },
            cx,
        );
    });
    s.shown("platinum-archive-preview");
    s.click("platinum-archive-restore");
    s.click("platinum-memory-confirm-0");
    let ctrl = s.ctrl.clone();
    s.until("non-empty seed restore", |s| {
        s.cx.update(|cx| {
            let memory = &ctrl.read(cx).memory;
            assert_eq!(memory.failure, None);
            memory
                .archive
                .summary
                .as_deref()
                .is_some_and(|said| said.starts_with("Restored "))
        })
    });
    let ctrl = s.ctrl.clone();
    s.cx.update(|cx| {
        let summary = ctrl
            .read(cx)
            .memory
            .archive
            .summary
            .as_deref()
            .expect("restore summary");
        assert!(
            !summary.starts_with("Restored 0 items"),
            "expected non-empty seed restore, got: {summary}"
        );
        println!("seed restore ({mode}): {summary}");
    });

    // Query the real node for the restored belief's exact issue key and revision.
    let env_id = EnvironmentId::new("local");
    let (rt, mem_client) = s.cx.update(|cx| {
        let c = s.ctrl.read(cx);
        let cfg = c
            .environments
            .get(&env_id)
            .expect("local environment")
            .client
            .config()
            .clone();
        (
            c.runtime_handle(),
            TheoremMemoryClient::new(cfg).expect("memory client"),
        )
    });
    let listed = rt
        .block_on(mem_client.query_beliefs(&BeliefsQuery {
            subject: Some(subject_id),
            ..Default::default()
        }))
        .expect("query restored beliefs");
    let seeded = listed
        .beliefs
        .iter()
        .find(|b| b.predicate == predicate && b.display_value == initial_value)
        .expect("seeded belief visible from real node");
    let issue_key = seeded.issue_key.clone();
    let before_revision = seeded.revision;

    // Open a thread so the belief inspector renders beside the conversation.
    let ctrl = s.ctrl.clone();
    let title = format!("Synthetic belief proof ({mode})");
    s.cx.update(|cx| {
        ctrl.update(cx, |c, cx| {
            c.create_thread(Some(title), cx).expect("belief thread");
        });
    });
    let explain_before = issue_key.clone();
    s.drive(move |c, cx| {
        c.run_memory(
            MemoryAction::Explain {
                issue_key: explain_before,
            },
            cx,
        );
    });
    s.shown("platinum-belief-inspector");
    let ctrl = s.ctrl.clone();
    s.cx.update(|cx| {
        let explained = ctrl
            .read(cx)
            .memory
            .explanation
            .as_ref()
            .expect("initial explanation");
        assert_eq!(explained.display_value, initial_value);
        assert_eq!(explained.revision, before_revision);
    });
    s.shot("11a-belief-before-correction");

    // Apply a live correction through Platinum's real Decision path.
    let decide_issue = issue_key.clone();
    s.drive(move |c, cx| {
        c.memory.notice = None;
        c.run_memory(
            MemoryAction::Decide(Decision {
                issue_key: decide_issue,
                action: "edit".into(),
                expected_revision: before_revision,
                new_value: Some(serde_json::Value::String(corrected_value.into())),
                effective_from: None,
                asked: Default::default(),
            }),
            cx,
        );
    });
    let ctrl = s.ctrl.clone();
    s.until("belief correction saved", |s| {
        s.cx.update(|cx| {
            let memory = &ctrl.read(cx).memory;
            assert_eq!(memory.failure, None);
            memory.notice.as_deref() == Some("Answer saved.")
                && memory
                    .explanation
                    .as_ref()
                    .is_some_and(|view| view.display_value == corrected_value)
        })
    });

    // Clear and re-read from the real node via Explain to verify durable readback.
    s.drive(move |c, cx| {
        c.memory.explanation = None;
        c.run_memory(MemoryAction::Explain { issue_key }, cx);
    });
    let ctrl = s.ctrl.clone();
    s.until("corrected belief readback", |s| {
        s.cx.update(|cx| {
            let memory = &ctrl.read(cx).memory;
            assert_eq!(memory.failure, None);
            memory.explanation.is_some()
        })
    });
    s.shown("platinum-belief-inspector");
    let ctrl = s.ctrl.clone();
    s.cx.update(|cx| {
        let explained = ctrl
            .read(cx)
            .memory
            .explanation
            .as_ref()
            .expect("corrected explanation");
        assert_eq!(explained.display_value, corrected_value);
        assert!(
            explained.revision > before_revision,
            "correction must advance revision (before={before_revision}, after={})",
            explained.revision
        );
        assert!(
            matches!(
                explained.epistemic_badge.as_str(),
                "you_told_me" | "you_confirmed"
            ),
            "expected person-authored badge after edit, got {}",
            explained.epistemic_badge
        );
        assert!(
            explained.uses.is_empty(),
            "models-off real node must not fabricate use receipts"
        );
        println!(
            "corrected belief ({mode}): {} -> {} (rev {} -> {})",
            initial_value, explained.display_value, before_revision, explained.revision
        );
    });
    s.shot("11b-belief-corrected");
}

/// The app's window on a profile under `dir`, in one of the two presets.
fn window(out: &Path, preset: &'static str, mode: &'static str, dir: &Path) -> Stage {
    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(gpui_kit::assets::AllAssets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        bind_keys_and_menus(cx);
    });
    let launch = DesktopLaunchConfig {
        profile_dir: dir.join("profile"),
        legacy_profile_dir: None,
        workspace_roots: Vec::new(),
    };
    let ctrl = cx.update(|cx| {
        cx.new(|_| {
            DesktopController::load_with_credentials(launch, Arc::new(MemoryCredentialStore::new()))
                .expect("load controller")
        })
    });
    let for_window = ctrl.clone();
    let (win, view) = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(1280.0), px(1400.0)),
                ))),
                focus: true,
                show: false,
                ..Default::default()
            },
            cx,
            move |window, cx| cx.new(|cx| WorkbenchView::new(for_window.clone(), window, cx)),
        )
        .expect("window")
    });
    cx.update_window(win.into(), |_, window, cx| {
        ctrl.update(cx, |c, cx| {
            let theme = builtin_theme_presets()
                .into_iter()
                .find(|p| p.id == preset)
                .expect("preset");
            let _ = c.apply_theme_preset(&theme, false, Some(window), cx);
        });
    })
    .expect("window");
    Stage {
        cx,
        win: win.into(),
        view,
        ctrl,
        out: out.to_path_buf(),
        mode,
    }
}

fn capture(out: &Path, preset: &'static str, mode: &'static str) {
    let tmp = TempDir::new().expect("temp dir");
    let mut s = window(out, preset, mode, tmp.path());
    let rt = s.cx.update(|cx| s.ctrl.read(cx).runtime_handle());
    let mut server = rt
        .block_on(LocalTheoremServer::start(
            "tenant-shots",
            "shots@example.invalid",
            "shots-token",
            None,
            LocalProviderMode::FixedReply("This reply stays in the private session.".into()),
        ))
        .expect("test owner");
    server.seed_thread("thr-a", "Plan the list", Some("avery"));

    let port = server
        .base_url()
        .rsplit(':')
        .next()
        .and_then(|port| port.parse().ok())
        .expect("port");
    let jobs = pretend_node_job(tmp.path(), port);
    s.drive(|c, _| c.node_jobs = jobs);
    s.connect(&server.base_url(), "shots-token");

    // Setup during onboarding: the choice, the folders, then what was found.
    s.drive(|c, _| c.active_surface = ActiveSurface::Onboarding);
    s.cx.update_window(s.win, |_, window, cx| {
        window.render_frame(cx);
        window.within("platinum-onboard-choice").click(0usize, cx);
        window.render_frame(cx);
    })
    .expect("window");
    s.cx.run_until_parked();
    s.click("platinum-setup-adapter-claude-code");
    s.shot("01-setup-choose");
    // The owner is still opening its store, then gets there.
    server.memory(|m| m.preview_not_ready = 10_000);
    s.click("platinum-setup-preview");
    s.shown("platinum-setup-waiting-long");
    s.shot("01b-setup-waiting");
    server.memory(|m| m.preview_not_ready = 0);
    s.shown("platinum-setup-preview-claude-code");
    server.memory(|m| {
        m.preview_reading_polls = 10_000;
        m.preview_not_judged = 1;
    });
    s.click("platinum-setup-preview");
    s.shown("platinum-setup-reading-claude-code");
    s.shot("02a-setup-reading");
    server.memory(|m| {
        m.preview_reading_polls = 0;
        m.preview_not_judged = 0;
    });
    s.click("platinum-setup-preview");
    s.until("the reading to end", |s| {
        !s.visible("platinum-setup-reading-claude-code")
    });
    s.shot("02-setup-preview");
    s.click("platinum-setup-connect");
    s.until("a source", |_| server.memory(|m| !m.sources.is_empty()));
    server.memory(|m| m.seed_samples());
    let source = server.memory(|m| m.sources.keys().next().cloned().expect("source"));

    s.drive(|c, _| c.active_surface = ActiveSurface::Home);
    s.sources_page();
    s.drive(|c, cx| {
        c.run_memory(MemoryAction::LoadSources, cx);
        c.run_memory(MemoryAction::LoadReviews, cx);
    });
    s.shown(&format!("src-row-{source}"));
    // A reload asked while one is still in flight is dropped, so ask until seen.
    s.until("the question", |s| {
        s.drive(|c, cx| c.run_memory(MemoryAction::LoadReviews, cx));
        s.visible("review-0-confirm")
    });
    s.shot("03-settings-sources");
    s.click(&format!("src-open-{source}"));
    s.click(&format!("src-why-{source}-0"));
    s.shown(&format!("src-reason-{source}-0"));
    s.shot("03b-source-opened");
    s.click(&format!("src-open-{source}"));
    s.click(&format!("src-erase-{source}"));
    s.shown("platinum-memory-confirm-0");
    s.shot("04-forget-asks-first");
    s.drive(|c, cx| c.dismiss_confirmation(cx));
    s.click("platinum-tb-back");

    let thread = ScopedThreadKey::new(EnvironmentId::new("local"), ThreadId::new("thr-a"));
    let open = thread.clone();
    server.memory(|m| {
        if let Some(belief) = m.beliefs.get_mut("avery:commitment:C:due") {
            belief.uses.push(BeliefUseView {
                use_id: "use-draft-wednesday".into(),
                target_kind: "draft".into(),
                target_id: "draft-wednesday".into(),
                used_at: "2026-11-26T15:00:00Z".into(),
                revision_used: 1,
                stale: true,
                summary: "Workshop materials follow-up to Noor".into(),
            });
        }
    });
    s.drive(move |c, cx| c.select_thread(open, cx));
    s.drive(|c, cx| {
        c.run_memory(
            MemoryAction::Explain {
                issue_key: "avery:commitment:C:due".into(),
            },
            cx,
        );
    });
    s.shown("platinum-belief-inspector");
    s.shown("platinum-belief-used-in");
    s.shown("platinum-belief-use-0");
    s.shot("05-why-beside-chat");
    s.drive(|c, _| c.memory.explanation = None);

    // A comparison with one change ticked.
    server.memory(|m| m.changed_in_fork = vec!["avery:language_pref:cpp".into()]);
    s.drive(|c, cx| {
        c.run_memory(
            MemoryAction::PreviewFork {
                issue_key: "avery:commitment:C:due".into(),
            },
            cx,
        );
    });
    s.click("platinum-memory-confirm-0");
    s.click("platinum-fork-keep-0");
    s.shot("05b-comparison");
    s.drive(|c, cx| c.run_memory(MemoryAction::DiscardFork, cx));
    s.until("the comparison to close", |s| {
        !s.visible("platinum-composer-fork-indicator")
    });

    s.click("platinum-composer-incognito");
    s.shown("platinum-composer-incognito-banner");
    let private = thread.clone();
    s.drive(move |c, cx| {
        c.send_prompt_async(private, Some("A question I do not want kept".into()), cx)
            .expect("send");
    });
    let ctrl = s.ctrl.clone();
    s.until("the private reply", |s| {
        s.cx.update(|cx| {
            ctrl.read(cx)
                .active_thread_record()
                .is_some_and(|t| t.run_phase == platinum_core::stream::RunPhase::Completed)
        })
    });
    s.shot("06-incognito");
    s.click("platinum-composer-incognito");
    s.until("Incognito to end", |s| {
        !s.visible("platinum-composer-incognito-banner")
    });

    s.click("platinum-nav-devices");
    s.shown("platinum-node-stop");
    s.shot("07-this-computer");

    s.sources_page();
    // A restore preview that says what becomes of earlier answers.
    server.memory(|m| m.archive_answers = true);
    let file = tmp.path().join("memory.theorem-archive");
    std::fs::write(&file, b"archive bytes").expect("archive");
    s.drive(move |c, cx| {
        c.run_memory(
            MemoryAction::PreviewRestore {
                path: file,
                passphrase: None,
            },
            cx,
        );
    });
    s.shown("platinum-archive-answers");
    s.shot("08-restore-answers");
    s.drive(|c, cx| c.forget_restore_preview(cx));
    s.click("platinum-models-switch");
    s.until("models off", |_| {
        server.memory(|m| m.settings.generative_models_disabled)
    });
    s.click("platinum-tb-back");
    let open = thread.clone();
    s.drive(move |c, cx| {
        c.select_thread(open.clone(), cx);
        c.sync_draft_from_editor(&open, "Draft the list".into(), 0..0, false);
        c.send_prompt_async(open, None, cx).expect("admitted");
    });
    s.shown("platinum-composer-models-off");
    s.shot("08-models-off");

    server.shutdown();
}

//! Real product acceptance driver implementing `platinum-acceptance-driver/1`
//! for `SPEC-PLATINUM-DESKTOP-1.0` (`PTD-AT-01`..`PTD-AT-15`).

mod fixtures;

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, anyhow};
use clap::Parser;
use fixtures::{DriverConfig, FixtureManager, sha256_file, sha256_hex};
use platinum_core::parity::T3_ORACLE_PIN;
use serde::Deserialize;
use serde_json::{Value, json};

const PROTOCOL: &str = "platinum-acceptance-driver/1";

#[derive(Debug, Parser)]
#[command(name = "platinum-acceptance-driver", version)]
struct Cli {
    /// Absolute path to the compiled native `platinum-desktop` executable.
    #[arg(long)]
    native_build: PathBuf,

    /// Optional Platinum repository root (auto-detected from `--native-build` if omitted).
    #[arg(long)]
    workspace_root: Option<PathBuf>,

    /// Optional path to pinned T3 Code oracle checkout (`f6c4ee5e39181f11af4b1154c89312e40b581d75`).
    #[arg(long)]
    t3_repo: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
struct Request {
    id: i64,
    method: String,
    #[serde(default)]
    params: Value,
}

fn infer_workspace_root(native_build: &Path) -> Result<PathBuf> {
    let mut cur = native_build
        .canonicalize()
        .unwrap_or_else(|_| native_build.to_path_buf());
    while let Some(parent) = cur.parent() {
        if parent.join("apps/platinum-desktop/Cargo.toml").is_file() {
            return Ok(parent.to_path_buf());
        }
        cur = parent.to_path_buf();
    }
    Ok(std::env::current_dir()?)
}

fn repo_provenance(name: &str, repo_path: &Path) -> Result<Value> {
    let head = Command::new("git")
        .arg("-C")
        .arg(repo_path)
        .args(["rev-parse", "HEAD"])
        .output()
        .with_context(|| format!("git rev-parse HEAD in {}", repo_path.display()))?;
    if !head.status.success() {
        return Err(anyhow!("git rev-parse failed in {}", repo_path.display()));
    }
    let commit = String::from_utf8_lossy(&head.stdout).trim().to_string();

    let status = Command::new("git")
        .arg("-C")
        .arg(repo_path)
        .args(["status", "--porcelain=v1"])
        .output()
        .context("git status")?;
    let status_text = String::from_utf8_lossy(&status.stdout);
    let dirty = !status_text.trim().is_empty();

    let mut obj = json!({
        "name": name,
        "path": repo_path.display().to_string(),
        "commit": commit,
        "dirty": dirty,
    });
    if dirty {
        let diff = Command::new("git")
            .arg("-C")
            .arg(repo_path)
            .args(["diff", "HEAD"])
            .output()
            .context("git diff HEAD")?;
        let mut combined = Vec::new();
        combined.extend_from_slice(status_text.as_bytes());
        combined.extend_from_slice(&diff.stdout);
        obj["working_tree_sha256"] = Value::String(sha256_hex(&combined));
    }
    Ok(obj)
}

fn build_hello(cfg: &DriverConfig) -> Result<Value> {
    let build_sha256 = sha256_file(&cfg.native_build)?;
    let self_exe = std::env::current_exe()?;
    let adapter_sha256 = sha256_file(&self_exe)?;

    let mut repos = vec![repo_provenance("Platinum", &cfg.workspace_root)?];
    if let Some(ref t3) = cfg.t3_repo
        && t3.is_dir()
    {
        repos.push(repo_provenance("t3code", t3)?);
    }

    let rustc_ver = Command::new(
        std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join(".cargo/bin/rustc"))
            .filter(|p| p.is_file())
            .unwrap_or_else(|| PathBuf::from("rustc")),
    )
    .arg("--version")
    .output()
    .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    .unwrap_or_else(|_| "unknown".to_string());

    Ok(json!({
        "protocol": PROTOCOL,
        "mode": "product",
        "evidence_tier": "contract_fixture_with_real_owners",
        "mounted_ui_verification_command": "cargo test --locked -p platinum-desktop --test ui",
        "evidence_honesty_note": "Driver exercises real LocalTheoremServer, OS PTY, real Git, pinned T3 ACP replay, and --verify-window binary launch; synthetic FixtureState ui.observe entries are explicitly tagged contract_fixture and are not mounted GPUI UI evidence.",
        "candidate": {
            "repositories": repos,
            "build_sha256": build_sha256,
            "build_path": cfg.native_build.display().to_string(),
        },
        "adapter": {
            "name": "platinum-acceptance-driver",
            "version": env!("CARGO_PKG_VERSION"),
            "executable_sha256": adapter_sha256,
            "t3_oracle_pin": T3_ORACLE_PIN,
        },
        "environment": {
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "rustc": rustc_ver,
            "gpui_kit": "0.12.0",
            "native_build_path": cfg.native_build.display().to_string(),
        },
        "boundary_sources": {
            "ui_workbench": "apps/platinum-desktop/crates/platinum-desktop/src/workbench.rs",
            "graph_workbench_view": "apps/platinum-desktop/crates/platinum-desktop/src/graph_workbench_view.rs",
            "reusable_graph_canvas": "apps/platinum-desktop/crates/gpui-graph-canvas/src/canvas_view.rs",
            "graph_workbench_owner": "apps/platinum-desktop/crates/gpui-graph-workbench/src/owner.rs",
            "production_transport": "apps/platinum-desktop/crates/platinum-theorem/src/chat_client.rs",
            "owner_readback": "apps/platinum-desktop/crates/platinum-theorem/src/local_server.rs",
            "pty_reader": "apps/platinum-desktop/crates/platinum-theorem/src/terminal.rs",
            "git_reader": "apps/platinum-desktop/crates/platinum-theorem/src/scm.rs",
            "t3_oracle": "apps/platinum-desktop/crates/platinum-t3-bridge/src/lib.rs",
        }
    }))
}

fn handle_request(cfg: &DriverConfig, mgr: &mut FixtureManager, req: &Request) -> Result<Value> {
    let p = &req.params;
    let case_id = p
        .get("case_id")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");
    let fixture_id = p.get("fixture_id").and_then(|v| v.as_str()).unwrap_or("");

    match req.method.as_str() {
        "hello" => build_hello(cfg),
        "fixture.create" => {
            let kind = p
                .get("kind")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("missing kind"))?;
            let seed = p.get("seed").and_then(|v| v.as_u64()).unwrap_or(0);
            let data = p.get("data").unwrap_or(&Value::Null);
            mgr.create_fixture(kind, seed, data)
        }
        "ui.perform" => {
            let action = p
                .get("action")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("missing action"))?;
            let data = p.get("data").unwrap_or(&Value::Null);
            mgr.ui_perform(fixture_id, action, data)
        }
        "ui.observe" => {
            let query = p
                .get("query")
                .and_then(|v| v.as_str())
                .unwrap_or("workspace");
            let data = p.get("data").unwrap_or(&Value::Null);
            mgr.ui_observe(case_id, fixture_id, query, data)
        }
        "owner.read" => {
            let query = p
                .get("query")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("missing query"))?;
            let data = p.get("data").unwrap_or(&Value::Null);
            mgr.owner_read(case_id, fixture_id, query, data)
        }
        "fault.set" => {
            let kind = p
                .get("kind")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("missing fault kind"))?;
            let data = p.get("data").unwrap_or(&Value::Null);
            mgr.fault_set(fixture_id, kind, data)
        }
        "fault.clear" => mgr.fault_clear(fixture_id),
        "client.restart" => mgr.client_restart(fixture_id),
        "fixture.release" => {
            let boundary = p.get("boundary").and_then(|v| v.as_str()).unwrap_or("");
            mgr.fixture_release(fixture_id, boundary)
        }
        "fixture.revoke" => {
            let env = p.get("environment").and_then(|v| v.as_str()).unwrap_or("");
            mgr.fixture_revoke(fixture_id, env)
        }
        "fixture.git_mutate" => {
            let op = p.get("operation").and_then(|v| v.as_str()).unwrap_or("");
            mgr.fixture_git_mutate(fixture_id, op)
        }
        "evidence.collect" => {
            let dir = p
                .get("output_directory")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("missing output_directory"))?;
            mgr.collect_evidence(case_id, Path::new(dir))
        }
        "fixture.cleanup" => mgr.cleanup_fixture(fixture_id),
        other => Err(anyhow!("unsupported method `{other}`")),
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let workspace_root = match cli.workspace_root {
        Some(p) => p,
        None => infer_workspace_root(&cli.native_build)?,
    };
    let t3_repo = cli
        .t3_repo
        .or_else(|| std::env::var_os("PLATINUM_T3_ORACLE_REPO").map(PathBuf::from));

    let cfg = DriverConfig {
        native_build: cli.native_build,
        workspace_root,
        t3_repo,
    };
    let mut mgr = FixtureManager::new(cfg.clone())?;

    let stdin = io::stdin();
    let mut stdout = io::stdout();

    for line in stdin.lock().lines() {
        let line = match line {
            Ok(l) => l,
            Err(err) => {
                eprintln!("driver stdin error: {err}");
                break;
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        let req: Request = match serde_json::from_str(&line) {
            Ok(r) => r,
            Err(err) => {
                eprintln!("invalid JSON request: {err}");
                continue;
            }
        };

        let reply = match handle_request(&cfg, &mut mgr, &req) {
            Ok(result) => json!({ "id": req.id, "result": result }),
            Err(err) => {
                let msg = err.to_string();
                let code = if msg.starts_with("BLOCKED:") {
                    "BLOCKED"
                } else {
                    "DRIVER_ERROR"
                };
                json!({
                    "id": req.id,
                    "error": {
                        "code": code,
                        "message": msg,
                    }
                })
            }
        };
        writeln!(stdout, "{}", serde_json::to_string(&reply)?)?;
        stdout.flush()?;
    }

    Ok(())
}

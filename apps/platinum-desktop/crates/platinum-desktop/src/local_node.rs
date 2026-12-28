//! This computer's own Theorem node: the processor that reads the person's files.
//!
//! `theorem setup` installs it as a launchd job running `theorem node run --port N`.
//! Platinum finds that job by the port it is connected to, and stops or starts it
//! with `launchctl`. The job the script installer writes names no port, so it is
//! found only while its own process answers. A node started any other way is
//! shown, not controlled.
//!
//! A job is stopped only when its process is the one answering the connected port:
//! that proves it is this node, with this data directory, and not a neighbour.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// A job this app stopped, with the port it proved then. A script's job names no
/// port, so without this there would be no way to start it again from here.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct StoppedNode(pub Option<(NodeJob, u16)>);

impl StoppedNode {
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let next = path.with_extension("json.next");
        std::fs::write(&next, serde_json::to_vec(self)?)?;
        std::fs::rename(next, path)
    }
}

/// Where launchd jobs are looked for and which `launchctl` controls them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeJobs {
    pub agents_dir: PathBuf,
    pub launchctl: PathBuf,
    pub lsof: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeJob {
    pub label: String,
    pub plist: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeState {
    Running,
    /// Its job is not loaded.
    Stopped,
    /// It does not answer, and Platinum cannot tell that it was stopped.
    Unreachable,
}

/// What the screen says about this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalNodeView {
    pub state: NodeState,
    pub job: Option<NodeJob>,
}

impl Default for NodeJobs {
    fn default() -> Self {
        Self {
            agents_dir: dirs::home_dir()
                .unwrap_or_default()
                .join("Library/LaunchAgents"),
            launchctl: PathBuf::from("/bin/launchctl"),
            lsof: PathBuf::from("/usr/sbin/lsof"),
        }
    }
}

/// The plist's `ProgramArguments` and `Label`, read with the system's own converter.
fn read_job(plist: &Path) -> Option<(String, Vec<String>)> {
    let output = Command::new("/usr/bin/plutil")
        .args(["-convert", "json", "-o", "-", "--"])
        .arg(plist)
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    let job: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    let arguments = job["ProgramArguments"]
        .as_array()?
        .iter()
        .filter_map(|word| word.as_str().map(str::to_string))
        .collect();
    Some((job["Label"].as_str()?.to_string(), arguments))
}

fn serves(arguments: &[String], port: u16) -> bool {
    let port = port.to_string();
    arguments.windows(2).any(|w| w == ["node", "run"])
        && arguments.windows(2).any(|w| w == ["--port", port.as_str()])
}

/// The label of the node a script starts (`install-claude-desktop.sh`): it execs
/// the server, so the job's process is the listener.
const SCRIPT_NODE_LABEL: &str = "com.theorem.claude-mod-node";

/// launchd gives a job 20 seconds to exit before it kills it.
const EXIT_WAIT: Duration = Duration::from_secs(30);

/// The launchd domain of the person signed in.
fn domain() -> Option<String> {
    use std::os::unix::fs::MetadataExt as _;
    let home = dirs::home_dir()?;
    Some(format!("gui/{}", std::fs::metadata(home).ok()?.uid()))
}

impl NodeJobs {
    /// The job that serves `port`: the one `theorem setup` installs, which
    /// names its port, or the one the script installer writes, which does not.
    /// The second counts only while its own process is what listens there.
    pub fn find(&self, port: u16) -> Option<NodeJob> {
        self.job_where(|_, arguments| serves(arguments, port))
            .or_else(|| {
                self.job_where(|label, _| label == SCRIPT_NODE_LABEL)
                    .filter(|job| self.is_serving(job, port))
            })
    }

    /// The job this app stopped on `port`, while its file still holds that job
    /// and it has not been loaded again.
    pub fn stopped(&self, remembered: &StoppedNode, port: u16) -> Option<NodeJob> {
        let (job, _) = remembered.0.as_ref().filter(|(_, was)| *was == port)?;
        let (label, _) = read_job(&job.plist)?;
        (label == job.label && !self.is_loaded(job)).then(|| job.clone())
    }

    fn job_where(&self, is_it: impl Fn(&str, &[String]) -> bool) -> Option<NodeJob> {
        std::fs::read_dir(&self.agents_dir)
            .ok()?
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "plist"))
            .find_map(|plist| {
                let (label, arguments) = read_job(&plist)?;
                is_it(&label, &arguments).then_some(NodeJob { label, plist })
            })
    }

    fn launchctl(&self, args: &[&str]) -> Result<String, String> {
        let output = Command::new(&self.launchctl)
            .args(args)
            .output()
            .map_err(|err| format!("launchctl could not run ({err})."))?;
        if output.status.success() {
            return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
        }
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }

    /// The process ids listening on `port`.
    fn listeners(&self, port: u16) -> Vec<u32> {
        Command::new(&self.lsof)
            .args(["-nP", "-t", &format!("-iTCP:{port}"), "-sTCP:LISTEN"])
            .output()
            .map(|output| {
                String::from_utf8_lossy(&output.stdout)
                    .split_whitespace()
                    .filter_map(|pid| pid.parse().ok())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// What launchd says of the job; none when it is not loaded.
    fn printed(&self, job: &NodeJob) -> Option<String> {
        let domain = domain()?;
        self.launchctl(&["print", &format!("{domain}/{}", job.label)])
            .ok()
    }

    pub fn is_loaded(&self, job: &NodeJob) -> bool {
        self.printed(job).is_some()
    }

    /// Whether the job's own process is what answers on `port`.
    pub fn is_serving(&self, job: &NodeJob, port: u16) -> bool {
        let pid = self.printed(job).and_then(|printed| job_pid(&printed));
        pid.is_some_and(|pid| self.listeners(port).contains(&pid))
    }

    pub fn stop(&self, job: &NodeJob, port: u16) -> Result<(), String> {
        if !self.is_serving(job, port) {
            return Err("The job found is not what is answering, so it was left alone.".into());
        }
        let domain = domain().ok_or("Your user id could not be read.")?;
        self.launchctl(&["bootout", &format!("{domain}/{}", job.label)])?;
        // `bootout` returns while the node is still closing its data, and a
        // second node cannot open it until the first has gone.
        let deadline = Instant::now() + EXIT_WAIT;
        while self.is_loaded(job) {
            if Instant::now() > deadline {
                return Err("It was told to stop and is still running.".into());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        Ok(())
    }

    pub fn start(&self, job: &NodeJob, port: u16) -> Result<(), String> {
        if !self.listeners(port).is_empty() {
            return Err("Something else is already using its port.".into());
        }
        let domain = domain().ok_or("Your user id could not be read.")?;
        let plist = job.plist.display().to_string();
        self.launchctl(&["bootstrap", &domain, &plist]).map(|_| ())
    }
}

/// The `pid = N` line of `launchctl print`.
fn job_pid(printed: &str) -> Option<u32> {
    printed
        .lines()
        .find_map(|line| line.trim().strip_prefix("pid = ")?.parse().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_serves_only_the_port_it_runs_on() {
        let words = |line: &str| line.split(' ').map(str::to_string).collect::<Vec<_>>();
        let job = words("/u/.theorem/bin/theorem node run --port 8390 --tenant t");
        assert!(serves(&job, 8390));
        assert!(!serves(&job, 8391));
        assert!(!serves(&words("other --port 8390"), 8390));
        assert_eq!(job_pid("\tstate = running\n\tpid = 42\n"), Some(42));
        assert_eq!(job_pid("\tstate = spawn scheduled\n"), None);
    }

    #[test]
    fn stop_returns_only_once_the_job_has_gone() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::TempDir::new().expect("dir");
        let script = |name: &str, body: String| {
            let path = dir.path().join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}")).expect("script");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("mode");
            path
        };
        // Still listed for two more looks after `bootout`, as a node that is
        // still closing its data is.
        let left = dir.path().join("left");
        let jobs = NodeJobs {
            agents_dir: dir.path().to_path_buf(),
            launchctl: script(
                "launchctl",
                format!(
                    "left='{}'\n\
                     case \"$1\" in\n\
                     bootout) echo 2 > \"$left\";;\n\
                     print) n=$(cat \"$left\" 2>/dev/null || echo 9)\n\
                     [ \"$n\" -gt 0 ] || exit 1\n\
                     [ \"$n\" -eq 9 ] || echo $((n - 1)) > \"$left\"\n\
                     echo ' pid = 42';;\n\
                     esac\n",
                    left.display()
                ),
            ),
            lsof: script("lsof", "echo 42\n".into()),
        };
        let job = NodeJob {
            label: "test.node".into(),
            plist: dir.path().join("node.plist"),
        };

        jobs.stop(&job, 8390).expect("stopped");

        assert!(!jobs.is_loaded(&job));
    }
}

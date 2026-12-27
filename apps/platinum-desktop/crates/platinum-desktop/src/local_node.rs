//! This computer's own Theorem node: the processor that reads the person's files.
//!
//! `theorem setup` installs it as a launchd job running `theorem node run --port N`.
//! Platinum finds that job by the port it is connected to, and stops or starts it
//! with `launchctl`. A node started any other way is shown, not controlled.
//!
//! A job is stopped only when its process is the one answering the connected port:
//! that proves it is this node, with this data directory, and not a neighbour.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Where launchd jobs are looked for and which `launchctl` controls them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeJobs {
    pub agents_dir: PathBuf,
    pub launchctl: PathBuf,
    pub lsof: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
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

/// The launchd domain of the person signed in.
fn domain() -> Option<String> {
    use std::os::unix::fs::MetadataExt as _;
    let home = dirs::home_dir()?;
    Some(format!("gui/{}", std::fs::metadata(home).ok()?.uid()))
}

impl NodeJobs {
    /// The job that serves `port`, if `theorem setup` installed one.
    pub fn find(&self, port: u16) -> Option<NodeJob> {
        std::fs::read_dir(&self.agents_dir)
            .ok()?
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "plist"))
            .find_map(|plist| {
                let (label, arguments) = read_job(&plist)?;
                serves(&arguments, port).then_some(NodeJob { label, plist })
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
        self.launchctl(&["bootout", &format!("{domain}/{}", job.label)])
            .map(|_| ())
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
}

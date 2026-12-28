//! Whether Theorem knows this app as the person (api-contract, "Who may answer").
//!
//! What would take something away waits in Review unless it comes from the
//! person's own client. On this computer that is the key `theorem setup` keeps
//! for the person's own apps, beside the one their agents use. The person's key
//! is only ever sent to the node job that setup installed, is never stored a
//! second time, and is never given to anything this app starts.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use platinum_core::ids::EnvironmentId;
use platinum_core::profile_file::{QuarantinedFile, load_or_quarantine};
use platinum_theorem::auth::{CredentialStore, MacOsKeychainStore};
use platinum_theorem::memory::port_on_this_computer;

use crate::local_node::NodeJobs;

/// The item the agents' key is kept in, and the person's beside it.
const AGENTS_SERVICE: &str = "theorem-claude-mod-node";
const PERSON_SERVICE: &str = "theorem-claude-mod-node-person";

/// Where `theorem setup` keeps the two keys of this computer's node.
#[derive(Clone)]
pub struct NodeKeys {
    pub person: Arc<dyn CredentialStore>,
    pub agents: Arc<dyn CredentialStore>,
    pub account: String,
}

impl NodeKeys {
    /// The person's login Keychain; none when no user name is set.
    pub fn of_this_person() -> Option<Self> {
        let account = std::env::var("USER").ok().filter(|u| !u.is_empty())?;
        Some(Self {
            person: Arc::new(MacOsKeychainStore::new(PERSON_SERVICE)),
            agents: Arc::new(MacOsKeychainStore::new(AGENTS_SERVICE)),
            account,
        })
    }
}

/// How the owner of a connection will take what this app says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// This computer's node, spoken to with the person's own key.
    OwnKey,
    /// This computer's node, and setup has not made the person's key yet.
    NoOwnKey,
    /// The node refused the person's key: it was started before the key was made.
    KeyRefused,
    /// The person's key is there and could not be read.
    KeyUnreadable,
}

impl Standing {
    /// What to tell the person, in plain words; nothing when all is well.
    pub fn words(self) -> Option<&'static str> {
        match self {
            Standing::OwnKey => None,
            Standing::NoOwnKey => Some(
                "This app does not have its own key yet, so forgetting something, or asking \
                 Theorem to stop using it, waits in Review. Run theorem setup again in Terminal \
                 to give this app its own key.",
            ),
            Standing::KeyRefused => Some(
                "Theorem on this computer did not accept this app's key. Restart Theorem on this \
                 computer, then connect again.",
            ),
            Standing::KeyUnreadable => Some(
                "This app could not read its key from the Keychain. Unlock your Keychain, then \
                 connect again.",
            ),
        }
    }

    /// Whether the person may put the notice away for good.
    pub fn dismissable(self) -> bool {
        matches!(self, Standing::NoOwnKey)
    }
}

/// The key a connection goes out with. No `Debug`: it holds a secret.
pub struct Access {
    pub token: String,
    /// Whether the key is the caller's own to keep; this computer's are not.
    pub keep: bool,
    pub standing: Option<Standing>,
}

impl Access {
    /// What the app may store of it: nothing of this computer's own keys.
    pub fn kept(&self) -> String {
        if self.keep {
            self.token.clone()
        } else {
            String::new()
        }
    }

    fn supplied(token: String) -> Self {
        Self {
            token,
            keep: true,
            standing: None,
        }
    }
}

/// Whether the node job `theorem setup` installed is what answers at `base_url`.
fn serves_setup_node(base_url: &str, jobs: &NodeJobs) -> bool {
    let Some(port) = port_on_this_computer(base_url) else {
        return false;
    };
    jobs.find(port)
        .is_some_and(|job| jobs.is_serving(&job, port))
}

/// Which key to use for `base_url`, given the one saved or typed for it.
/// Reads files, processes and the Keychain: call it off the UI thread.
pub fn access(
    base_url: &str,
    supplied: String,
    jobs: &NodeJobs,
    keys: Option<&NodeKeys>,
) -> Access {
    match keys.filter(|_| serves_setup_node(base_url, jobs)) {
        Some(keys) => this_computers(supplied, keys),
        None => Access::supplied(supplied),
    }
}

/// The person's key when setup has made it; otherwise whatever worked before.
fn this_computers(supplied: String, keys: &NodeKeys) -> Access {
    let held = |token: String, standing: Standing| Access {
        token,
        keep: false,
        standing: Some(standing),
    };
    match keys.person.load_token(&keys.account) {
        Ok(Some(own)) => held(own, Standing::OwnKey),
        // Falling back would have the person's words filed as an agent's.
        Err(_) => held(String::new(), Standing::KeyUnreadable),
        Ok(None) if !supplied.is_empty() => Access {
            standing: Some(Standing::NoOwnKey),
            ..Access::supplied(supplied)
        },
        Ok(None) => match keys.agents.load_token(&keys.account) {
            Ok(Some(agents)) => held(agents, Standing::NoOwnKey),
            _ => Access::supplied(supplied),
        },
    }
}

/// The notices the person has put away, and how each connection stands.
pub struct Recognition {
    path: PathBuf,
    dismissed: BTreeSet<String>,
    standings: BTreeMap<EnvironmentId, Standing>,
    quarantined: Option<QuarantinedFile>,
}

impl Recognition {
    pub fn open(path: PathBuf) -> Self {
        let (dismissed, quarantined) = load_or_quarantine(&path);
        Self {
            path,
            dismissed,
            standings: BTreeMap::new(),
            quarantined,
        }
    }

    pub fn quarantined(&self) -> Option<&QuarantinedFile> {
        self.quarantined.as_ref()
    }

    pub fn set(&mut self, environment: &EnvironmentId, standing: Option<Standing>) {
        match standing {
            Some(standing) => self.standings.insert(environment.clone(), standing),
            None => self.standings.remove(environment),
        };
    }

    /// The owner did not accept the key: of the person's own, only a restart helps.
    pub fn refused(&mut self, environment: &EnvironmentId) {
        if self.standing(environment) == Some(Standing::OwnKey) {
            self.set(environment, Some(Standing::KeyRefused));
        }
    }

    pub fn standing(&self, environment: &EnvironmentId) -> Option<Standing> {
        self.standings.get(environment).copied()
    }

    /// The notice to show for `environment`, unless it was put away.
    pub fn notice(&self, environment: &EnvironmentId) -> Option<(Standing, &'static str)> {
        let standing = self.standing(environment)?;
        let words = standing.words()?;
        (!self.dismissed.contains(&format!("{standing:?}"))).then_some((standing, words))
    }

    pub fn dismiss(&mut self, standing: Standing) -> std::io::Result<()> {
        self.dismissed.insert(format!("{standing:?}"));
        let bytes = serde_json::to_vec(&self.dismissed)?;
        let next = self.path.with_extension("json.next");
        std::fs::write(&next, bytes)?;
        std::fs::rename(next, &self.path)
    }
}

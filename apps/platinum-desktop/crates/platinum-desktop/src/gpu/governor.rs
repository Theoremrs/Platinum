//! Resource governance for the Design Lab GPU specimens (GPU-007).
//!
//! Every request that would allocate GPU memory or schedule GPU work is
//! checked against [`BUDGET`] first, and refused with a [`Rejection`] before
//! anything is allocated, compiled or encoded. Compiled candidates go through
//! a [`GenerationSlot`], so a slow, stale result can never replace a newer one.

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

/// The bounds every specimen enforces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    /// Largest width or height of a pass texture, in device pixels. Matches
    /// the vendored renderer's `LIMITS.max_texture_dimension`.
    pub max_texture_dimension: u32,
    /// Largest single pass texture, in bytes (BGRA8).
    pub max_texture_bytes: u64,
    /// Most particles one field may simulate.
    pub max_particles: u32,
    /// Most fixed simulation steps encoded in one frame.
    pub max_steps_per_frame: u32,
    /// Largest recipe document accepted for parsing, in bytes.
    pub max_recipe_bytes: usize,
    /// Most layers in one recipe.
    pub max_recipe_layers: usize,
    /// Most shape nodes in one recipe, across all layers.
    pub max_recipe_nodes: usize,
    /// Deepest shape tree in one recipe.
    pub max_recipe_depth: usize,
    /// Most interpreter operations one recipe may lower to.
    pub max_recipe_ops: usize,
    /// Largest blur or shadow sigma, in points.
    pub max_blur: u32,
}

/// The budget the Design Lab enforces.
pub const BUDGET: Budget = Budget {
    max_texture_dimension: 4096,
    max_texture_bytes: 64 * 1024 * 1024,
    max_particles: 65_536,
    max_steps_per_frame: 480,
    max_recipe_bytes: 64 * 1024,
    max_recipe_layers: 16,
    max_recipe_nodes: 48,
    max_recipe_depth: 8,
    max_recipe_ops: 64,
    max_blur: 64,
};

/// Why a request was refused before any GPU work.
#[derive(Clone, Debug, PartialEq)]
pub enum Rejection {
    /// A texture side exceeds [`Budget::max_texture_dimension`] or is empty.
    TextureDimensions { width: u32, height: u32 },
    /// A texture exceeds [`Budget::max_texture_bytes`].
    TextureBytes { bytes: u64 },
    /// More particles than [`Budget::max_particles`].
    ParticleCount { requested: u32 },
    /// More simulation steps than [`Budget::max_steps_per_frame`].
    SimulationSteps { requested: u32 },
    /// A recipe document larger than [`Budget::max_recipe_bytes`].
    RecipeBytes { bytes: usize },
    /// More layers than [`Budget::max_recipe_layers`].
    RecipeLayers { layers: usize },
    /// More shape nodes than [`Budget::max_recipe_nodes`].
    RecipeNodes { nodes: usize },
    /// A shape tree deeper than [`Budget::max_recipe_depth`].
    RecipeDepth { depth: usize },
    /// The recipe lowers to more than [`Budget::max_recipe_ops`] operations.
    RecipeOps { ops: usize },
    /// The recipe names a sample source the trusted registry does not hold.
    UnauthorizedSample { source: String },
    /// The recipe carries a field that would import code (a shader, script,
    /// module or URL). Recipes are data; only the trusted kernel runs.
    CodeImport { field: String },
    /// A numeric parameter is out of range or not finite.
    Parameter { name: &'static str, value: f32 },
    /// The document is not a valid recipe.
    Malformed { message: String },
}

impl fmt::Display for Rejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let b = BUDGET;
        match self {
            Self::TextureDimensions { width, height } => write!(
                f,
                "texture {width}x{height} is empty or exceeds {} px per side",
                b.max_texture_dimension
            ),
            Self::TextureBytes { bytes } => write!(
                f,
                "texture of {bytes} bytes exceeds {} bytes",
                b.max_texture_bytes
            ),
            Self::ParticleCount { requested } => {
                write!(f, "{requested} particles exceeds {}", b.max_particles)
            }
            Self::SimulationSteps { requested } => write!(
                f,
                "{requested} simulation steps exceeds {} per frame",
                b.max_steps_per_frame
            ),
            Self::RecipeBytes { bytes } => write!(
                f,
                "recipe of {bytes} bytes exceeds {} bytes",
                b.max_recipe_bytes
            ),
            Self::RecipeLayers { layers } => write!(
                f,
                "recipe has {layers} layers; at most {} are allowed",
                b.max_recipe_layers
            ),
            Self::RecipeNodes { nodes } => write!(
                f,
                "recipe has {nodes} shape nodes; at most {} are allowed",
                b.max_recipe_nodes
            ),
            Self::RecipeDepth { depth } => write!(
                f,
                "recipe shape tree is {depth} deep; at most {} is allowed",
                b.max_recipe_depth
            ),
            Self::RecipeOps { ops } => write!(
                f,
                "recipe lowers to {ops} operations; at most {} are allowed",
                b.max_recipe_ops
            ),
            Self::UnauthorizedSample { source } => {
                write!(f, "sample source {source:?} is not in the trusted registry")
            }
            Self::CodeImport { field } => write!(
                f,
                "field {field:?} would import code; recipes are data for the trusted kernel"
            ),
            Self::Parameter { name, value } => {
                write!(f, "parameter {name} = {value} is out of range")
            }
            Self::Malformed { message } => write!(f, "not a valid recipe: {message}"),
        }
    }
}

impl std::error::Error for Rejection {}

/// Checks a BGRA8 texture request against the budget.
pub fn check_texture(width: u32, height: u32) -> Result<(), Rejection> {
    if width == 0
        || height == 0
        || width > BUDGET.max_texture_dimension
        || height > BUDGET.max_texture_dimension
    {
        return Err(Rejection::TextureDimensions { width, height });
    }
    let bytes = width as u64 * height as u64 * 4;
    if bytes > BUDGET.max_texture_bytes {
        return Err(Rejection::TextureBytes { bytes });
    }
    Ok(())
}

/// Checks a particle count against the budget.
pub fn check_particles(count: u32) -> Result<(), Rejection> {
    if count == 0 || count > BUDGET.max_particles {
        return Err(Rejection::ParticleCount { requested: count });
    }
    Ok(())
}

/// Checks a number of simulation steps for one frame against the budget.
pub fn check_steps(steps: u32) -> Result<(), Rejection> {
    if steps > BUDGET.max_steps_per_frame {
        return Err(Rejection::SimulationSteps { requested: steps });
    }
    Ok(())
}

/// Identifies one compile request. Tickets are issued in increasing order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Ticket(pub u64);

/// A compiled result was offered after a newer request was issued.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stale {
    pub offered: Ticket,
    pub newest: Ticket,
}

impl fmt::Display for Stale {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "candidate {} is stale; candidate {} is newer",
            self.offered.0, self.newest.0
        )
    }
}

impl std::error::Error for Stale {}

/// The installed generation of something compiled in the background.
///
/// [`GenerationSlot::begin`] issues a ticket for each new candidate;
/// [`GenerationSlot::offer`] installs a result only if its ticket is the
/// newest one issued. A result whose request has been superseded is refused,
/// so a slow compile can never replace a newer candidate or the installed one.
pub struct GenerationSlot<T> {
    state: Mutex<SlotState<T>>,
}

struct SlotState<T> {
    issued: u64,
    installed: u64,
    value: Option<Arc<T>>,
}

impl<T> Default for GenerationSlot<T> {
    fn default() -> Self {
        Self {
            state: Mutex::new(SlotState {
                issued: 0,
                installed: 0,
                value: None,
            }),
        }
    }
}

impl<T> GenerationSlot<T> {
    /// Issues the ticket for a new candidate.
    pub fn begin(&self) -> Ticket {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.issued += 1;
        Ticket(state.issued)
    }

    /// Installs `value` if `ticket` is the newest candidate issued.
    pub fn offer(&self, ticket: Ticket, value: T) -> Result<Arc<T>, Stale> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if ticket.0 != state.issued || ticket.0 <= state.installed {
            return Err(Stale {
                offered: ticket,
                newest: Ticket(state.issued),
            });
        }
        let value = Arc::new(value);
        state.installed = ticket.0;
        state.value = Some(value.clone());
        Ok(value)
    }

    /// The installed value and its generation.
    pub fn installed(&self) -> Option<(Ticket, Arc<T>)> {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state
            .value
            .clone()
            .map(|value| (Ticket(state.installed), value))
    }

    /// The newest ticket issued, installed or not.
    pub fn newest(&self) -> Ticket {
        Ticket(
            self.state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .issued,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_and_superseded_candidates_never_install() {
        let slot = GenerationSlot::default();
        let first = slot.begin();
        let second = slot.begin();
        assert_eq!(slot.offer(second, "second").map(|v| *v), Ok("second"));
        assert_eq!(
            slot.offer(first, "first"),
            Err(Stale {
                offered: first,
                newest: second
            })
        );
        let third = slot.begin();
        let fourth = slot.begin();
        assert!(slot.offer(third, "third").is_err());
        assert_eq!(
            slot.installed().map(|(t, v)| (t, *v)),
            Some((second, "second"))
        );
        assert_eq!(slot.offer(fourth, "fourth").map(|v| *v), Ok("fourth"));
        assert!(slot.offer(fourth, "again").is_err());
    }

    #[test]
    fn texture_and_particle_bounds() {
        assert!(check_texture(4096, 4096).is_ok());
        assert_eq!(
            check_texture(4097, 16),
            Err(Rejection::TextureDimensions {
                width: 4097,
                height: 16
            })
        );
        assert_eq!(
            check_texture(0, 16),
            Err(Rejection::TextureDimensions {
                width: 0,
                height: 16
            })
        );
        assert!(check_particles(BUDGET.max_particles).is_ok());
        assert!(check_particles(BUDGET.max_particles + 1).is_err());
        assert!(check_steps(BUDGET.max_steps_per_frame + 1).is_err());
    }
}

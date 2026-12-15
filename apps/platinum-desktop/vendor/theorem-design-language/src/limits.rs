//! Bounds that keep every recipe finite before any expensive work starts.
//! The renderer-side GPU budgets (texture bytes, particles, samples) live with
//! the host renderer; these bound the program itself.

use serde::{Deserialize, Serialize};

use crate::error::{DesignError, DesignResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    pub max_nodes: usize,
    pub max_params_per_node: usize,
    pub max_expr_depth: usize,
    pub max_expr_terms: usize,
    pub max_text_len: usize,
    pub max_patterns: usize,
    pub max_steps: usize,
    pub max_bundle_bytes: usize,
    pub max_unsupported_entries: usize,
    /// Upper bound accepted for particle counts requested by a recipe.
    pub max_particles: usize,
    /// Upper bound accepted for iteration/sample counts requested by a recipe.
    pub max_iterations: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_nodes: 512,
            max_params_per_node: 32,
            max_expr_depth: 16,
            max_expr_terms: 256,
            max_text_len: 4096,
            max_patterns: 64,
            max_steps: 1024,
            max_bundle_bytes: 1024 * 1024,
            max_unsupported_entries: 256,
            max_particles: 20_000,
            max_iterations: 64,
        }
    }
}

impl Limits {
    pub fn check(&self, what: &'static str, actual: usize, limit: usize) -> DesignResult<()> {
        if actual > limit {
            Err(DesignError::Limit {
                what,
                actual,
                limit,
            })
        } else {
            Ok(())
        }
    }
}

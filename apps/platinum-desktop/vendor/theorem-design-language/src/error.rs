//! Typed refusals. Every error names the offending path so an editor or agent
//! can fix its own candidate; none of them screens authored content.

use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Error)]
pub enum DesignError {
    #[error("invalid color `{0}`")]
    InvalidColor(String),
    #[error("unknown operator `{name}@{version}` at node `{node}`")]
    UnknownOperator {
        node: String,
        name: String,
        version: u32,
    },
    #[error("node `{node}` parameter `{param}`: {reason}")]
    InvalidParam {
        node: String,
        param: String,
        reason: String,
    },
    #[error("node `{node}` parameter `{param}` expected {expected}, found {found}")]
    TypeMismatch {
        node: String,
        param: String,
        expected: String,
        found: String,
    },
    #[error("node `{node}` parameter `{param}` expected unit {expected}, found {found}")]
    UnitMismatch {
        node: String,
        param: String,
        expected: String,
        found: String,
    },
    #[error("non-finite value at {0}")]
    NonFinite(String),
    #[error("reference to missing node `{target}` from `{from}`")]
    MissingNode { from: String, target: String },
    #[error(
        "cycle through nodes {0:?} is not permitted (only temporal.previous may close a cycle)"
    )]
    Cycle(Vec<String>),
    #[error("limit exceeded: {what} = {actual} > {limit}")]
    Limit {
        what: &'static str,
        actual: usize,
        limit: usize,
    },
    #[error("expression at {path}: {reason}")]
    Expression { path: String, reason: String },
    #[error("role binding `{role}`.{slot} references node `{node}` producing {found}, expected {expected}")]
    RoleBinding {
        role: String,
        slot: String,
        node: String,
        expected: String,
        found: String,
    },
    #[error("schema `{found}` is not supported (expected {expected})")]
    Schema { expected: String, found: String },
    #[error("content hash mismatch: declared {declared}, computed {computed}")]
    HashMismatch { declared: String, computed: String },
    #[error("missing capability `{0}`")]
    MissingCapability(String),
    #[error("pattern `{pattern}` step {step}: {reason}")]
    PatternStep {
        pattern: String,
        step: usize,
        reason: String,
    },
    #[error("parse error: {0}")]
    Parse(String),
}

pub type DesignResult<T> = Result<T, DesignError>;

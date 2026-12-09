//! Typed, pure, bounded scalar expressions.
//!
//! V1 vocabulary: constants, context variables, other nodes' scalar outputs,
//! arithmetic, clamp/lerp and seeded value noise. Depth and term counts are
//! bounded statically; evaluation is deterministic for fixed inputs.

use serde::{Deserialize, Serialize};

use crate::canonical::u64_string;
use crate::error::{DesignError, DesignResult};
use crate::limits::Limits;

/// Context variables an expression may read. Time is deliberately absent:
/// recipe identity is pure; animation state enters only through motion nodes.
pub const CONTEXT_VARS: &[&str] = &[
    "width", "height", "min_side", "max_side", "density", "scale",
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Expr {
    Const {
        value: f64,
    },
    Var {
        name: String,
    },
    Port {
        node: String,
    },
    Add {
        a: Box<Expr>,
        b: Box<Expr>,
    },
    Sub {
        a: Box<Expr>,
        b: Box<Expr>,
    },
    Mul {
        a: Box<Expr>,
        b: Box<Expr>,
    },
    Div {
        a: Box<Expr>,
        b: Box<Expr>,
    },
    Min {
        a: Box<Expr>,
        b: Box<Expr>,
    },
    Max {
        a: Box<Expr>,
        b: Box<Expr>,
    },
    Clamp {
        x: Box<Expr>,
        lo: Box<Expr>,
        hi: Box<Expr>,
    },
    Lerp {
        a: Box<Expr>,
        b: Box<Expr>,
        t: Box<Expr>,
    },
    Noise {
        #[serde(with = "u64_string")]
        seed: u64,
        x: Box<Expr>,
    },
}

/// Values available while evaluating an expression.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EvalContext {
    pub width: f64,
    pub height: f64,
    pub density: f64,
    pub scale: f64,
}

impl Default for EvalContext {
    fn default() -> Self {
        Self {
            width: 320.0,
            height: 48.0,
            density: 1.0,
            scale: 1.0,
        }
    }
}

impl EvalContext {
    pub fn var(&self, name: &str) -> Option<f64> {
        Some(match name {
            "width" => self.width,
            "height" => self.height,
            "min_side" => self.width.min(self.height),
            "max_side" => self.width.max(self.height),
            "density" => self.density,
            "scale" => self.scale,
            _ => return None,
        })
    }
}

impl Expr {
    pub fn constant(value: f64) -> Self {
        Expr::Const { value }
    }

    fn children(&self) -> Vec<&Expr> {
        match self {
            Expr::Const { .. } | Expr::Var { .. } | Expr::Port { .. } => vec![],
            Expr::Add { a, b }
            | Expr::Sub { a, b }
            | Expr::Mul { a, b }
            | Expr::Div { a, b }
            | Expr::Min { a, b }
            | Expr::Max { a, b } => vec![a, b],
            Expr::Clamp { x, lo, hi } => vec![x, lo, hi],
            Expr::Lerp { a, b, t } => vec![a, b, t],
            Expr::Noise { x, .. } => vec![x],
        }
    }

    /// Node ids this expression reads through `Port`.
    pub fn ports(&self, out: &mut Vec<String>) {
        if let Expr::Port { node } = self {
            out.push(node.clone());
        }
        for c in self.children() {
            c.ports(out);
        }
    }

    /// Static validation: depth, term count, finite constants, known variables.
    pub fn validate(&self, path: &str, limits: &Limits) -> DesignResult<()> {
        let mut terms = 0usize;
        self.validate_inner(path, 1, limits, &mut terms)
    }

    fn validate_inner(
        &self,
        path: &str,
        depth: usize,
        limits: &Limits,
        terms: &mut usize,
    ) -> DesignResult<()> {
        *terms += 1;
        limits.check("expression depth", depth, limits.max_expr_depth)?;
        limits.check("expression terms", *terms, limits.max_expr_terms)?;
        match self {
            Expr::Const { value } if !value.is_finite() => {
                return Err(DesignError::NonFinite(format!("{path} constant")))
            }
            Expr::Var { name } if !CONTEXT_VARS.contains(&name.as_str()) => {
                return Err(DesignError::Expression {
                    path: path.into(),
                    reason: format!(
                        "unknown context variable `{name}` (allowed: {CONTEXT_VARS:?})"
                    ),
                })
            }
            _ => {}
        }
        for c in self.children() {
            c.validate_inner(path, depth + 1, limits, terms)?;
        }
        Ok(())
    }

    /// Evaluate with `port` resolving other nodes' scalar outputs.
    pub fn eval(
        &self,
        ctx: &EvalContext,
        port: &dyn Fn(&str) -> Option<f64>,
        path: &str,
    ) -> DesignResult<f64> {
        let e = |x: &Expr| x.eval(ctx, port, path);
        let v = match self {
            Expr::Const { value } => *value,
            Expr::Var { name } => ctx.var(name).ok_or_else(|| DesignError::Expression {
                path: path.into(),
                reason: format!("unknown variable `{name}`"),
            })?,
            Expr::Port { node } => port(node).ok_or_else(|| DesignError::Expression {
                path: path.into(),
                reason: format!("port `{node}` is not a scalar output"),
            })?,
            Expr::Add { a, b } => e(a)? + e(b)?,
            Expr::Sub { a, b } => e(a)? - e(b)?,
            Expr::Mul { a, b } => e(a)? * e(b)?,
            Expr::Div { a, b } => {
                let d = e(b)?;
                if d.abs() < 1e-12 {
                    return Err(DesignError::Expression {
                        path: path.into(),
                        reason: "division by zero".into(),
                    });
                }
                e(a)? / d
            }
            Expr::Min { a, b } => e(a)?.min(e(b)?),
            Expr::Max { a, b } => e(a)?.max(e(b)?),
            Expr::Clamp { x, lo, hi } => {
                let (lo, hi) = (e(lo)?, e(hi)?);
                e(x)?.clamp(lo.min(hi), hi.max(lo))
            }
            Expr::Lerp { a, b, t } => {
                let (a, b, t) = (e(a)?, e(b)?, e(t)?);
                a + (b - a) * t
            }
            Expr::Noise { seed, x } => value_noise(*seed, e(x)?),
        };
        if v.is_finite() {
            Ok(v)
        } else {
            Err(DesignError::NonFinite(path.into()))
        }
    }
}

/// SplitMix64: a small, well-distributed, deterministic mixer.
pub fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = x;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Uniform value in `[0, 1)` for an integer lattice point.
pub fn hash01(seed: u64, i: i64) -> f64 {
    (splitmix64(seed ^ splitmix64(i as u64)) >> 11) as f64 / (1u64 << 53) as f64
}

/// 1D value noise in `[0, 1)`, smoothstep-interpolated, deterministic in `seed`.
pub fn value_noise(seed: u64, x: f64) -> f64 {
    let i = x.floor();
    let f = x - i;
    let (a, b) = (hash01(seed, i as i64), hash01(seed, i as i64 + 1));
    let t = f * f * (3.0 - 2.0 * f);
    a + (b - a) * t
}

/// 2D lattice hash for grain textures.
pub fn hash2(seed: u64, x: i64, y: i64) -> f64 {
    hash01(seed ^ splitmix64(y as u64).rotate_left(17), x)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_ports(_: &str) -> Option<f64> {
        None
    }

    #[test]
    fn evaluates_relative_corner_expression() {
        // radius = min(16, min_side * 0.3)
        let e = Expr::Min {
            a: Box::new(Expr::constant(16.0)),
            b: Box::new(Expr::Mul {
                a: Box::new(Expr::Var {
                    name: "min_side".into(),
                }),
                b: Box::new(Expr::constant(0.3)),
            }),
        };
        let ctx = EvalContext {
            width: 200.0,
            height: 40.0,
            ..Default::default()
        };
        assert_eq!(e.eval(&ctx, &no_ports, "t").unwrap(), 12.0);
    }

    #[test]
    fn rejects_deep_and_unknown() {
        let mut e = Expr::constant(1.0);
        for _ in 0..20 {
            e = Expr::Add {
                a: Box::new(e),
                b: Box::new(Expr::constant(1.0)),
            };
        }
        assert!(matches!(
            e.validate("x", &Limits::default()),
            Err(DesignError::Limit { .. })
        ));
        let v = Expr::Var {
            name: "time".into(),
        };
        assert!(v.validate("x", &Limits::default()).is_err());
    }

    #[test]
    fn noise_is_deterministic_and_bounded() {
        for i in 0..200 {
            let x = i as f64 * 0.37;
            let a = value_noise(42, x);
            assert_eq!(a, value_noise(42, x));
            assert!((0.0..1.0).contains(&a));
        }
        assert_ne!(value_noise(1, 0.5), value_noise(2, 0.5));
    }

    #[test]
    fn division_by_zero_is_refused() {
        let e = Expr::Div {
            a: Box::new(Expr::constant(1.0)),
            b: Box::new(Expr::constant(0.0)),
        };
        assert!(e.eval(&EvalContext::default(), &no_ports, "d").is_err());
    }
}

//! Materials and elevation (DL-006).
//!
//! A material is resolved independently of shape and color role. Elevation
//! derives a contact shadow, an ambient shadow and an edge light from height
//! and lighting parameters; evaluation is deterministic. Elevation is never
//! inherited: nested content stays flat unless a role binds an elevation.

use serde::{Deserialize, Serialize};

use crate::error::{DesignError, DesignResult};
use crate::palette::ColorRole;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Material {
    /// Opaque fill with a semantic color role.
    Pigment { role: ColorRole },
    /// Opaque fill with deterministic grain.
    Paper {
        role: ColorRole,
        grain: f64,
        #[serde(with = "crate::canonical::u64_string")]
        seed: u64,
    },
    /// Vertical two-stop gradient between roles.
    Gradient { from: ColorRole, to: ColorRole },
    /// Translucent tint over whatever is behind; no backdrop sampling.
    Frost { role: ColorRole, opacity: f64 },
    /// Backdrop-aware refractive glass. Requires the `backdrop` capability and
    /// names its fallback material.
    Glass {
        tint: ColorRole,
        tint_opacity: f64,
        blur: f64,
        refraction: f64,
        edge_light: f64,
    },
}

impl Material {
    pub fn kind_name(&self) -> &'static str {
        match self {
            Material::Pigment { .. } => "pigment",
            Material::Paper { .. } => "paper",
            Material::Gradient { .. } => "gradient",
            Material::Frost { .. } => "frost",
            Material::Glass { .. } => "glass",
        }
    }

    pub fn validate(&self) -> DesignResult<()> {
        let range = |name: &str, v: f64, lo: f64, hi: f64| {
            if !v.is_finite() {
                return Err(DesignError::NonFinite(format!("material.{name}")));
            }
            if (lo..=hi).contains(&v) {
                Ok(())
            } else {
                Err(DesignError::InvalidParam {
                    node: self.kind_name().into(),
                    param: name.into(),
                    reason: format!("{v} outside {lo}..={hi}"),
                })
            }
        };
        match self {
            Material::Pigment { .. } | Material::Gradient { .. } => Ok(()),
            Material::Paper { grain, .. } => range("grain", *grain, 0.0, 1.0),
            Material::Frost { opacity, .. } => range("opacity", *opacity, 0.0, 1.0),
            Material::Glass {
                tint_opacity,
                blur,
                refraction,
                edge_light,
                ..
            } => {
                range("tint_opacity", *tint_opacity, 0.0, 1.0)?;
                range("blur", *blur, 0.0, 64.0)?;
                range("refraction", *refraction, 0.0, 32.0)?;
                range("edge_light", *edge_light, 0.0, 1.0)
            }
        }
    }

    /// Capability the renderer must provide to realize this material.
    pub fn required_capability(&self) -> Option<&'static str> {
        match self {
            Material::Glass { .. } => Some("backdrop"),
            _ => None,
        }
    }

    /// Named fallback used when the capability is unavailable, reduced
    /// transparency is on, or a resource limit is hit (GPU-006).
    pub fn fallback(&self) -> Material {
        match self {
            Material::Glass { tint, .. } => Material::Frost {
                role: *tint,
                opacity: 0.94,
            },
            Material::Frost { role, .. } => Material::Pigment { role: *role },
            other => other.clone(),
        }
    }

    /// Projection under reduced transparency: every translucent material
    /// becomes opaque pigment.
    pub fn reduced_transparency(&self) -> Material {
        match self {
            Material::Glass { tint, .. } => Material::Pigment { role: *tint },
            Material::Frost { role, .. } => Material::Pigment { role: *role },
            other => other.clone(),
        }
    }

    /// The color role whose value forms the material's base fill.
    pub fn base_role(&self) -> ColorRole {
        match self {
            Material::Pigment { role }
            | Material::Paper { role, .. }
            | Material::Frost { role, .. } => *role,
            Material::Gradient { from, .. } => *from,
            Material::Glass { tint, .. } => *tint,
        }
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default,
)]
#[serde(rename_all = "snake_case")]
pub enum ElevationLevel {
    #[default]
    Ground,
    Recessed,
    Raised,
    Floating,
    Overlay,
}

impl ElevationLevel {
    /// Nominal height in logical pixels.
    pub fn height(self) -> f64 {
        match self {
            ElevationLevel::Ground => 0.0,
            ElevationLevel::Recessed => -1.0,
            ElevationLevel::Raised => 2.0,
            ElevationLevel::Floating => 8.0,
            ElevationLevel::Overlay => 16.0,
        }
    }
}

/// Global lighting used to derive shadows and edge light.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Lighting {
    /// Light direction in degrees; 90 means light from above (shadow falls down).
    pub angle: f64,
    /// Shadow strength multiplier `0..=2`.
    pub intensity: f64,
    /// Blur multiplier `0.25..=4`.
    pub softness: f64,
}

impl Default for Lighting {
    fn default() -> Self {
        Self {
            angle: 90.0,
            intensity: 1.0,
            softness: 1.0,
        }
    }
}

impl Lighting {
    pub fn validate(&self) -> DesignResult<()> {
        for (name, v, lo, hi) in [
            ("angle", self.angle, -360.0, 360.0),
            ("intensity", self.intensity, 0.0, 2.0),
            ("softness", self.softness, 0.25, 4.0),
        ] {
            if !v.is_finite() {
                return Err(DesignError::NonFinite(format!("lighting.{name}")));
            }
            if !(lo..=hi).contains(&v) {
                return Err(DesignError::InvalidParam {
                    node: "lighting".into(),
                    param: name.into(),
                    reason: format!("{v} outside {lo}..={hi}"),
                });
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Shadow {
    pub offset_x: f64,
    pub offset_y: f64,
    pub blur: f64,
    pub spread: f64,
    /// Black at this opacity (multiplied by the scheme factor at projection).
    pub opacity: f64,
    pub inset: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedElevation {
    pub level: ElevationLevel,
    /// Explicit height override in logical pixels.
    pub height: f64,
    pub contact: Option<Shadow>,
    pub ambient: Option<Shadow>,
    /// Top-edge highlight opacity `0..=1` (0 when flat).
    pub edge_light: f64,
}

/// Derive shadows from height and lighting. Height overrides the level's
/// nominal height when given.
pub fn resolve_elevation(
    level: ElevationLevel,
    height: Option<f64>,
    lighting: &Lighting,
) -> DesignResult<ResolvedElevation> {
    lighting.validate()?;
    let h = height.unwrap_or(level.height());
    if !h.is_finite() || !(-8.0..=64.0).contains(&h) {
        return Err(DesignError::InvalidParam {
            node: "elevation".into(),
            param: "height".into(),
            reason: format!("{h} outside -8..=64"),
        });
    }
    let (dx, dy) = {
        let a = lighting.angle.to_radians();
        (-a.cos(), a.sin())
    };
    if h == 0.0 {
        return Ok(ResolvedElevation {
            level,
            height: h,
            contact: None,
            ambient: None,
            edge_light: 0.0,
        });
    }
    if h < 0.0 {
        let depth = -h;
        return Ok(ResolvedElevation {
            level,
            height: h,
            contact: Some(Shadow {
                offset_x: dx * depth * 0.5,
                offset_y: dy * depth * 0.5,
                blur: depth * 2.0 * lighting.softness,
                spread: 0.0,
                opacity: (0.10 * lighting.intensity).min(1.0),
                inset: true,
            }),
            ambient: None,
            edge_light: 0.0,
        });
    }
    let contact = Shadow {
        offset_x: dx * (h * 0.15).min(2.0),
        offset_y: dy * (h * 0.25).clamp(0.5, 3.0),
        blur: (h * 0.5 + 1.0) * lighting.softness,
        spread: 0.0,
        opacity: (0.16 * lighting.intensity / (1.0 + h * 0.05)).min(1.0),
        inset: false,
    };
    let ambient = Shadow {
        offset_x: dx * h * 0.25,
        offset_y: dy * h * 0.6,
        blur: h * 2.5 * lighting.softness,
        spread: -h * 0.2,
        opacity: (0.06 * lighting.intensity * (1.0 + h * 0.03)).min(1.0),
        inset: false,
    };
    Ok(ResolvedElevation {
        level,
        height: h,
        contact: Some(contact),
        ambient: Some(ambient),
        edge_light: (0.08 + h * 0.01).min(0.3) * lighting.intensity.min(1.0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ground_is_flat_and_height_orders_shadows() {
        let l = Lighting::default();
        let ground = resolve_elevation(ElevationLevel::Ground, None, &l).unwrap();
        assert!(ground.contact.is_none() && ground.ambient.is_none());
        let raised = resolve_elevation(ElevationLevel::Raised, None, &l).unwrap();
        let floating = resolve_elevation(ElevationLevel::Floating, None, &l).unwrap();
        assert!(floating.ambient.unwrap().blur > raised.ambient.unwrap().blur);
        assert!(floating.ambient.unwrap().offset_y > raised.ambient.unwrap().offset_y);
        assert!(raised.contact.unwrap().offset_y > 0.0);
    }

    #[test]
    fn lighting_direction_moves_shadows() {
        let left = Lighting {
            angle: 45.0,
            ..Default::default()
        };
        let r = resolve_elevation(ElevationLevel::Floating, None, &left).unwrap();
        assert!(r.ambient.unwrap().offset_x < 0.0);
    }

    #[test]
    fn glass_falls_back_and_reduced_transparency_is_opaque() {
        let g = Material::Glass {
            tint: ColorRole::Panel,
            tint_opacity: 0.3,
            blur: 12.0,
            refraction: 6.0,
            edge_light: 0.4,
        };
        assert_eq!(g.required_capability(), Some("backdrop"));
        assert!(matches!(g.fallback(), Material::Frost { .. }));
        assert!(matches!(
            g.reduced_transparency(),
            Material::Pigment {
                role: ColorRole::Panel
            }
        ));
        assert!(Material::Frost {
            role: ColorRole::Panel,
            opacity: 1.5
        }
        .validate()
        .is_err());
    }
}

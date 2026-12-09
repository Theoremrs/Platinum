//! Interruptible springs and direct manipulation (DL-007).
//!
//! A spring carries position, velocity and target. Retargeting keeps position
//! and velocity, so an interrupted or reversed animation never jumps. Dragging
//! keeps the grip offset between pointer and element constant; release hands
//! the pointer velocity to the spring. Reduced motion projects to an immediate
//! settle that keeps controls usable.

use serde::{Deserialize, Serialize};

use crate::error::{DesignError, DesignResult};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SpringSpec {
    pub stiffness: f64,
    pub damping: f64,
    pub mass: f64,
}

impl Default for SpringSpec {
    fn default() -> Self {
        // Critically damped for unit mass at stiffness 400: 2 * sqrt(400) = 40.
        Self {
            stiffness: 400.0,
            damping: 40.0,
            mass: 1.0,
        }
    }
}

impl SpringSpec {
    pub fn validate(&self) -> DesignResult<()> {
        for (name, v, lo, hi) in [
            ("stiffness", self.stiffness, 1.0, 5000.0),
            ("damping", self.damping, 0.0, 500.0),
            ("mass", self.mass, 0.05, 50.0),
        ] {
            if !v.is_finite() {
                return Err(DesignError::NonFinite(format!("spring.{name}")));
            }
            if !(lo..=hi).contains(&v) {
                return Err(DesignError::InvalidParam {
                    node: "spring".into(),
                    param: name.into(),
                    reason: format!("{v} outside {lo}..={hi}"),
                });
            }
        }
        Ok(())
    }

    pub fn damping_ratio(&self) -> f64 {
        self.damping / (2.0 * (self.stiffness * self.mass).sqrt())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum MotionPreference {
    Full,
    Reduced,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Spring {
    pub spec: SpringSpec,
    pub position: f64,
    pub velocity: f64,
    pub target: f64,
}

impl Spring {
    pub fn new(spec: SpringSpec, position: f64) -> Self {
        Self {
            spec,
            position,
            velocity: 0.0,
            target: position,
        }
    }

    /// Change the target without touching position or velocity.
    pub fn retarget(&mut self, target: f64) {
        self.target = target;
    }

    /// Advance by `dt` seconds with fixed sub-steps (semi-implicit Euler).
    pub fn step(&mut self, dt: f64, preference: MotionPreference) {
        if preference == MotionPreference::Reduced {
            self.position = self.target;
            self.velocity = 0.0;
            return;
        }
        let dt = dt.clamp(0.0, 0.1);
        let sub = (dt / (1.0 / 960.0)).ceil().max(1.0) as usize;
        let h = dt / sub as f64;
        for _ in 0..sub {
            let force = -self.spec.stiffness * (self.position - self.target)
                - self.spec.damping * self.velocity;
            self.velocity += force / self.spec.mass * h;
            self.position += self.velocity * h;
        }
    }

    pub fn is_settled(&self) -> bool {
        (self.position - self.target).abs() < 0.01 && self.velocity.abs() < 0.01
    }
}

/// Direct manipulation with a stable grip.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Drag {
    pub grip_offset: f64,
    last_pointer: f64,
    last_time: f64,
    pub velocity: f64,
}

impl Drag {
    /// Start a drag: remembers where on the element the pointer grabbed it.
    pub fn begin(element_position: f64, pointer: f64, time: f64) -> Self {
        Self {
            grip_offset: pointer - element_position,
            last_pointer: pointer,
            last_time: time,
            velocity: 0.0,
        }
    }

    /// Element position for a pointer position; the grip offset never changes.
    pub fn update(&mut self, pointer: f64, time: f64) -> f64 {
        let dt = time - self.last_time;
        if dt > 1e-6 {
            let v = (pointer - self.last_pointer) / dt;
            // Exponential smoothing of release velocity.
            self.velocity = self.velocity * 0.6 + v * 0.4;
        }
        self.last_pointer = pointer;
        self.last_time = time;
        pointer - self.grip_offset
    }

    /// Hand off to a spring at the current element position with the drag velocity.
    pub fn release(&self, spring: &mut Spring, element_position: f64, target: f64) {
        spring.position = element_position;
        spring.velocity = self.velocity;
        spring.target = target;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn critically_damped_spring_settles_without_overshoot() {
        let mut s = Spring::new(SpringSpec::default(), 0.0);
        s.retarget(100.0);
        let mut max: f64 = 0.0;
        for _ in 0..120 {
            s.step(1.0 / 60.0, MotionPreference::Full);
            max = max.max(s.position);
        }
        assert!(s.is_settled());
        assert!(max <= 100.0 + 1e-6);
    }

    #[test]
    fn reversal_is_continuous() {
        let mut s = Spring::new(SpringSpec::default(), 0.0);
        s.retarget(100.0);
        for _ in 0..6 {
            s.step(1.0 / 60.0, MotionPreference::Full);
        }
        let before = s.position;
        s.retarget(0.0);
        assert_eq!(s.position, before);
        s.step(1.0 / 120.0, MotionPreference::Full);
        assert!((s.position - before).abs() < 5.0);
    }

    #[test]
    fn grip_stays_stable() {
        let mut d = Drag::begin(40.0, 55.0, 0.0);
        for i in 1..30 {
            let pointer = 55.0 + i as f64 * 3.0;
            let pos = d.update(pointer, i as f64 / 60.0);
            assert_eq!(pointer - pos, 15.0);
        }
        assert!(d.velocity > 0.0);
    }

    #[test]
    fn reduced_motion_settles_immediately() {
        let mut s = Spring::new(SpringSpec::default(), 0.0);
        s.retarget(50.0);
        s.step(1.0 / 60.0, MotionPreference::Reduced);
        assert!(s.is_settled() && s.position == 50.0);
    }
}

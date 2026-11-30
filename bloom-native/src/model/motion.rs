//! Spring integrator shared by every reveal, hover, and width change.
//!
//! Constants mirror the Framer Motion spring in
//! `bloom/src/quota/QuotaPanel.tsx:1600` (`stiffness 620, damping 46,
//! mass 0.6`) so the native motion matches the shipping UI.

use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpringConfig {
    pub stiffness: f32,
    pub damping: f32,
    pub mass: f32,
}

/// The panel spring verified in QuotaPanel.tsx:1600.
pub const PANEL: SpringConfig = SpringConfig {
    stiffness: 620.0,
    damping: 46.0,
    mass: 0.6,
};

/// Vertical reveal of the pill from the top edge.
pub const PILL_Y: SpringConfig = SpringConfig {
    stiffness: 520.0,
    damping: 42.0,
    mass: 0.6,
};

/// Horizontal width change when the hover target widens the housing.
pub const WIDTH: SpringConfig = SpringConfig {
    stiffness: 480.0,
    damping: 40.0,
    mass: 0.6,
};

/// Media artwork scale.
pub const MEDIA: SpringConfig = SpringConfig {
    stiffness: 380.0,
    damping: 34.0,
    mass: 0.5,
};

/// Quota ring sweep.
pub const RING: SpringConfig = SpringConfig {
    stiffness: 300.0,
    damping: 26.0,
    mass: 0.4,
};

/// A suspended machine can deliver a multi-second delta. Clamping it keeps a
/// single integrator step from launching the value off screen.
pub const MAX_STEP: Duration = Duration::from_millis(32);

const SETTLE_EPSILON: f32 = 0.5;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spring {
    pub value: f32,
    target: f32,
    velocity: f32,
    stiffness: f32,
    damping: f32,
    mass: f32,
}

impl Spring {
    pub fn new(value: f32, stiffness: f32, damping: f32) -> Self {
        Self {
            value,
            target: value,
            velocity: 0.0,
            stiffness,
            damping,
            mass: 1.0,
        }
    }

    pub fn with_config(value: f32, config: SpringConfig) -> Self {
        Self {
            value,
            target: value,
            velocity: 0.0,
            stiffness: config.stiffness,
            damping: config.damping,
            mass: config.mass,
        }
    }

    pub fn set_target(&mut self, target: f32) {
        self.target = target;
    }

    pub fn target(&self) -> f32 {
        self.target
    }

    pub fn velocity(&self) -> f32 {
        self.velocity
    }

    /// Closed-form damped-spring step, exact for any dt. The clamp still caps a
    /// suspended-laptop delta at one 32 ms frame.
    pub fn step(&mut self, dt: Duration) -> f32 {
        let dt = dt.min(MAX_STEP).as_secs_f32();
        if dt <= 0.0 {
            return self.value;
        }
        let (displacement, velocity) = self.advance(dt);
        self.value = self.target + displacement;
        self.velocity = velocity;
        self.value
    }

    fn advance(&self, dt: f32) -> (f32, f32) {
        let omega = (self.stiffness / self.mass).max(0.0).sqrt();
        if omega == 0.0 {
            return (0.0, 0.0);
        }
        let x0 = self.value - self.target;
        let v0 = self.velocity;
        let zeta = self.damping / (2.0 * omega * self.mass);

        if zeta < 1.0 {
            let omega_d = omega * (1.0 - zeta * zeta).sqrt();
            let decay = (-zeta * omega * dt).exp();
            let cos = (omega_d * dt).cos();
            let sin = (omega_d * dt).sin();
            let displacement = decay * (x0 * cos + ((v0 + zeta * omega * x0) / omega_d) * sin);
            let velocity =
                decay * (v0 * cos - ((zeta * omega * v0 + omega * omega * x0) / omega_d) * sin);
            (displacement, velocity)
        } else if (zeta - 1.0).abs() < 1e-4 {
            let decay = (-omega * dt).exp();
            let slope = v0 + omega * x0;
            (decay * (x0 + slope * dt), decay * (v0 - omega * slope * dt))
        } else {
            let root = omega * (zeta * zeta - 1.0).sqrt();
            let r1 = -zeta * omega + root;
            let r2 = -zeta * omega - root;
            let c1 = (v0 - r2 * x0) / (r1 - r2);
            let c2 = x0 - c1;
            let e1 = (r1 * dt).exp();
            let e2 = (r2 * dt).exp();
            (c1 * e1 + c2 * e2, c1 * r1 * e1 + c2 * r2 * e2)
        }
    }

    pub fn settled(&self) -> bool {
        (self.target - self.value).abs() < SETTLE_EPSILON && self.velocity.abs() < SETTLE_EPSILON
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spring_settles_without_overshoot_above_one_px() {
        let mut spring = Spring::with_config(0.0, PANEL);
        spring.set_target(400.0);

        let mut peak = f32::MIN;
        let mut frames = 0;
        while !spring.settled() {
            let value = spring.step(Duration::from_millis(16));
            peak = peak.max(value);
            frames += 1;
            assert!(frames < 2_000, "spring never settled: {spring:?}");
        }
        assert!((spring.value - 400.0).abs() < 1.0, "{spring:?}");
        assert!(peak <= 401.0, "overshoot reached {peak} px");

        // A 2,000 ms delta must behave exactly like the 32 ms clamp.
        let mut clamped = Spring::with_config(0.0, PANEL);
        clamped.set_target(400.0);
        let value = clamped.step(Duration::from_millis(2_000));
        assert!(value.is_finite());
        assert!(value <= 401.0);

        let mut one_clamped_step = Spring::with_config(0.0, PANEL);
        one_clamped_step.set_target(400.0);
        one_clamped_step.step(Duration::from_millis(32));
        assert!((value - one_clamped_step.value).abs() < 1e-3);
        assert!((clamped.velocity() - one_clamped_step.velocity()).abs() < 1e-3);
    }

    #[test]
    fn spring_starts_settled_and_zero_dt_is_a_no_op() {
        let mut spring = Spring::new(10.0, PANEL.stiffness, PANEL.damping);
        assert!(spring.settled());
        let before = spring.value;
        assert_eq!(spring.step(Duration::ZERO), before);
    }
}

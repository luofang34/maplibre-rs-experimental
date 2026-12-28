//! How a released pan coasts to rest when the platform has already measured its speed.
//!
//! [`super::PanInertia`] estimates the release speed from the drag it recorded and eases out
//! as GL JS does, which is what a web or `winit` map should feel like. A touch platform reports
//! the release speed itself, and its own maps slow down exponentially, so a map beside them
//! needs that curve. Nothing here reads a clock: a host asks for the offset at the time of the
//! frame it draws, so the path does not depend on the frame rate.

use std::time::Duration;

use cgmath::{InnerSpace, Vector2};

/// A pan left closer than this to where it will stop, in logical pixels, is at rest.
const REST_DISTANCE: f64 = 0.5;

/// A pan coasting to rest from its release velocity, its speed halving every half-life.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanDeceleration {
    velocity: Vector2<f64>,
    time_constant: f64,
}

impl PanDeceleration {
    /// The half-life of a map's pan on iPadOS, measured on Apple's Maps. Scroll views coast
    /// almost three times as long, which carries a map past what the finger pointed at.
    pub const HALF_LIFE: Duration = Duration::from_millis(125);

    /// A pan released at `velocity`, in logical pixels a second. A velocity that is not finite
    /// does not move the map.
    pub fn new(velocity: Vector2<f64>) -> Self {
        Self::with_half_life(velocity, Self::HALF_LIFE)
    }

    /// A pan released at `velocity` whose speed halves every `half_life`; one of zero stops the
    /// pan where it was released.
    pub fn with_half_life(velocity: Vector2<f64>, half_life: Duration) -> Self {
        let finite = velocity.x.is_finite() && velocity.y.is_finite();
        Self {
            velocity: if finite {
                velocity
            } else {
                Vector2::new(0.0, 0.0)
            },
            time_constant: half_life.as_secs_f64() / std::f64::consts::LN_2,
        }
    }

    /// How far the pan has coasted `elapsed` after its release, in logical pixels.
    pub fn offset(&self, elapsed: Duration) -> Vector2<f64> {
        self.velocity * self.time_constant * (1.0 - self.speed_left(elapsed))
    }

    /// How far the pan coasts in all, in logical pixels.
    pub fn reach(&self) -> Vector2<f64> {
        self.velocity * self.time_constant
    }

    /// Whether what is left of the pan `elapsed` after its release is too short to see.
    pub fn at_rest(&self, elapsed: Duration) -> bool {
        self.reach().magnitude() * self.speed_left(elapsed) < REST_DISTANCE
    }

    fn speed_left(&self, elapsed: Duration) -> f64 {
        if self.time_constant > 0.0 {
            (-elapsed.as_secs_f64() / self.time_constant).exp()
        } else {
            0.0
        }
    }
}

#[cfg(test)]
mod tests;

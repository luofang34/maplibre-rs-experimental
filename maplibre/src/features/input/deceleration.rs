//! How a map comes to rest after fingers have left it, when the platform has already measured
//! their speed.
//!
//! [`super::PanInertia`] estimates the release speed from the drag it recorded and eases out
//! as GL JS does, which is what a web or `winit` map should feel like. A touch platform reports
//! the release speed itself, and its own maps slow down exponentially, so a map beside them
//! needs that curve. Nothing here reads a clock: a host asks for the offset at the time of the
//! frame it draws, so the path does not depend on the frame rate.

use std::time::Duration;

use cgmath::{InnerSpace, Vector2};

use super::normalize_angle_deg;

/// A pan left closer than this to where it will stop, in logical pixels, is at rest.
const PAN_REST_PIXELS: f64 = 0.5;

/// A zoom with fewer levels than this to go is at rest: at the edge of a tablet's map they are
/// half a logical pixel.
const ZOOM_REST_LEVELS: f64 = 0.001;

/// A turn with fewer degrees than this to go is at rest, by the same measure.
const BEARING_REST_DEGREES: f64 = 0.04;

/// The least part of the map's scale that a zoom away from the ground leaves, however fast the
/// fingers closed: the fastest of them would leave no scale at all.
const LEAST_SCALE_LEFT: f64 = 0.2;

/// A speed that halves every half-life.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Decay {
    /// Seconds that the release speed would take for the whole way.
    time_constant: f64,
}

impl Decay {
    fn new(half_life: Duration) -> Self {
        Self {
            time_constant: half_life.as_secs_f64() / std::f64::consts::LN_2,
        }
    }

    /// The part of the speed, and of the way, that is left `elapsed` after the release.
    fn left(&self, elapsed: Duration) -> f64 {
        if self.time_constant > 0.0 {
            (-elapsed.as_secs_f64() / self.time_constant).exp()
        } else {
            0.0
        }
    }
}

/// A pan coasting to rest from its release velocity, its speed halving every half-life.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanDeceleration {
    velocity: Vector2<f64>,
    decay: Decay,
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
            decay: Decay::new(half_life),
        }
    }

    /// How far the pan has coasted `elapsed` after its release, in logical pixels.
    pub fn offset(&self, elapsed: Duration) -> Vector2<f64> {
        self.reach() * (1.0 - self.decay.left(elapsed))
    }

    /// How far the pan coasts in all, in logical pixels.
    pub fn reach(&self) -> Vector2<f64> {
        self.velocity * self.decay.time_constant
    }

    /// Whether what is left of the pan `elapsed` after its release is too short to see.
    pub fn at_rest(&self, elapsed: Duration) -> bool {
        self.reach().magnitude() * self.decay.left(elapsed) < PAN_REST_PIXELS
    }
}

/// A pinch zooming on to rest from its release velocity.
///
/// What slows down is the scale of the map, which is what the distance between the fingers sets:
/// it goes on growing or shrinking as a released pan goes on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoomDeceleration {
    /// What the zoom adds to the scale in all, as a part of the scale at the release.
    growth: f64,
    decay: Decay,
}

impl ZoomDeceleration {
    /// The half-life of a zoom towards the ground on iPadOS, measured on Apple's Maps.
    pub const HALF_LIFE_IN: Duration = PanDeceleration::HALF_LIFE;

    /// The half-life of a zoom away from the ground, measured alike. The same hand leaves the
    /// map at several times the zoom levels a second when its fingers close, because each level
    /// halves the distance between them, so this zoom has to end sooner.
    pub const HALF_LIFE_OUT: Duration = Duration::from_millis(30);

    /// A pinch released at `velocity`, in zoom levels a second, towards the ground when
    /// positive. A velocity that is not finite does not move the map.
    pub fn new(velocity: f64) -> Self {
        Self::with_half_life(
            velocity,
            if velocity < 0.0 {
                Self::HALF_LIFE_OUT
            } else {
                Self::HALF_LIFE_IN
            },
        )
    }

    /// A pinch released at `velocity` whose speed halves every `half_life`; one of zero stops
    /// the zoom where it was released.
    pub fn with_half_life(velocity: f64, half_life: Duration) -> Self {
        let decay = Decay::new(half_life);
        let growth = finite_or_zero(velocity) * std::f64::consts::LN_2 * decay.time_constant;
        Self {
            growth: growth.max(LEAST_SCALE_LEFT - 1.0),
            decay,
        }
    }

    /// How far the zoom has gone on `elapsed` after its release, in zoom levels.
    pub fn offset(&self, elapsed: Duration) -> f64 {
        self.after(1.0 - self.decay.left(elapsed))
    }

    /// How far the zoom goes on in all, in zoom levels.
    pub fn reach(&self) -> f64 {
        self.after(1.0)
    }

    /// Whether what is left of the zoom `elapsed` after its release is too little to see.
    pub fn at_rest(&self, elapsed: Duration) -> bool {
        (self.reach() - self.offset(elapsed)).abs() < ZOOM_REST_LEVELS
    }

    /// The zoom levels gone after `part` of the way.
    fn after(&self, part: f64) -> f64 {
        (1.0 + self.growth * part).log2()
    }
}

/// A two-finger turn going on to rest from its release velocity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BearingDeceleration {
    reach: f64,
    decay: Decay,
}

impl BearingDeceleration {
    /// The half-life of a map's turn on iPadOS, measured on Apple's Maps.
    pub const HALF_LIFE: Duration = Duration::from_millis(140);

    /// A turn released at `velocity`, in degrees of bearing a second. A velocity that is not
    /// finite does not turn the map.
    pub fn new(velocity: f64) -> Self {
        Self::with_half_life(velocity, Self::HALF_LIFE)
    }

    /// A turn released at `velocity` whose speed halves every `half_life`; one of zero stops the
    /// turn where it was released.
    pub fn with_half_life(velocity: f64, half_life: Duration) -> Self {
        let decay = Decay::new(half_life);
        Self {
            reach: finite_or_zero(velocity) * decay.time_constant,
            decay,
        }
    }

    /// Lets a turn that began at `bearing` end with north up when it would come to rest within
    /// `threshold` degrees of it, as GL JS `bearingSnap` does. One of zero lets it end anywhere.
    pub fn snapping_to_north(self, bearing: f64, threshold: f64) -> Self {
        let off_north = normalize_angle_deg(bearing + self.reach);
        if off_north.abs() < threshold {
            Self {
                reach: self.reach - off_north,
                ..self
            }
        } else {
            self
        }
    }

    /// How far the map has turned on `elapsed` after its release, in degrees of bearing.
    pub fn offset(&self, elapsed: Duration) -> f64 {
        self.reach * (1.0 - self.decay.left(elapsed))
    }

    /// How far the map turns on in all, in degrees of bearing.
    pub fn reach(&self) -> f64 {
        self.reach
    }

    /// Whether what is left of the turn `elapsed` after its release is too little to see.
    pub fn at_rest(&self, elapsed: Duration) -> bool {
        self.reach.abs() * self.decay.left(elapsed) < BEARING_REST_DEGREES
    }
}

fn finite_or_zero(velocity: f64) -> f64 {
    if velocity.is_finite() {
        velocity
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests;

import Foundation

/// Pure camera damping, deceleration, and spring-easing helpers ported from FlightDeck EFB and
/// `maplibre::input::PanDeceleration`.
public enum MapLibreDamping {
    /// Apple Maps measured pan half-life (`125 ms`), matching `maplibre::input::PanDeceleration::HALF_LIFE`.
    public static let panHalfLifeSeconds: Double = 0.125
    /// Time constant `tau = halfLife / ln(2)` (~0.180337 s).
    public static let panTimeConstantSeconds: Double = panHalfLifeSeconds / log(2.0)
    /// Remaining coast distance threshold (logical px) below which the pan comes to rest.
    public static let panRestDistancePx: Double = 0.5
    /// Maximum logical pixel step per coast substep so globe curvature tracks accurately.
    public static let maxCoastStepPx: Double = 16.0
    /// Minimum release speed (logical px/s) required to trigger pan coasting.
    public static let minPanCoastSpeedPxPerSec: Double = 28.0
    /// Upper clamp on release speed (logical px/s) to prevent runaway jumps.
    public static let maxPanCoastSpeedPxPerSec: Double = 5500.0

    /// Short half-life (`85 ms`) for subtle pinch-zoom release inertia.
    public static let zoomHalfLifeSeconds: Double = 0.085
    public static let zoomTimeConstantSeconds: Double = zoomHalfLifeSeconds / log(2.0)

    /// Two-finger rotation twist threshold (`~5.2°`) required to unlock North-Up lock during pinch.
    public static let northLockBreakRadians: Double = 0.09
    /// Bearing distance from north (`°`) within which releasing rotation snaps back to `0°`.
    public static let northSnapThresholdLockedDeg: Double = 8.0
    public static let northSnapThresholdUnlockedDeg: Double = 6.5

    /// Lightly underdamped spring curve (`~3%` gentle overshoot around `t = 0.42`, settled at `1.0`),
    /// ported directly from FlightDeck EFB `appleSnapSpringEase`.
    public static func appleSnapSpringEase(_ t: Double) -> Double {
        let x = min(max(t, 0.0), 1.0)
        if x <= 0.0 { return 0.0 }
        if x >= 1.0 { return 1.0 }
        let raw: (Double) -> Double = { u in
            1.0 - exp(-8.14 * u) * (cos(7.40 * u) + 1.10 * sin(7.40 * u))
        }
        return raw(x) / raw(1.0)
    }

    /// Cubic ease-in-out curve used by smooth pitch and zoom ramps.
    public static func cubicEaseInOut(_ t: Double) -> Double {
        let x = min(max(t, 0.0), 1.0)
        if x < 0.5 {
            return 4.0 * x * x * x
        }
        let f = -2.0 * x + 2.0
        return 1.0 - (f * f * f) / 2.0
    }

    /// Exponential pan coast offset at `elapsed` seconds after release at `(vx, vy)` logical px/s.
    public static func panCoastOffset(
        vx: Double,
        vy: Double,
        elapsed: Double,
        timeConstant: Double = panTimeConstantSeconds
    ) -> (dx: Double, dy: Double) {
        guard vx.isFinite, vy.isFinite, elapsed >= 0.0, timeConstant > 0.0 else {
            return (0.0, 0.0)
        }
        let factor = timeConstant * (1.0 - exp(-elapsed / timeConstant))
        return (vx * factor, vy * factor)
    }

    /// Whether a pan coast starting at `(vx, vy)` has reached rest (`< 0.5 px` remaining).
    public static func panCoastAtRest(
        vx: Double,
        vy: Double,
        elapsed: Double,
        timeConstant: Double = panTimeConstantSeconds
    ) -> Bool {
        guard vx.isFinite, vy.isFinite, elapsed >= 0.0, timeConstant > 0.0 else {
            return true
        }
        let reach = hypot(vx, vy) * timeConstant
        let remaining = reach * exp(-elapsed / timeConstant)
        return remaining < panRestDistancePx
    }

    /// Maximum allowed camera pitch at a given continuous zoom level (`0°` at whole-globe `z <= 2.4`,
    /// ramping smoothly up to `75°` by `z = 5.4`), ported from FlightDeck EFB.
    public static func maxAllowedPitch(forZoom zoom: Double, ceilingDeg: Double = 75.0) -> Double {
        if zoom <= 2.4 { return 0.0 }
        let ramp = min(max((zoom - 2.4) / 3.0, 0.0), 1.0)
        return ramp * ceilingDeg
    }

    /// Shortest signed angular delta in `[-180, 180)` from `from` to `to` degrees.
    public static func shortestSignedAngleDeg(from: Double, to: Double) -> Double {
        let diff = (to - from).truncatingRemainder(dividingBy: 360.0)
        return (diff + 540.0).truncatingRemainder(dividingBy: 360.0) - 180.0
    }

    /// Normalizes an angle into `[0, 360)` degrees.
    public static func normalizeDegrees(_ raw: Double) -> Double {
        var v = raw.truncatingRemainder(dividingBy: 360.0)
        if v < 0.0 { v += 360.0 }
        return v
    }
}

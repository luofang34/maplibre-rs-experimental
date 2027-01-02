package org.maplibre_rs.mobile

import android.os.SystemClock
import uniffi.maplibre_mobile.MapController

/**
 * Imperative bridge letting Jetpack Compose controls (e.g. CompassRose, 2D/3D level button)
 * trigger Rust-driven cubic pitch and underdamped spring bearing ramps.
 */
class MapLibreGestureBridge(
    @Volatile var northLocked: Boolean = true,
) {
    @Volatile internal var controller: MapController? = null
    @Volatile internal var onWakeRequested: (() -> Unit)? = null

    fun animatePitch(toPitchDeg: Double, durationSec: Double = 0.28) {
        val ctrl = controller ?: return
        ctrl.startPitchRamp(nowSeconds(), durationSec, toPitchDeg, northLocked)
        onWakeRequested?.invoke()
    }

    fun animateBearing(
        toBearingDeg: Double,
        durationSec: Double = 0.34,
        lockNorthOnFinish: Boolean = true,
    ) {
        val ctrl = controller ?: return
        ctrl.startBearingRamp(nowSeconds(), durationSec, toBearingDeg, lockNorthOnFinish)
        onWakeRequested?.invoke()
    }

    fun cancelAnimations() {
        controller?.cancelMotion()
    }

    internal fun nowSeconds(): Double = SystemClock.uptimeMillis() / 1000.0
}

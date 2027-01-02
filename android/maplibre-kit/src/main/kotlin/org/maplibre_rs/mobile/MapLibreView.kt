package org.maplibre_rs.mobile

import android.annotation.SuppressLint
import android.os.SystemClock
import android.view.Choreographer
import android.view.GestureDetector
import android.view.MotionEvent
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.VelocityTracker
import android.view.ViewConfiguration
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.viewinterop.AndroidView
import kotlin.math.abs
import kotlin.math.atan2
import kotlin.math.hypot
import kotlin.math.ln
import uniffi.maplibre_mobile.CameraPose
import uniffi.maplibre_mobile.GroundAnchor
import uniffi.maplibre_mobile.MapController

/**
 * Thin zero-copy Jetpack Compose map view backed by `SurfaceView` + `ANativeWindow` + `wgpu`.
 * All camera damping, coasting, spring bearing snaps, and north-lock physics live in Rust
 * ([MapController]); this view only forwards raw touch deltas and schedules VSync frames.
 */
@Composable
fun MapLibreView(
    controller: MapController,
    modifier: Modifier = Modifier,
    gestureBridge: MapLibreGestureBridge = remember { MapLibreGestureBridge() },
    onTapFeatures: ((String) -> Unit)? = null,
    onTapBlankMap: (() -> Unit)? = null,
    onUserInteraction: (() -> Unit)? = null,
    onCameraChanged: ((CameraPose) -> Unit)? = null,
    onNorthLockChanged: ((Boolean) -> Unit)? = null,
) {
    val host = remember(controller) {
        MapLibreSurfaceHost(
            controller = controller,
            gestureBridge = gestureBridge,
        )
    }
    host.onTapFeatures = onTapFeatures
    host.onTapBlankMap = onTapBlankMap
    host.onUserInteraction = onUserInteraction
    host.onCameraChanged = onCameraChanged
    host.onNorthLockChanged = onNorthLockChanged

    DisposableEffect(host) {
        onDispose { host.dispose() }
    }

    AndroidView(
        modifier = modifier,
        factory = { context ->
            SurfaceView(context).apply {
                holder.addCallback(host)
                host.attachTouch(this)
            }
        },
        update = { },
    )
}

private class MapLibreSurfaceHost(
    private val controller: MapController,
    private val gestureBridge: MapLibreGestureBridge,
) : SurfaceHolder.Callback, Choreographer.FrameCallback {
    var onTapFeatures: ((String) -> Unit)? = null
    var onTapBlankMap: (() -> Unit)? = null
    var onUserInteraction: (() -> Unit)? = null
    var onCameraChanged: ((CameraPose) -> Unit)? = null
    var onNorthLockChanged: ((Boolean) -> Unit)? = null

    private val choreographer = Choreographer.getInstance()
    private val northLock = controller.northLockConfig()
    private var nativeWindowPtr: Long = 0L
    private var density: Float = 1f
    private var frameScheduled = false
    private var lastFrameNanos = 0L
    private var lastActiveMillis = 0L
    private var lastPublished: CameraPose? = null
    private var isGesturing = false

    private var panAnchor: GroundAnchor? = null
    private var panStartedOnGlobe = false
    private var lastX = 0f
    private var lastY = 0f
    private var prevSpan = 0f
    private var prevAngle = 0f
    private var prevMidX = 0f
    private var prevMidY = 0f
    private var rotationAccumRad = 0.0
    private var rotationStartedNorthLocked = true
    private var rotationUnlocked = false
    private var lastZoomVel = 0.0
    private var lastZoomEventTime = 0L
    private var velocityTracker: VelocityTracker? = null

    init {
        gestureBridge.controller = controller
        gestureBridge.onWakeRequested = { wake() }
    }

    override fun surfaceCreated(holder: SurfaceHolder) {
        val frame = holder.surfaceFrame
        attachWindow(holder, frame.width(), frame.height())
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
        if (nativeWindowPtr != 0L) {
            AndroidSurfaceBridge.nativeWindowRelease(nativeWindowPtr)
            nativeWindowPtr = 0L
        }
        attachWindow(holder, width, height)
    }

    override fun surfaceDestroyed(holder: SurfaceHolder) {
        stopChoreographer()
        runCatching { controller.detachAndroidSurface() }
        if (nativeWindowPtr != 0L) {
            AndroidSurfaceBridge.nativeWindowRelease(nativeWindowPtr)
            nativeWindowPtr = 0L
        }
    }

    private fun attachWindow(holder: SurfaceHolder, widthPx: Int, heightPx: Int) {
        if (widthPx <= 0 || heightPx <= 0) return
        val ptr = AndroidSurfaceBridge.nativeWindowFromSurface(holder.surface)
        if (ptr == 0L) return
        nativeWindowPtr = ptr
        runCatching {
            controller.attachAndroidSurface(
                nativeWindowPtr = ptr.toULong(),
                width = widthPx.toUInt(),
                height = heightPx.toUInt(),
                pixelRatio = density.toDouble(),
            )
        }
        wake()
        publishCameraIfChanged()
    }

    @SuppressLint("ClickableViewAccessibility")
    fun attachTouch(view: SurfaceView) {
        density = view.resources.displayMetrics.density.coerceAtLeast(1f)
        val touchSlop = ViewConfiguration.get(view.context).scaledTouchSlop
        val tapDetector = GestureDetector(
            view.context,
            object : GestureDetector.SimpleOnGestureListener() {
                override fun onSingleTapConfirmed(e: MotionEvent): Boolean {
                    controller.cancelMotion()
                    val lx = e.x / density
                    val ly = e.y / density
                    val hit = runCatching {
                        controller.queryRenderedFeaturesJson(
                            minX = (lx - 14f).toDouble(),
                            minY = (ly - 14f).toDouble(),
                            maxX = (lx + 14f).toDouble(),
                            maxY = (ly + 14f).toDouble(),
                            optionsJson = null,
                        )
                    }.getOrNull()
                    if (!hit.isNullOrBlank() && hit.trim() != "[]") {
                        onTapFeatures?.invoke(hit)
                    } else {
                        onTapBlankMap?.invoke()
                    }
                    return true
                }

                override fun onDoubleTap(e: MotionEvent): Boolean {
                    controller.cancelMotion()
                    runCatching { controller.stopFlight() }
                    onUserInteraction?.invoke()
                    controller.startZoomRamp(
                        nowSeconds(),
                        0.26,
                        (e.x / density).toDouble(),
                        (e.y / density).toDouble(),
                        1.0,
                    )
                    wake()
                    return true
                }
            },
        )
        view.setOnTouchListener { _, ev ->
            tapDetector.onTouchEvent(ev)
            handleTouch(ev, touchSlop)
            true
        }
    }

    private fun handleTouch(ev: MotionEvent, touchSlop: Int) {
        when (ev.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                isGesturing = true
                controller.cancelMotion()
                runCatching { controller.stopFlight() }
                onUserInteraction?.invoke()
                velocityTracker?.recycle()
                velocityTracker = VelocityTracker.obtain().apply { addMovement(ev) }
                lastX = ev.x
                lastY = ev.y
                panAnchor = runCatching {
                    controller.screenToGround((ev.x / density).toDouble(), (ev.y / density).toDouble())
                }.getOrNull()
                panStartedOnGlobe = panAnchor != null
                wake()
            }

            MotionEvent.ACTION_POINTER_DOWN -> {
                if (ev.pointerCount == 2) {
                    beginMultiTouch(ev)
                }
            }

            MotionEvent.ACTION_MOVE -> {
                if (ev.pointerCount == 1) {
                    velocityTracker?.addMovement(ev)
                    val held = runCatching {
                        controller.panGlobe(
                            anchor = panAnchor,
                            fromX = (lastX / density).toDouble(),
                            fromY = (lastY / density).toDouble(),
                            toX = (ev.x / density).toDouble(),
                            toY = (ev.y / density).toDouble(),
                            northLocked = gestureBridge.northLocked,
                            startedOnGlobe = panStartedOnGlobe,
                        )
                    }.getOrDefault(false)
                    if (!held) panAnchor = null
                    lastX = ev.x
                    lastY = ev.y
                    wake()
                    publishCameraIfChanged()
                } else if (ev.pointerCount >= 2) {
                    stepMultiTouch(ev)
                }
            }

            MotionEvent.ACTION_POINTER_UP -> {
                if (ev.pointerCount == 2) {
                    endMultiTouch()
                    val remaining = if (ev.actionIndex == 0) 1 else 0
                    lastX = ev.getX(remaining)
                    lastY = ev.getY(remaining)
                    panAnchor = null
                    panStartedOnGlobe = true
                }
            }

            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                isGesturing = false
                if (ev.actionMasked == MotionEvent.ACTION_UP) {
                    val vt = velocityTracker
                    if (vt != null) {
                        vt.addMovement(ev)
                        vt.computeCurrentVelocity(1000)
                        val vx = (vt.xVelocity / density).toDouble()
                        val vy = (vt.yVelocity / density).toDouble()
                        if (hypot(vx, vy) > touchSlop) {
                            controller.startPanCoast(
                                nowSeconds(),
                                (ev.x / density).toDouble(),
                                (ev.y / density).toDouble(),
                                vx,
                                vy,
                            )
                        }
                    }
                }
                velocityTracker?.recycle()
                velocityTracker = null
                panAnchor = null
                wake()
            }
        }
    }

    private fun beginMultiTouch(ev: MotionEvent) {
        prevSpan = hypot(ev.getX(1) - ev.getX(0), ev.getY(1) - ev.getY(0)).coerceAtLeast(1f)
        prevAngle = atan2(ev.getY(1) - ev.getY(0), ev.getX(1) - ev.getX(0))
        prevMidX = (ev.getX(0) + ev.getX(1)) * 0.5f
        prevMidY = (ev.getY(0) + ev.getY(1)) * 0.5f
        rotationAccumRad = 0.0
        val cam = runCatching { controller.camera() }.getOrNull()
        val locked = gestureBridge.northLocked
        rotationStartedNorthLocked = locked ||
            abs(controller.shortestSignedAngleDeg(0.0, cam?.bearingDeg ?: 0.0)) < 0.5
        rotationUnlocked = !locked
        lastZoomVel = 0.0
        lastZoomEventTime = SystemClock.uptimeMillis()
    }

    private fun stepMultiTouch(ev: MotionEvent) {
        val span = hypot(ev.getX(1) - ev.getX(0), ev.getY(1) - ev.getY(0)).coerceAtLeast(1f)
        val angle = atan2(ev.getY(1) - ev.getY(0), ev.getX(1) - ev.getX(0))
        val midX = (ev.getX(0) + ev.getX(1)) * 0.5f
        val midY = (ev.getY(0) + ev.getY(1)) * 0.5f

        val ratio = (span / prevSpan).toDouble().coerceIn(0.05, 20.0)
        val nowMs = SystemClock.uptimeMillis()
        val dtSec = ((nowMs - lastZoomEventTime) / 1000.0).coerceAtLeast(0.004)
        lastZoomVel = (ln(ratio) / ln(2.0)) / dtSec
        lastZoomEventTime = nowMs

        val curZoom = runCatching { controller.camera().zoom }.getOrDefault(2.5)
        val maxPitch = controller.maxAllowedPitch(curZoom + ln(ratio) / ln(2.0), 75.0)
        runCatching {
            controller.zoomGlobe(
                anchorX = (midX / density).toDouble(),
                anchorY = (midY / density).toDouble(),
                scaleFactor = ratio,
                minZoom = 0.5,
                maxZoom = 20.0,
                maxPitchDeg = maxPitch,
                northLocked = gestureBridge.northLocked,
            )
        }

        val tiltDy = ((midY - prevMidY) / density).toDouble()
        if (abs(tiltDy) > 0.25) {
            runCatching {
                controller.orbitGlobe(0.0, -tiltDy * 0.24, maxPitch, gestureBridge.northLocked)
            }
        }

        var dAngle = (angle - prevAngle).toDouble()
        if (dAngle > Math.PI) dAngle -= 2.0 * Math.PI
        if (dAngle < -Math.PI) dAngle += 2.0 * Math.PI
        rotationAccumRad += dAngle
        if (!rotationUnlocked) {
            if (abs(rotationAccumRad) > northLock.breakRadians) {
                rotationUnlocked = true
                setNorthLocked(false)
            }
        } else {
            val deltaDeg = -Math.toDegrees(dAngle)
            runCatching { controller.orbitGlobe(deltaDeg, 0.0, maxPitch, false) }
        }

        prevSpan = span
        prevAngle = angle
        prevMidX = midX
        prevMidY = midY
        wake()
        publishCameraIfChanged()
    }

    private fun endMultiTouch() {
        val cam = runCatching { controller.camera() }.getOrNull() ?: return
        if (abs(lastZoomVel) > 0.35) {
            controller.startZoomCoast(
                nowSeconds(),
                (prevMidX / density).toDouble(),
                (prevMidY / density).toDouble(),
                lastZoomVel,
            )
        }
        val distNorth = abs(controller.shortestSignedAngleDeg(0.0, cam.bearingDeg))
        val snapThreshold = if (rotationStartedNorthLocked) {
            northLock.snapThresholdLockedDeg
        } else {
            northLock.snapThresholdUnlockedDeg
        }
        if (distNorth > 0.1 && distNorth <= snapThreshold) {
            controller.startBearingRamp(nowSeconds(), 0.30, 0.0, lockNorthOnFinish = true)
        }
        if (cam.pitchDeg > 0.2 && cam.pitchDeg < 6.0) {
            controller.startPitchRamp(nowSeconds(), 0.20, 0.0, gestureBridge.northLocked)
        }
    }

    override fun doFrame(frameTimeNanos: Long) {
        frameScheduled = false
        if (nativeWindowPtr == 0L) return
        val dt = if (lastFrameNanos == 0L) {
            0.016
        } else {
            ((frameTimeNanos - lastFrameNanos) / 1_000_000_000.0).coerceIn(0.0, 0.25)
        }
        lastFrameNanos = frameTimeNanos

        val motion = runCatching {
            controller.stepMotion(nowSeconds(), gestureBridge.northLocked)
        }.getOrNull()
        if (motion?.lockedNorth == true) {
            setNorthLocked(true)
        }
        val moved = motion?.moved == true
        val activeMotion = motion?.active == true
        if (moved || isGesturing) {
            publishCameraIfChanged()
        }

        val needsRedraw = runCatching { controller.needsRedraw() }.getOrDefault(false)
        val hasReady = runCatching { controller.hasReadyWork() }.getOrDefault(false)
        val shouldDraw = moved || isGesturing || needsRedraw || hasReady
        if (shouldDraw) {
            runCatching { controller.renderAndroidSurfaceFrame(dt) }
            publishCameraIfChanged()
        }

        val settling = (SystemClock.uptimeMillis() - lastActiveMillis) < 350L
        if (shouldDraw || activeMotion || isGesturing || settling) {
            scheduleFrame()
        }
    }

    private fun wake() {
        lastActiveMillis = SystemClock.uptimeMillis()
        scheduleFrame()
    }

    private fun scheduleFrame() {
        if (!frameScheduled && nativeWindowPtr != 0L) {
            frameScheduled = true
            choreographer.postFrameCallback(this)
        }
    }

    private fun stopChoreographer() {
        if (frameScheduled) {
            choreographer.removeFrameCallback(this)
            frameScheduled = false
        }
    }

    private fun setNorthLocked(locked: Boolean) {
        val changed = gestureBridge.northLocked != locked
        gestureBridge.northLocked = locked
        if (changed) onNorthLockChanged?.invoke(locked)
    }

    private fun publishCameraIfChanged() {
        val cb = onCameraChanged ?: return
        val cam = runCatching { controller.camera() }.getOrNull() ?: return
        val prev = lastPublished
        if (prev != null &&
            abs(prev.latitude - cam.latitude) < 1e-6 &&
            abs(prev.longitude - cam.longitude) < 1e-6 &&
            abs(prev.zoom - cam.zoom) < 1e-4 &&
            abs(prev.bearingDeg - cam.bearingDeg) < 1e-3 &&
            abs(prev.pitchDeg - cam.pitchDeg) < 1e-3
        ) {
            return
        }
        lastPublished = cam
        cb(cam)
    }

    private fun nowSeconds(): Double = SystemClock.uptimeMillis() / 1000.0

    fun dispose() {
        stopChoreographer()
        velocityTracker?.recycle()
        velocityTracker = null
        gestureBridge.controller = null
        gestureBridge.onWakeRequested = null
    }
}

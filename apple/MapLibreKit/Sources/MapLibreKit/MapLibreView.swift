import Metal
import MetalKit
import SwiftUI

#if os(iOS)
import UIKit

/// Imperative bridge allowing SwiftUI controls (e.g., CompassRose, 2D/3D level pill) to trigger
/// damped spring/cubic animations directly inside `MapLibreView`'s Metal render loop.
@MainActor
public final class MapLibreGestureBridge {
    fileprivate weak var coordinator: MapLibreView.Coordinator?
    public var northLocked: Bool = true

    public init(northLocked: Bool = true) {
        self.northLocked = northLocked
    }

    /// Smoothly animates camera pitch to `pitchDeg` using a cubic ease-in-out ramp.
    public func animatePitch(to pitchDeg: Double, duration: CFTimeInterval = 0.28) {
        coordinator?.startPitchRamp(toPitch: pitchDeg, duration: duration)
    }

    /// Smoothly animates camera bearing to `bearingDeg` using `appleSnapSpringEase`.
    public func animateBearing(
        to bearingDeg: Double,
        duration: CFTimeInterval = 0.34,
        lockNorthOnFinish: Bool = true
    ) {
        coordinator?.startBearingRamp(
            to: bearingDeg,
            duration: duration,
            lockNorthOnFinish: lockNorthOnFinish
        )
    }

    /// Stops any active pan coast, zoom coast, or spring/cubic camera ramp.
    public func cancelAnimations() {
        coordinator?.cancelAllMotion()
    }
}

/// Resize-safe SwiftUI map view presenting `MapController` directly through a shared Metal command
/// queue with zero CPU pixel readback, Apple Maps-style exponential pan/zoom damping, two-finger
/// tilt, North-Lock rotation deadzone with haptic snap, double-tap zoom, and adaptive ProMotion FPS.
public struct MapLibreView: UIViewRepresentable {
    public let controller: MapController
    public var padding: EdgePadding
    public var gestureBridge: MapLibreGestureBridge?
    public var is3DTerrainEnabled: Bool
    public var onTapFeatures: ((String) -> Void)?
    public var onTapBlankMap: (() -> Void)?
    public var onUserInteraction: (() -> Void)?
    public var onCameraChanged: ((CameraPose) -> Void)?
    public var onMissingImages: (([String]) -> Void)?
    public var onNorthLockChanged: ((Bool) -> Void)?

    public init(
        controller: MapController,
        padding: EdgePadding = EdgePadding(top: 0, right: 0, bottom: 0, left: 0),
        gestureBridge: MapLibreGestureBridge? = nil,
        is3DTerrainEnabled: Bool = false,
        onTapFeatures: ((String) -> Void)? = nil,
        onTapBlankMap: (() -> Void)? = nil,
        onUserInteraction: (() -> Void)? = nil,
        onCameraChanged: ((CameraPose) -> Void)? = nil,
        onMissingImages: (([String]) -> Void)? = nil,
        onNorthLockChanged: ((Bool) -> Void)? = nil
    ) {
        self.controller = controller
        self.padding = padding
        self.gestureBridge = gestureBridge
        self.is3DTerrainEnabled = is3DTerrainEnabled
        self.onTapFeatures = onTapFeatures
        self.onTapBlankMap = onTapBlankMap
        self.onUserInteraction = onUserInteraction
        self.onCameraChanged = onCameraChanged
        self.onMissingImages = onMissingImages
        self.onNorthLockChanged = onNorthLockChanged
    }

    public func makeCoordinator() -> Coordinator {
        Coordinator(
            controller: controller,
            padding: padding,
            gestureBridge: gestureBridge,
            is3DTerrainEnabled: is3DTerrainEnabled,
            onTapFeatures: onTapFeatures,
            onTapBlankMap: onTapBlankMap,
            onUserInteraction: onUserInteraction,
            onCameraChanged: onCameraChanged,
            onMissingImages: onMissingImages,
            onNorthLockChanged: onNorthLockChanged
        )
    }

    public func makeUIView(context: Context) -> MTKView {
        let view = MTKView()
        view.colorPixelFormat = .bgra8Unorm
        view.framebufferOnly = false
        view.isPaused = false
        view.enableSetNeedsDisplay = false
        view.preferredFramesPerSecond = 60
        view.delegate = context.coordinator
        context.coordinator.attach(to: view)
        try? controller.setPadding(padding: padding)
        return view
    }

    public func updateUIView(_ uiView: MTKView, context: Context) {
        context.coordinator.bind(
            gestureBridge: gestureBridge,
            is3DTerrainEnabled: is3DTerrainEnabled,
            onTapFeatures: onTapFeatures,
            onTapBlankMap: onTapBlankMap,
            onUserInteraction: onUserInteraction,
            onCameraChanged: onCameraChanged,
            onMissingImages: onMissingImages,
            onNorthLockChanged: onNorthLockChanged
        )
        context.coordinator.updatePaddingIfNeeded(padding)
    }

    @MainActor
    public final class Coordinator: NSObject, MTKViewDelegate, UIGestureRecognizerDelegate {
        private let controller: MapController
        private var currentPadding: EdgePadding
        private weak var gestureBridge: MapLibreGestureBridge?
        private var is3DTerrainEnabled: Bool
        var onTapFeatures: ((String) -> Void)?
        var onTapBlankMap: (() -> Void)?
        var onUserInteraction: (() -> Void)?
        var onCameraChanged: ((CameraPose) -> Void)?
        var onMissingImages: (([String]) -> Void)?
        var onNorthLockChanged: ((Bool) -> Void)?

        private var commandQueue: MTLCommandQueue?
        private var lastFrameTime: CFTimeInterval = CACurrentMediaTime()
        private var lastActiveInteractionTime: CFTimeInterval = CACurrentMediaTime()
        private weak var mtkView: MTKView?
        private var lastPublishedCamera: CameraPose?

        // Active touch gesture tracking
        private var isPanning = false
        private var isPinching = false
        private var isRotating = false
        private var isTilting = false
        private var lastPanLocation: CGPoint = .zero
        private var panAnchor: GroundAnchor?
        private var panStartedOnGlobe = false
        private var lastPinchScale: CGFloat = 1.0
        private var lastPinchAnchor: CGPoint = .zero
        private var lastRotationRad: CGFloat = 0.0
        private var rotationStartedNorthLocked = true
        private var rotationUnlockedDeadzone = false
        private var lastTiltTranslation: CGPoint = .zero
        private let hapticDetent = UIImpactFeedbackGenerator(style: .light)

        // Exponential pan coast (`PanDeceleration`, 125 ms half-life)
        private struct PanCoastState {
            let startTime: CFTimeInterval
            let anchorX: Double
            let anchorY: Double
            let vx: Double
            let vy: Double
            var appliedDx: Double = 0.0
            var appliedDy: Double = 0.0
        }
        private var panCoast: PanCoastState?

        // Subtle exponential pinch-zoom release coast (85 ms half-life)
        private struct ZoomCoastState {
            let startTime: CFTimeInterval
            let anchorX: Double
            let anchorY: Double
            let velocityZoomPerSec: Double
            var appliedZoom: Double = 0.0
        }
        private var zoomCoast: ZoomCoastState?

        // Smooth cubic pitch ramp (e.g., 2D/3D pill & low-pitch auto-flatten)
        private struct PitchRampState {
            let startTime: CFTimeInterval
            let duration: CFTimeInterval
            let toPitch: Double
            var prevEase: Double = 0.0
        }
        private var pitchRamp: PitchRampState?

        // Smooth underdamped spring bearing ramp (`appleSnapSpringEase`)
        private struct BearingRampState {
            let startTime: CFTimeInterval
            let duration: CFTimeInterval
            let fromDeg: Double
            let deltaDeg: Double
            let targetDeg: Double
            let lockNorthOnFinish: Bool
        }
        private var bearingRamp: BearingRampState?

        // Smooth anchored double-tap / two-finger tap zoom ramp
        private struct ZoomRampState {
            let startTime: CFTimeInterval
            let duration: CFTimeInterval
            let anchorX: Double
            let anchorY: Double
            let totalDeltaZoom: Double
            var appliedZoom: Double = 0.0
        }
        private var zoomRamp: ZoomRampState?

        private var isUserGestureActive: Bool {
            isPanning || isPinching || isRotating || isTilting
        }

        private var hasActiveMotion: Bool {
            panCoast != nil || zoomCoast != nil || pitchRamp != nil || bearingRamp != nil || zoomRamp != nil
        }

        init(
            controller: MapController,
            padding: EdgePadding,
            gestureBridge: MapLibreGestureBridge?,
            is3DTerrainEnabled: Bool,
            onTapFeatures: ((String) -> Void)?,
            onTapBlankMap: (() -> Void)?,
            onUserInteraction: (() -> Void)?,
            onCameraChanged: ((CameraPose) -> Void)?,
            onMissingImages: (([String]) -> Void)?,
            onNorthLockChanged: ((Bool) -> Void)?
        ) {
            self.controller = controller
            self.currentPadding = padding
            self.gestureBridge = gestureBridge
            self.is3DTerrainEnabled = is3DTerrainEnabled
            self.onTapFeatures = onTapFeatures
            self.onTapBlankMap = onTapBlankMap
            self.onUserInteraction = onUserInteraction
            self.onCameraChanged = onCameraChanged
            self.onMissingImages = onMissingImages
            self.onNorthLockChanged = onNorthLockChanged
            super.init()
            gestureBridge?.coordinator = self
            let queueAddr = (try? controller.metalCommandQueueAddress()) ?? 0
            if queueAddr != 0, let raw = UnsafeMutableRawPointer(bitPattern: UInt(queueAddr)) {
                self.commandQueue = Unmanaged<MTLCommandQueue>.fromOpaque(raw).takeUnretainedValue()
            }
        }

        func bind(
            gestureBridge: MapLibreGestureBridge?,
            is3DTerrainEnabled: Bool,
            onTapFeatures: ((String) -> Void)?,
            onTapBlankMap: (() -> Void)?,
            onUserInteraction: (() -> Void)?,
            onCameraChanged: ((CameraPose) -> Void)?,
            onMissingImages: (([String]) -> Void)?,
            onNorthLockChanged: ((Bool) -> Void)?
        ) {
            self.gestureBridge = gestureBridge
            gestureBridge?.coordinator = self
            self.is3DTerrainEnabled = is3DTerrainEnabled
            self.onTapFeatures = onTapFeatures
            self.onTapBlankMap = onTapBlankMap
            self.onUserInteraction = onUserInteraction
            self.onCameraChanged = onCameraChanged
            self.onMissingImages = onMissingImages
            self.onNorthLockChanged = onNorthLockChanged
        }

        private var isNorthLocked: Bool {
            gestureBridge?.northLocked ?? true
        }

        private func setNorthLocked(_ locked: Bool) {
            let changed = (gestureBridge?.northLocked != locked)
            gestureBridge?.northLocked = locked
            if changed {
                onNorthLockChanged?(locked)
            }
        }

        func updatePaddingIfNeeded(_ next: EdgePadding) {
            if next != currentPadding {
                currentPadding = next
                try? controller.setPadding(padding: next)
                noteInteractiveActivity()
            }
        }

        func attach(to view: MTKView) {
            self.mtkView = view
            view.device = commandQueue?.device ?? MTLCreateSystemDefaultDevice()

            // 1-finger pan with exponential deceleration coast
            let pan = UIPanGestureRecognizer(target: self, action: #selector(handlePan(_:)))
            pan.minimumNumberOfTouches = 1
            pan.maximumNumberOfTouches = 1
            pan.delegate = self

            // 2-finger vertical tilt
            let tilt = UIPanGestureRecognizer(target: self, action: #selector(handleTwoFingerTilt(_:)))
            tilt.minimumNumberOfTouches = 2
            tilt.maximumNumberOfTouches = 2
            tilt.delegate = self

            // 2-finger pinch zoom
            let pinch = UIPinchGestureRecognizer(target: self, action: #selector(handlePinch(_:)))
            pinch.delegate = self

            // 2-finger rotation with North-Lock deadzone & spring snap
            let rotate = UIRotationGestureRecognizer(target: self, action: #selector(handleRotate(_:)))
            rotate.delegate = self

            // Double-tap zoom in (+1.0) & two-finger single tap zoom out (-1.0)
            let doubleTap = UITapGestureRecognizer(target: self, action: #selector(handleDoubleTap(_:)))
            doubleTap.numberOfTapsRequired = 2
            doubleTap.numberOfTouchesRequired = 1

            let twoFingerTap = UITapGestureRecognizer(target: self, action: #selector(handleTwoFingerTap(_:)))
            twoFingerTap.numberOfTapsRequired = 1
            twoFingerTap.numberOfTouchesRequired = 2

            // Single tap feature query (waits for double-tap failure)
            let singleTap = UITapGestureRecognizer(target: self, action: #selector(handleSingleTap(_:)))
            singleTap.numberOfTapsRequired = 1
            singleTap.require(toFail: doubleTap)

            view.addGestureRecognizer(pan)
            view.addGestureRecognizer(tilt)
            view.addGestureRecognizer(pinch)
            view.addGestureRecognizer(rotate)
            view.addGestureRecognizer(doubleTap)
            view.addGestureRecognizer(twoFingerTap)
            view.addGestureRecognizer(singleTap)
            publishCameraIfChanged()
        }

        public func gestureRecognizer(
            _ gestureRecognizer: UIGestureRecognizer,
            shouldRecognizeSimultaneouslyWith otherGestureRecognizer: UIGestureRecognizer
        ) -> Bool {
            // Allow simultaneous 2-finger pinch + rotate + tilt, while keeping 1-finger pan distinct.
            let isMulti: (UIGestureRecognizer) -> Bool = { gr in
                if gr is UIPinchGestureRecognizer || gr is UIRotationGestureRecognizer {
                    return true
                }
                if let pan = gr as? UIPanGestureRecognizer, pan.minimumNumberOfTouches == 2 {
                    return true
                }
                return false
            }
            return isMulti(gestureRecognizer) && isMulti(otherGestureRecognizer)
        }

        public func mtkView(_ view: MTKView, drawableSizeWillChange size: CGSize) {
            let w = UInt32(max(size.width.rounded(), 1))
            let h = UInt32(max(size.height.rounded(), 1))
            let scale = Double(view.contentScaleFactor)
            try? controller.resize(width: w, height: h, pixelRatio: scale)
            noteInteractiveActivity()
        }

        // MARK: - Programmatic Damped Ramps

        func cancelAllMotion() {
            panCoast = nil
            zoomCoast = nil
            pitchRamp = nil
            bearingRamp = nil
            zoomRamp = nil
        }

        func startPitchRamp(toPitch targetPitch: Double, duration: CFTimeInterval = 0.28) {
            guard let cam = try? controller.camera() else { return }
            panCoast = nil
            let maxPitch = MapLibreDamping.maxAllowedPitch(forZoom: cam.zoom)
            let clamped = min(max(targetPitch, 0.0), maxPitch)
            if abs(clamped - cam.pitchDeg) < 0.05 {
                try? controller.snapGlobeToward(
                    snapBearing: false,
                    targetBearingDeg: 0.0,
                    snapPitch: true,
                    targetPitchDeg: clamped,
                    fraction: 1.0,
                    maxPitchDeg: maxPitch,
                    lockNorth: isNorthLocked
                )
                publishCameraIfChanged()
                return
            }
            pitchRamp = PitchRampState(
                startTime: CACurrentMediaTime(),
                duration: max(duration, 0.05),
                toPitch: clamped,
                prevEase: 0.0
            )
            noteInteractiveActivity()
        }

        func startBearingRamp(
            to targetDeg: Double,
            duration: CFTimeInterval = 0.34,
            lockNorthOnFinish: Bool
        ) {
            guard let cam = try? controller.camera() else { return }
            let maxPitch = MapLibreDamping.maxAllowedPitch(forZoom: cam.zoom)
            let delta = MapLibreDamping.shortestSignedAngleDeg(from: cam.bearingDeg, to: targetDeg)
            if abs(delta) < 0.05 {
                try? controller.snapGlobeToward(
                    snapBearing: true,
                    targetBearingDeg: targetDeg,
                    snapPitch: false,
                    targetPitchDeg: 0.0,
                    fraction: 1.0,
                    maxPitchDeg: maxPitch,
                    lockNorth: lockNorthOnFinish
                )
                if lockNorthOnFinish { setNorthLocked(true) }
                publishCameraIfChanged()
                return
            }
            bearingRamp = BearingRampState(
                startTime: CACurrentMediaTime(),
                duration: max(duration, 0.05),
                fromDeg: cam.bearingDeg,
                deltaDeg: delta,
                targetDeg: targetDeg,
                lockNorthOnFinish: lockNorthOnFinish
            )
            noteInteractiveActivity()
        }

        // MARK: - Thermal & Idle-Aware Frame Pacing + Render Loop

        private func maxInteractiveFps(for view: MTKView?) -> Int {
            let thermalLimit: Int = switch ProcessInfo.processInfo.thermalState {
            case .critical: 30
            case .serious: 40
            case .fair: 60
            default: is3DTerrainEnabled ? 60 : 120
            }
            let screenMax = view?.window?.screen.maximumFramesPerSecond ?? 60
            return min(max(min(screenMax, thermalLimit), 30), 120)
        }

        private func noteInteractiveActivity() {
            lastActiveInteractionTime = CACurrentMediaTime()
            let targetFps = maxInteractiveFps(for: mtkView)
            if let mtkView, mtkView.preferredFramesPerSecond != targetFps {
                mtkView.preferredFramesPerSecond = targetFps
            }
        }

        public func draw(in view: MTKView) {
            let now = CACurrentMediaTime()
            let dt = min(max(now - lastFrameTime, 0.0), 0.25)
            lastFrameTime = now

            let steppedMotion = stepCameraMotion(now: now)
            if steppedMotion || isUserGestureActive {
                publishCameraIfChanged()
            }

            let needsRedraw = (try? controller.needsRedraw()) ?? false
            let hasReady = (try? controller.hasReadyWork()) ?? false
            let shouldDraw = steppedMotion || isUserGestureActive || needsRedraw || hasReady

            let settleWindowActive = (now - lastActiveInteractionTime) < 0.35
            let desiredFps: Int
            if isUserGestureActive || hasActiveMotion {
                desiredFps = maxInteractiveFps(for: view)
            } else if shouldDraw || settleWindowActive {
                desiredFps = min(maxInteractiveFps(for: view), 60)
            } else {
                desiredFps = 2
            }
            if view.preferredFramesPerSecond != desiredFps {
                view.preferredFramesPerSecond = desiredFps
            }

            guard shouldDraw,
                  let queue = commandQueue,
                  let texAddr = try? controller.renderMetalTextureAddress(dtSeconds: dt),
                  texAddr != 0,
                  let rawTex = UnsafeMutableRawPointer(bitPattern: UInt(texAddr)),
                  let drawable = view.currentDrawable,
                  let cmd = queue.makeCommandBuffer(),
                  let blit = cmd.makeBlitCommandEncoder()
            else {
                return
            }
            let src = Unmanaged<MTLTexture>.fromOpaque(rawTex).takeUnretainedValue()
            let dst = drawable.texture
            let copyW = min(src.width, dst.width)
            let copyH = min(src.height, dst.height)
            if copyW > 0 && copyH > 0 {
                blit.copy(
                    from: src,
                    sourceSlice: 0,
                    sourceLevel: 0,
                    sourceOrigin: MTLOrigin(x: 0, y: 0, z: 0),
                    sourceSize: MTLSize(width: copyW, height: copyH, depth: 1),
                    to: dst,
                    destinationSlice: 0,
                    destinationLevel: 0,
                    destinationOrigin: MTLOrigin(x: 0, y: 0, z: 0)
                )
            }
            blit.endEncoding()
            cmd.present(drawable)
            cmd.commit()
            if let onMissingImages,
               let missing = try? controller.drainMissingImages(),
               !missing.isEmpty
            {
                onMissingImages(missing)
            }
            publishCameraIfChanged()
        }

        private func stepCameraMotion(now: CFTimeInterval) -> Bool {
            var moved = false

            if var coast = panCoast {
                let elapsed = max(now - coast.startTime, 0.0)
                let (totalDx, totalDy) = MapLibreDamping.panCoastOffset(
                    vx: coast.vx,
                    vy: coast.vy,
                    elapsed: elapsed
                )
                let remDx = totalDx - coast.appliedDx
                let remDy = totalDy - coast.appliedDy
                let dist = hypot(remDx, remDy)
                if dist > 0.05 {
                    let steps = max(1, min(Int(ceil(dist / MapLibreDamping.maxCoastStepPx)), 16))
                    let stepDx = remDx / Double(steps)
                    let stepDy = remDy / Double(steps)
                    let locked = isNorthLocked
                    for _ in 0..<steps {
                        _ = try? controller.panGlobe(
                            anchor: nil,
                            fromX: coast.anchorX,
                            fromY: coast.anchorY,
                            toX: coast.anchorX + stepDx,
                            toY: coast.anchorY + stepDy,
                            northLocked: locked,
                            startedOnGlobe: true
                        )
                    }
                    coast.appliedDx = totalDx
                    coast.appliedDy = totalDy
                    moved = true
                }
                if MapLibreDamping.panCoastAtRest(vx: coast.vx, vy: coast.vy, elapsed: elapsed) {
                    panCoast = nil
                } else {
                    panCoast = coast
                }
            }

            if var zCoast = zoomCoast {
                let elapsed = max(now - zCoast.startTime, 0.0)
                let tau = MapLibreDamping.zoomTimeConstantSeconds
                let totalZoom = max(min(zCoast.velocityZoomPerSec * tau * (1.0 - exp(-elapsed / tau)), 1.2), -1.2)
                let delta = totalZoom - zCoast.appliedZoom
                if abs(delta) > 1e-4 {
                    let curZoom = (try? controller.camera().zoom) ?? 2.5
                    let maxPitch = MapLibreDamping.maxAllowedPitch(forZoom: curZoom + delta)
                    try? controller.zoomGlobe(
                        anchorX: zCoast.anchorX,
                        anchorY: zCoast.anchorY,
                        scaleFactor: pow(2.0, delta),
                        minZoom: 0.5,
                        maxZoom: 20.0,
                        maxPitchDeg: maxPitch,
                        northLocked: isNorthLocked
                    )
                    zCoast.appliedZoom = totalZoom
                    moved = true
                }
                let remaining = abs(zCoast.velocityZoomPerSec * tau) * exp(-elapsed / tau)
                if remaining < 0.004 || elapsed > 0.6 {
                    zoomCoast = nil
                } else {
                    zoomCoast = zCoast
                }
            }

            if var zRamp = zoomRamp {
                let t = min(max((now - zRamp.startTime) / zRamp.duration, 0.0), 1.0)
                let eased = MapLibreDamping.cubicEaseInOut(t)
                let targetApplied = zRamp.totalDeltaZoom * eased
                let step = targetApplied - zRamp.appliedZoom
                if abs(step) > 1e-4 {
                    let curZoom = (try? controller.camera().zoom) ?? 2.5
                    let maxPitch = MapLibreDamping.maxAllowedPitch(forZoom: curZoom + step)
                    try? controller.zoomGlobe(
                        anchorX: zRamp.anchorX,
                        anchorY: zRamp.anchorY,
                        scaleFactor: pow(2.0, step),
                        minZoom: 0.5,
                        maxZoom: 20.0,
                        maxPitchDeg: maxPitch,
                        northLocked: isNorthLocked
                    )
                    zRamp.appliedZoom = targetApplied
                    moved = true
                }
                zoomRamp = (t >= 1.0) ? nil : zRamp
            }

            if var pRamp = pitchRamp, let cam = try? controller.camera() {
                let t = min(max((now - pRamp.startTime) / pRamp.duration, 0.0), 1.0)
                let ease = MapLibreDamping.cubicEaseInOut(t)
                let stepFraction = (t >= 1.0 || pRamp.prevEase >= 0.9999)
                    ? 1.0
                    : min(max((ease - pRamp.prevEase) / (1.0 - pRamp.prevEase), 0.0), 1.0)
                pRamp.prevEase = ease
                let maxPitch = MapLibreDamping.maxAllowedPitch(forZoom: cam.zoom)
                try? controller.snapGlobeToward(
                    snapBearing: false,
                    targetBearingDeg: 0.0,
                    snapPitch: true,
                    targetPitchDeg: pRamp.toPitch,
                    fraction: stepFraction,
                    maxPitchDeg: maxPitch,
                    lockNorth: isNorthLocked
                )
                moved = true
                pitchRamp = (t >= 1.0) ? nil : pRamp
            }

            if let bRamp = bearingRamp, let cam = try? controller.camera() {
                let t = min(max((now - bRamp.startTime) / bRamp.duration, 0.0), 1.0)
                let eased = MapLibreDamping.appleSnapSpringEase(t)
                let finished = t >= 1.0
                let desiredBearing = MapLibreDamping.normalizeDegrees(bRamp.fromDeg + bRamp.deltaDeg * eased)
                let maxPitch = MapLibreDamping.maxAllowedPitch(forZoom: cam.zoom)
                if !finished {
                    let stepDelta = MapLibreDamping.shortestSignedAngleDeg(from: cam.bearingDeg, to: desiredBearing)
                    try? controller.orbitGlobe(
                        deltaBearingDeg: stepDelta,
                        deltaPitchDeg: 0.0,
                        maxPitchDeg: maxPitch,
                        northLocked: false
                    )
                } else {
                    try? controller.snapGlobeToward(
                        snapBearing: true,
                        targetBearingDeg: bRamp.targetDeg,
                        snapPitch: false,
                        targetPitchDeg: 0.0,
                        fraction: 1.0,
                        maxPitchDeg: maxPitch,
                        lockNorth: bRamp.lockNorthOnFinish
                    )
                    if bRamp.lockNorthOnFinish { setNorthLocked(true) }
                }
                moved = true
                if finished { bearingRamp = nil }
            }

            return moved
        }

        private func clampPitchForCurrentZoom() {
            guard let cam = try? controller.camera() else { return }
            let maxPitch = MapLibreDamping.maxAllowedPitch(forZoom: cam.zoom)
            if cam.pitchDeg > maxPitch + 0.05 {
                try? controller.jumpTo(camera: CameraPose(
                    latitude: cam.latitude,
                    longitude: cam.longitude,
                    zoom: cam.zoom,
                    bearingDeg: cam.bearingDeg,
                    pitchDeg: maxPitch
                ))
            }
        }

        private func publishCameraIfChanged() {
            guard let handler = onCameraChanged, let cam = try? controller.camera() else { return }
            if let prev = lastPublishedCamera,
               abs(prev.latitude - cam.latitude) < 1e-6,
               abs(prev.longitude - cam.longitude) < 1e-6,
               abs(prev.zoom - cam.zoom) < 1e-4,
               abs(prev.bearingDeg - cam.bearingDeg) < 1e-3,
               abs(prev.pitchDeg - cam.pitchDeg) < 1e-3
            {
                return
            }
            lastPublishedCamera = cam
            handler(cam)
        }

        // MARK: - Gesture Handlers

        @objc private func handlePan(_ gr: UIPanGestureRecognizer) {
            guard let view = gr.view else { return }
            let cur = gr.location(in: view)
            switch gr.state {
            case .began:
                isPanning = true
                cancelAllMotion()
                try? controller.stopFlight()
                lastPanLocation = cur
                panAnchor = try? controller.screenToGround(xPx: Double(cur.x), yPx: Double(cur.y))
                panStartedOnGlobe = (panAnchor != nil)
                onUserInteraction?()
                noteInteractiveActivity()
            case .changed:
                let held = (try? controller.panGlobe(
                    anchor: panAnchor,
                    fromX: Double(lastPanLocation.x),
                    fromY: Double(lastPanLocation.y),
                    toX: Double(cur.x),
                    toY: Double(cur.y),
                    northLocked: isNorthLocked,
                    startedOnGlobe: panStartedOnGlobe
                )) ?? false
                if !held {
                    panAnchor = nil
                }
                lastPanLocation = cur
                noteInteractiveActivity()
                publishCameraIfChanged()
            case .ended:
                isPanning = false
                panAnchor = nil
                let vel = gr.velocity(in: view)
                let speed = hypot(Double(vel.x), Double(vel.y))
                if speed >= MapLibreDamping.minPanCoastSpeedPxPerSec {
                    let scale = min(speed, MapLibreDamping.maxPanCoastSpeedPxPerSec) / speed
                    panCoast = PanCoastState(
                        startTime: CACurrentMediaTime(),
                        anchorX: Double(cur.x),
                        anchorY: Double(cur.y),
                        vx: Double(vel.x) * scale,
                        vy: Double(vel.y) * scale
                    )
                    noteInteractiveActivity()
                }
            default:
                isPanning = false
                panAnchor = nil
            }
        }

        @objc private func handlePinch(_ gr: UIPinchGestureRecognizer) {
            guard let view = gr.view else { return }
            let loc = gr.location(in: view)
            switch gr.state {
            case .began:
                isPinching = true
                cancelAllMotion()
                try? controller.stopFlight()
                lastPinchScale = gr.scale
                lastPinchAnchor = loc
                onUserInteraction?()
                noteInteractiveActivity()
            case .changed:
                let ratio = max(Double(gr.scale / max(lastPinchScale, 0.0001)), 0.05)
                lastPinchScale = gr.scale
                lastPinchAnchor = loc
                let curZoom = (try? controller.camera().zoom) ?? 2.5
                let maxPitch = MapLibreDamping.maxAllowedPitch(forZoom: curZoom + log2(ratio))
                try? controller.zoomGlobe(
                    anchorX: Double(loc.x),
                    anchorY: Double(loc.y),
                    scaleFactor: ratio,
                    minZoom: 0.5,
                    maxZoom: 20.0,
                    maxPitchDeg: maxPitch,
                    northLocked: isNorthLocked
                )
                noteInteractiveActivity()
                publishCameraIfChanged()
            case .ended:
                isPinching = false
                let scaleVel = Double(gr.velocity)
                if abs(scaleVel) > 0.35, gr.scale > 0.1 {
                    let zoomVel = max(min((scaleVel / Double(gr.scale)) / log(2.0), 8.0), -8.0)
                    zoomCoast = ZoomCoastState(
                        startTime: CACurrentMediaTime(),
                        anchorX: Double(lastPinchAnchor.x),
                        anchorY: Double(lastPinchAnchor.y),
                        velocityZoomPerSec: zoomVel
                    )
                    noteInteractiveActivity()
                }
            default:
                isPinching = false
            }
        }

        @objc private func handleTwoFingerTilt(_ gr: UIPanGestureRecognizer) {
            guard let view = gr.view else { return }
            switch gr.state {
            case .began:
                isTilting = true
                pitchRamp = nil
                try? controller.stopFlight()
                lastTiltTranslation = gr.translation(in: view)
                onUserInteraction?()
                noteInteractiveActivity()
            case .changed:
                let cur = gr.translation(in: view)
                let dy = Double(cur.y - lastTiltTranslation.y)
                lastTiltTranslation = cur
                let curZoom = (try? controller.camera().zoom) ?? 2.5
                let maxPitch = MapLibreDamping.maxAllowedPitch(forZoom: curZoom)
                try? controller.orbitGlobe(
                    deltaBearingDeg: 0.0,
                    deltaPitchDeg: -dy * 0.24,
                    maxPitchDeg: maxPitch,
                    northLocked: isNorthLocked
                )
                noteInteractiveActivity()
                publishCameraIfChanged()
            case .ended, .cancelled:
                isTilting = false
                if let cam = try? controller.camera(), cam.pitchDeg > 0.2, cam.pitchDeg < 6.0 {
                    startPitchRamp(toPitch: 0.0, duration: 0.20)
                }
            default:
                isTilting = false
            }
        }

        @objc private func handleRotate(_ gr: UIRotationGestureRecognizer) {
            switch gr.state {
            case .began:
                isRotating = true
                bearingRamp = nil
                try? controller.stopFlight()
                lastRotationRad = 0.0
                let curBearing = (try? controller.camera().bearingDeg) ?? 0.0
                let locked = isNorthLocked
                rotationStartedNorthLocked = locked
                    || abs(MapLibreDamping.shortestSignedAngleDeg(from: 0.0, to: curBearing)) < 0.5
                rotationUnlockedDeadzone = !locked
                hapticDetent.prepare()
                onUserInteraction?()
                noteInteractiveActivity()
            case .changed:
                if !rotationUnlockedDeadzone {
                    guard abs(Double(gr.rotation)) > MapLibreDamping.northLockBreakRadians else { return }
                    rotationUnlockedDeadzone = true
                    setNorthLocked(false)
                    lastRotationRad = gr.rotation
                    return
                }
                let deltaDeg = -Double(gr.rotation - lastRotationRad) * 180.0 / .pi
                lastRotationRad = gr.rotation
                let curZoom = (try? controller.camera().zoom) ?? 2.5
                let maxPitch = MapLibreDamping.maxAllowedPitch(forZoom: curZoom)
                try? controller.orbitGlobe(
                    deltaBearingDeg: deltaDeg,
                    deltaPitchDeg: 0.0,
                    maxPitchDeg: maxPitch,
                    northLocked: false
                )
                noteInteractiveActivity()
                publishCameraIfChanged()
            case .ended, .cancelled:
                isRotating = false
                if let cam = try? controller.camera() {
                    let distFromNorth = abs(MapLibreDamping.shortestSignedAngleDeg(from: 0.0, to: cam.bearingDeg))
                    let snapThreshold = rotationStartedNorthLocked
                        ? MapLibreDamping.northSnapThresholdLockedDeg
                        : MapLibreDamping.northSnapThresholdUnlockedDeg
                    if distFromNorth > 0.1, distFromNorth <= snapThreshold {
                        hapticDetent.impactOccurred()
                        startBearingRamp(to: 0.0, duration: 0.30, lockNorthOnFinish: true)
                    }
                }
            default:
                isRotating = false
            }
        }

        @objc private func handleDoubleTap(_ gr: UITapGestureRecognizer) {
            guard gr.state == .ended, let view = gr.view else { return }
            let pt = gr.location(in: view)
            cancelAllMotion()
            try? controller.stopFlight()
            onUserInteraction?()
            zoomRamp = ZoomRampState(
                startTime: CACurrentMediaTime(),
                duration: 0.26,
                anchorX: Double(pt.x),
                anchorY: Double(pt.y),
                totalDeltaZoom: 1.0
            )
            noteInteractiveActivity()
        }

        @objc private func handleTwoFingerTap(_ gr: UITapGestureRecognizer) {
            guard gr.state == .ended, let view = gr.view else { return }
            let pt = gr.location(in: view)
            cancelAllMotion()
            try? controller.stopFlight()
            onUserInteraction?()
            zoomRamp = ZoomRampState(
                startTime: CACurrentMediaTime(),
                duration: 0.26,
                anchorX: Double(pt.x),
                anchorY: Double(pt.y),
                totalDeltaZoom: -1.0
            )
            noteInteractiveActivity()
        }

        @objc private func handleSingleTap(_ gr: UITapGestureRecognizer) {
            guard gr.state == .ended, let view = gr.view else { return }
            cancelAllMotion()
            let pt = gr.location(in: view)
            if let json = try? controller.queryRenderedFeaturesJson(
                minX: Double(pt.x) - 14.0,
                minY: Double(pt.y) - 14.0,
                maxX: Double(pt.x) + 14.0,
                maxY: Double(pt.y) + 14.0,
                optionsJson: nil
            ),
               let data = json.data(using: .utf8),
               let array = try? JSONSerialization.jsonObject(with: data) as? [[String: Any]],
               !array.isEmpty
            {
                hapticDetent.impactOccurred()
                onTapFeatures?(json)
            } else {
                onTapBlankMap?()
            }
        }
    }
}
#endif

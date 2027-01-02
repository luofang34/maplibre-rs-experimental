import Metal
import MetalKit
import SwiftUI

#if os(iOS)
import UIKit

/// Imperative bridge allowing SwiftUI controls (e.g., CompassRose, 2D/3D level pill) to trigger
/// Rust-driven cubic pitch and underdamped spring bearing ramps inside `MapLibreView`.
@MainActor
public final class MapLibreGestureBridge {
    fileprivate weak var coordinator: MapLibreView.Coordinator?
    public var northLocked: Bool = true

    public init(northLocked: Bool = true) {
        self.northLocked = northLocked
    }

    /// Smoothly animates camera pitch to `pitchDeg` using Rust's cubic ease-in-out ramp.
    public func animatePitch(to pitchDeg: Double, duration: CFTimeInterval = 0.28) {
        coordinator?.startPitchRamp(toPitch: pitchDeg, duration: duration)
    }

    /// Smoothly animates camera bearing to `bearingDeg` using Rust's underdamped spring curve.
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

/// Thin zero-copy SwiftUI Metal map view presenting `MapController` directly through a shared
/// Metal command queue. All camera damping, coasting, spring bearing snaps, and north-lock
/// physics live in Rust (`MapController`).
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
        private let northLock: NorthLockConfig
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

        private var isUserGestureActive: Bool {
            isPanning || isPinching || isRotating || isTilting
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
            self.northLock = controller.northLockConfig()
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

            let pan = UIPanGestureRecognizer(target: self, action: #selector(handlePan(_:)))
            pan.minimumNumberOfTouches = 1
            pan.maximumNumberOfTouches = 1
            pan.delegate = self

            let tilt = UIPanGestureRecognizer(target: self, action: #selector(handleTwoFingerTilt(_:)))
            tilt.minimumNumberOfTouches = 2
            tilt.maximumNumberOfTouches = 2
            tilt.delegate = self

            let pinch = UIPinchGestureRecognizer(target: self, action: #selector(handlePinch(_:)))
            pinch.delegate = self

            let rotate = UIRotationGestureRecognizer(target: self, action: #selector(handleRotate(_:)))
            rotate.delegate = self

            let doubleTap = UITapGestureRecognizer(target: self, action: #selector(handleDoubleTap(_:)))
            doubleTap.numberOfTapsRequired = 2
            doubleTap.numberOfTouchesRequired = 1

            let twoFingerTap = UITapGestureRecognizer(target: self, action: #selector(handleTwoFingerTap(_:)))
            twoFingerTap.numberOfTapsRequired = 1
            twoFingerTap.numberOfTouchesRequired = 2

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
            let isMulti: (UIGestureRecognizer) -> Bool = { gr in
                if gr is UIPinchGestureRecognizer || gr is UIRotationGestureRecognizer { return true }
                if let pan = gr as? UIPanGestureRecognizer, pan.minimumNumberOfTouches == 2 { return true }
                return false
            }
            return isMulti(gestureRecognizer) && isMulti(otherGestureRecognizer)
        }

        public func mtkView(_ view: MTKView, drawableSizeWillChange size: CGSize) {
            let w = UInt32(max(size.width.rounded(), 1))
            let h = UInt32(max(size.height.rounded(), 1))
            try? controller.resize(width: w, height: h, pixelRatio: Double(view.contentScaleFactor))
            noteInteractiveActivity()
        }

        func cancelAllMotion() {
            controller.cancelMotion()
        }

        func startPitchRamp(toPitch targetPitch: Double, duration: CFTimeInterval = 0.28) {
            try? controller.startPitchRamp(
                nowSecs: CACurrentMediaTime(),
                durationSecs: duration,
                targetPitchDeg: targetPitch,
                northLocked: isNorthLocked
            )
            noteInteractiveActivity()
        }

        func startBearingRamp(
            to targetDeg: Double,
            duration: CFTimeInterval = 0.34,
            lockNorthOnFinish: Bool
        ) {
            try? controller.startBearingRamp(
                nowSecs: CACurrentMediaTime(),
                durationSecs: duration,
                targetBearingDeg: targetDeg,
                lockNorthOnFinish: lockNorthOnFinish
            )
            noteInteractiveActivity()
        }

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

            let motion = try? controller.stepMotion(nowSecs: now, northLocked: isNorthLocked)
            if motion?.lockedNorth == true {
                setNorthLocked(true)
            }
            let steppedMotion = motion?.moved ?? false
            let activeMotion = motion?.active ?? false
            if steppedMotion || isUserGestureActive {
                publishCameraIfChanged()
            }

            let needsRedraw = (try? controller.needsRedraw()) ?? false
            let hasReady = (try? controller.hasReadyWork()) ?? false
            let shouldDraw = steppedMotion || isUserGestureActive || needsRedraw || hasReady

            let settleWindowActive = (now - lastActiveInteractionTime) < 0.35
            let desiredFps: Int
            if isUserGestureActive || activeMotion {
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
                if !held { panAnchor = nil }
                lastPanLocation = cur
                noteInteractiveActivity()
                publishCameraIfChanged()
            case .ended:
                isPanning = false
                panAnchor = nil
                let vel = gr.velocity(in: view)
                if controller.startPanCoast(
                    nowSecs: CACurrentMediaTime(),
                    anchorX: Double(cur.x),
                    anchorY: Double(cur.y),
                    vx: Double(vel.x),
                    vy: Double(vel.y)
                ) {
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
                let maxPitch = controller.maxAllowedPitch(zoom: curZoom + log2(ratio), ceilingDeg: 75.0)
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
                    let zoomVel = (scaleVel / Double(gr.scale)) / log(2.0)
                    if controller.startZoomCoast(
                        nowSecs: CACurrentMediaTime(),
                        anchorX: Double(lastPinchAnchor.x),
                        anchorY: Double(lastPinchAnchor.y),
                        velocityZoomPerSec: zoomVel
                    ) {
                        noteInteractiveActivity()
                    }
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
                try? controller.stopFlight()
                lastTiltTranslation = gr.translation(in: view)
                onUserInteraction?()
                noteInteractiveActivity()
            case .changed:
                let cur = gr.translation(in: view)
                let dy = Double(cur.y - lastTiltTranslation.y)
                lastTiltTranslation = cur
                let curZoom = (try? controller.camera().zoom) ?? 2.5
                let maxPitch = controller.maxAllowedPitch(zoom: curZoom, ceilingDeg: 75.0)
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
                try? controller.stopFlight()
                lastRotationRad = 0.0
                let curBearing = (try? controller.camera().bearingDeg) ?? 0.0
                let locked = isNorthLocked
                rotationStartedNorthLocked = locked
                    || abs(controller.shortestSignedAngleDeg(fromDeg: 0.0, toDeg: curBearing)) < 0.5
                rotationUnlockedDeadzone = !locked
                hapticDetent.prepare()
                onUserInteraction?()
                noteInteractiveActivity()
            case .changed:
                if !rotationUnlockedDeadzone {
                    guard abs(Double(gr.rotation)) > northLock.breakRadians else { return }
                    rotationUnlockedDeadzone = true
                    setNorthLocked(false)
                    lastRotationRad = gr.rotation
                    return
                }
                let deltaDeg = -Double(gr.rotation - lastRotationRad) * 180.0 / .pi
                lastRotationRad = gr.rotation
                let curZoom = (try? controller.camera().zoom) ?? 2.5
                let maxPitch = controller.maxAllowedPitch(zoom: curZoom, ceilingDeg: 75.0)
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
                    let distFromNorth = abs(controller.shortestSignedAngleDeg(fromDeg: 0.0, toDeg: cam.bearingDeg))
                    let snapThreshold = rotationStartedNorthLocked
                        ? northLock.snapThresholdLockedDeg
                        : northLock.snapThresholdUnlockedDeg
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
            try? controller.stopFlight()
            onUserInteraction?()
            controller.startZoomRamp(
                nowSecs: CACurrentMediaTime(),
                durationSecs: 0.26,
                anchorX: Double(pt.x),
                anchorY: Double(pt.y),
                totalDeltaZoom: 1.0
            )
            noteInteractiveActivity()
        }

        @objc private func handleTwoFingerTap(_ gr: UITapGestureRecognizer) {
            guard gr.state == .ended, let view = gr.view else { return }
            let pt = gr.location(in: view)
            try? controller.stopFlight()
            onUserInteraction?()
            controller.startZoomRamp(
                nowSecs: CACurrentMediaTime(),
                durationSecs: 0.26,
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

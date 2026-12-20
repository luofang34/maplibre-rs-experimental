import Metal
import MetalKit
import SwiftUI

#if os(iOS)
import UIKit

/// Resize-safe SwiftUI map view presenting `MapController` directly through a shared Metal command
/// queue with zero CPU pixel readback.
public struct MapLibreView: UIViewRepresentable {
    public let controller: MapController
    public var onTapFeatures: ((String) -> Void)?

    public init(controller: MapController, onTapFeatures: ((String) -> Void)? = nil) {
        self.controller = controller
        self.onTapFeatures = onTapFeatures
    }

    public func makeCoordinator() -> Coordinator {
        Coordinator(controller: controller, onTapFeatures: onTapFeatures)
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
        return view
    }

    public func updateUIView(_ uiView: MTKView, context: Context) {
        context.coordinator.onTapFeatures = onTapFeatures
    }

    public final class Coordinator: NSObject, MTKViewDelegate, UIGestureRecognizerDelegate {
        private let controller: MapController
        var onTapFeatures: ((String) -> Void)?
        private var commandQueue: MTLCommandQueue?
        private var lastFrameTime: CFTimeInterval = CACurrentMediaTime()
        private var lastPanPoint: CGPoint = .zero
        private var lastPinchScale: CGFloat = 1.0
        private var lastRotation: CGFloat = 0.0
        private weak var mtkView: MTKView?

        init(controller: MapController, onTapFeatures: ((String) -> Void)?) {
            self.controller = controller
            self.onTapFeatures = onTapFeatures
            super.init()
            let queueAddr = (try? controller.metalCommandQueueAddress()) ?? 0
            if queueAddr != 0, let raw = UnsafeMutableRawPointer(bitPattern: UInt(queueAddr)) {
                self.commandQueue = Unmanaged<MTLCommandQueue>.fromOpaque(raw).takeUnretainedValue()
            }
        }

        func attach(to view: MTKView) {
            self.mtkView = view
            if let device = commandQueue?.device {
                view.device = device
            } else {
                view.device = MTLCreateSystemDefaultDevice()
            }

            let pan = UIPanGestureRecognizer(target: self, action: #selector(handlePan(_:)))
            let pinch = UIPinchGestureRecognizer(target: self, action: #selector(handlePinch(_:)))
            let rotate = UIRotationGestureRecognizer(target: self, action: #selector(handleRotate(_:)))
            let tap = UITapGestureRecognizer(target: self, action: #selector(handleTap(_:)))
            pan.delegate = self
            pinch.delegate = self
            rotate.delegate = self
            view.addGestureRecognizer(pan)
            view.addGestureRecognizer(pinch)
            view.addGestureRecognizer(rotate)
            view.addGestureRecognizer(tap)
        }

        public func gestureRecognizer(
            _ gestureRecognizer: UIGestureRecognizer,
            shouldRecognizeSimultaneouslyWith otherGestureRecognizer: UIGestureRecognizer
        ) -> Bool {
            true
        }

        public func mtkView(_ view: MTKView, drawableSizeWillChange size: CGSize) {
            let w = UInt32(max(size.width.rounded(), 1))
            let h = UInt32(max(size.height.rounded(), 1))
            let scale = Double(view.contentScaleFactor)
            try? controller.resize(width: w, height: h, pixelRatio: scale)
        }

        public func draw(in view: MTKView) {
            let now = CACurrentMediaTime()
            let dt = min(max(now - lastFrameTime, 0.0), 0.25)
            lastFrameTime = now

            guard let needsRedraw = try? controller.needsRedraw(),
                  let hasReady = try? controller.hasReadyWork(),
                  needsRedraw || hasReady
            else {
                return
            }
            guard let queue = commandQueue,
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
        }

        @objc private func handlePan(_ gr: UIPanGestureRecognizer) {
            guard let view = gr.view else { return }
            let cur = gr.translation(in: view)
            switch gr.state {
            case .began:
                lastPanPoint = cur
            case .changed:
                let dx = Double(cur.x - lastPanPoint.x)
                let dy = Double(cur.y - lastPanPoint.y)
                lastPanPoint = cur
                try? controller.panBy(dxPx: dx, dyPx: dy)
            default:
                break
            }
        }

        @objc private func handlePinch(_ gr: UIPinchGestureRecognizer) {
            guard let view = gr.view else { return }
            switch gr.state {
            case .began:
                lastPinchScale = gr.scale
            case .changed:
                let ratio = Double(gr.scale / max(lastPinchScale, 0.0001))
                lastPinchScale = gr.scale
                let deltaZoom = log2(max(ratio, 0.0001))
                let loc = gr.location(in: view)
                try? controller.zoomBy(
                    deltaZoom: deltaZoom,
                    anchorX: Double(loc.x),
                    anchorY: Double(loc.y)
                )
            default:
                break
            }
        }

        @objc private func handleRotate(_ gr: UIRotationGestureRecognizer) {
            switch gr.state {
            case .began:
                lastRotation = gr.rotation
            case .changed:
                let deltaDeg = Double(gr.rotation - lastRotation) * 180.0 / .pi
                lastRotation = gr.rotation
                try? controller.rotateBy(deltaBearingDeg: -deltaDeg)
            default:
                break
            }
        }

        @objc private func handleTap(_ gr: UITapGestureRecognizer) {
            guard let view = gr.view, let handler = onTapFeatures else { return }
            let pt = gr.location(in: view)
            if let json = try? controller.queryRenderedFeaturesJson(
                minX: Double(pt.x) - 12.0,
                minY: Double(pt.y) - 12.0,
                maxX: Double(pt.x) + 12.0,
                maxY: Double(pt.y) + 12.0,
                optionsJson: nil
            ) {
                handler(json)
            }
        }
    }
}
#endif

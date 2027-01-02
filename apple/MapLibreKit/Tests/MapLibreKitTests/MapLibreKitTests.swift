import Foundation
import Testing
@testable import MapLibreKit

struct MapLibreKitTests {
    @Test("MapController initializes Globe style on Metal and switches projections, drag, and padding")
    func globeLifecycleOnMetal() throws {
        let styleJSON = """
        {
          "version": 8,
          "projection": { "type": "globe" },
          "sky": {},
          "center": [-98.5, 39.8],
          "zoom": 2.5,
          "sources": {},
          "layers": [
            {
              "id": "bg",
              "type": "background",
              "paint": { "background-color": "#0b1420" }
            }
          ]
        }
        """
        let config = MapConfig(
            width: 256,
            height: 256,
            pixelRatio: 1.0,
            cacheDir: nil,
            maxPitchDeg: 60.0
        )
        let controller = try MapController(config: config, styleJson: styleJSON)
        let dims = controller.dimensions()
        #expect(dims.width == 256)
        #expect(dims.height == 256)

        let queueAddr = try controller.metalCommandQueueAddress()
        #expect(queueAddr != 0)
        let texAddr = try controller.renderMetalTextureAddress(dtSeconds: 0.016)
        #expect(texAddr != 0)

        let before = try controller.camera()
        try controller.dragScreen(fromX: 128.0, fromY: 128.0, toX: 168.0, toY: 112.0)
        let after = try controller.camera()
        #expect(abs(after.longitude - before.longitude) > 1e-3 || abs(after.latitude - before.latitude) > 1e-3)

        try controller.setPadding(padding: EdgePadding(top: 0.0, right: 0.0, bottom: 96.0, left: 0.0))
        try controller.setProjection(projection: .mercator)
        try controller.stepFrame(dtSeconds: 0.016)
        try controller.setProjection(projection: .verticalPerspective)
        try controller.stepFrame(dtSeconds: 0.016)
        try controller.setProjection(projection: .globe)
        try controller.stepFrame(dtSeconds: 0.016)
    }

    @Test("MapController coasts after a pan and answers pitch and heading questions")
    func cameraMotionFromSwift() throws {
        let styleJSON = """
        { "version": 8, "center": [-98.5, 39.8], "zoom": 6.0, "sources": {}, "layers": [] }
        """
        let config = MapConfig(
            width: 256,
            height: 256,
            pixelRatio: 1.0,
            cacheDir: nil,
            maxPitchDeg: 75.0
        )
        let controller = try MapController(config: config, styleJson: styleJSON)
        try controller.stepFrame(dtSeconds: 0.016)

        let before = try controller.camera()
        let started = controller.startPanCoast(
            nowSecs: 1.0,
            anchorX: 128.0,
            anchorY: 128.0,
            vx: 600.0,
            vy: 0.0
        )
        #expect(started)
        let coasting = try controller.stepMotion(nowSecs: 1.05, northLocked: true)
        #expect(coasting.moved)
        let after = try controller.camera()
        #expect(abs(after.longitude - before.longitude) > 1e-3)
        let settled = try controller.stepMotion(nowSecs: 4.0, northLocked: true)
        #expect(!settled.active)

        #expect(controller.maxAllowedPitch(zoom: 2.0, ceilingDeg: 75.0) == 0.0)
        #expect(controller.maxAllowedPitch(zoom: 6.0, ceilingDeg: 75.0) == 75.0)
        #expect(abs(controller.shortestSignedAngleDeg(fromDeg: 355.0, toDeg: 5.0) - 10.0) < 1e-9)
        #expect(controller.compassHeading(bearingDeg: 45.0).cardinal == "NE")
    }
}

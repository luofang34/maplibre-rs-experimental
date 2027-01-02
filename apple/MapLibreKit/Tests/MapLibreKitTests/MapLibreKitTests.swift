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

    @Test("MapLibreDamping matches Apple Maps 125 ms pan deceleration and FlightDeck spring curves")
    func dampingPhysicsCurves() {
        #expect(MapLibreDamping.appleSnapSpringEase(0.0) == 0.0)
        #expect(MapLibreDamping.appleSnapSpringEase(1.0) == 1.0)
        #expect(MapLibreDamping.appleSnapSpringEase(0.42) > 1.0)

        let (dx0, dy0) = MapLibreDamping.panCoastOffset(vx: 1000.0, vy: 0.0, elapsed: 0.0)
        #expect(dx0 == 0.0 && dy0 == 0.0)
        let (dxHalf, _) = MapLibreDamping.panCoastOffset(vx: 1000.0, vy: 0.0, elapsed: MapLibreDamping.panHalfLifeSeconds)
        let fullReach = 1000.0 * MapLibreDamping.panTimeConstantSeconds
        #expect(abs(dxHalf - fullReach * 0.5) < 1e-6)
        #expect(!MapLibreDamping.panCoastAtRest(vx: 1000.0, vy: 0.0, elapsed: 0.1))
        #expect(MapLibreDamping.panCoastAtRest(vx: 1000.0, vy: 0.0, elapsed: 2.0))

        #expect(MapLibreDamping.maxAllowedPitch(forZoom: 2.0) == 0.0)
        #expect(MapLibreDamping.maxAllowedPitch(forZoom: 6.0) == 75.0)
        #expect(abs(MapLibreDamping.shortestSignedAngleDeg(from: 355.0, to: 5.0) - 10.0) < 1e-9)
    }
}

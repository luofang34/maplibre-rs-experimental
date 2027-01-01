import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { MapLibreMap } from "../src/map.ts";

function makeCanvas() {
    return {
        addEventListener() {},
        removeEventListener() {},
        getBoundingClientRect() {
            return { left: 0, top: 0, width: 100, height: 100 };
        },
    };
}

function makeMockController(overrides = {}) {
    const calls = [];
    return {
        calls,
        setCameraListener() {},
        setStyleImageMissingListener() {},
        async setShadowsEnabled(enabled) {
            calls.push(["setShadowsEnabled", enabled]);
        },
        async setShadowConfig(config) {
            calls.push(["setShadowConfig", config]);
        },
        async reduceMemoryUse() {
            calls.push(["reduceMemoryUse"]);
        },
        remove() {
            calls.push(["remove"]);
        },
        ...overrides,
    };
}

test("setShadowsEnabled validates boolean and forwards to controller", async () => {
    const controller = makeMockController();
    const map = new MapLibreMap(controller, makeCanvas());

    await map.setShadowsEnabled(true);
    await map.setShadowsEnabled(false);
    assert.deepEqual(controller.calls, [
        ["setShadowsEnabled", true],
        ["setShadowsEnabled", false],
    ]);

    await assert.rejects(() => map.setShadowsEnabled(1), /boolean/);
    await assert.rejects(() => map.setShadowsEnabled("true"), /boolean/);
    await assert.rejects(() => map.setShadowsEnabled(null), /boolean/);
    assert.equal(controller.calls.length, 2);

    const unsupported = new MapLibreMap(makeMockController({ setShadowsEnabled: undefined }), makeCanvas());
    await assert.rejects(() => unsupported.setShadowsEnabled(true), /setShadowsEnabled/);
});

test("setShadowConfig validates fields, normalizes snake_case aliases, and forwards cleanly", async () => {
    const controller = makeMockController();
    const map = new MapLibreMap(controller, makeCanvas());

    await map.setShadowConfig({
        enabled: true,
        strength: 0.75,
        resolution: 1024,
        maxDistanceM: 2400,
        ambientFloor: 0.2,
    });
    await map.setShadowConfig({
        enabled: false,
        resolution: 0,
        max_distance_m: 1200,
        ambient_floor: 0.3,
    });
    await map.setShadowConfig({});

    assert.deepEqual(controller.calls, [
        [
            "setShadowConfig",
            {
                enabled: true,
                strength: 0.75,
                resolution: 1024,
                maxDistanceM: 2400,
                ambientFloor: 0.2,
            },
        ],
        [
            "setShadowConfig",
            {
                enabled: false,
                resolution: 0,
                maxDistanceM: 1200,
                ambientFloor: 0.3,
            },
        ],
        ["setShadowConfig", {}],
    ]);

    await assert.rejects(() => map.setShadowConfig(null), /object/);
    await assert.rejects(() => map.setShadowConfig([]), /object/);
    await assert.rejects(() => map.setShadowConfig({ enabled: "yes" }), /boolean/);
    await assert.rejects(() => map.setShadowConfig({ strength: -0.1 }), /strength/);
    await assert.rejects(() => map.setShadowConfig({ strength: 1.1 }), /strength/);
    await assert.rejects(() => map.setShadowConfig({ strength: Number.NaN }), /strength/);
    await assert.rejects(() => map.setShadowConfig({ resolution: -1 }), /resolution/);
    await assert.rejects(() => map.setShadowConfig({ resolution: 512.5 }), /resolution/);
    await assert.rejects(() => map.setShadowConfig({ resolution: 0x1_0000_0000 }), /resolution/);
    await assert.rejects(() => map.setShadowConfig({ maxDistanceM: 0 }), /maxDistanceM/);
    await assert.rejects(() => map.setShadowConfig({ maxDistanceM: Number.POSITIVE_INFINITY }), /maxDistanceM/);
    await assert.rejects(() => map.setShadowConfig({ ambientFloor: -0.01 }), /ambientFloor/);
    await assert.rejects(() => map.setShadowConfig({ ambientFloor: 1.5 }), /ambientFloor/);
    assert.equal(controller.calls.length, 3);

    const unsupported = new MapLibreMap(makeMockController({ setShadowConfig: undefined }), makeCanvas());
    await assert.rejects(() => unsupported.setShadowConfig({ enabled: true }), /setShadowConfig/);
});

test("reduceMemoryUse forwards cleanly and rejects when unsupported", async () => {
    const controller = makeMockController();
    const map = new MapLibreMap(controller, makeCanvas());

    await map.reduceMemoryUse();
    assert.deepEqual(controller.calls, [["reduceMemoryUse"]]);

    const unsupported = new MapLibreMap(makeMockController({ reduceMemoryUse: undefined }), makeCanvas());
    await assert.rejects(() => unsupported.reduceMemoryUse(), /reduceMemoryUse/);
});

test("generated wasm TypeScript declarations expose shadow and memory methods", async () => {
    const dts = await readFile(new URL("../src/wasm/maplibre.d.ts", import.meta.url), "utf8");
    assert.match(dts, /\bsetShadowsEnabled\s*\(/);
    assert.match(dts, /\bsetShadowConfig\s*\(/);
    assert.match(dts, /\breduceMemoryUse\s*\(/);
});

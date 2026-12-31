import assert from "node:assert/strict";
import test from "node:test";
import { MapLibreMap } from "../src/map.ts";

function makeCanvas() {
    const handlers = new Map();
    return {
        addEventListener(type, fn) {
            handlers.set(type, fn);
        },
        removeEventListener(type) {
            handlers.delete(type);
        },
        getBoundingClientRect() {
            return { left: 0, top: 0, width: 100, height: 100 };
        },
        handlers,
    };
}

function makeMockController(overrides = {}) {
    const calls = [];
    const listeners = {
        camera: null,
        missing: null,
    };
    const controller = {
        calls,
        listeners,
        setCameraListener(cb) {
            listeners.camera = cb;
            calls.push(["setCameraListener", Boolean(cb)]);
        },
        setStyleImageMissingListener(cb) {
            listeners.missing = cb;
            calls.push(["setStyleImageMissingListener", Boolean(cb)]);
        },
        async addImage(id, width, height, data, pixelRatio, sdf) {
            calls.push(["addImage", id, width, height, data, pixelRatio, sdf]);
        },
        async removeImage(id) {
            calls.push(["removeImage", id]);
        },
        async hasImage(id) {
            calls.push(["hasImage", id]);
            return id === "pin";
        },
        async listImages() {
            calls.push(["listImages"]);
            return ["badge", "pin"];
        },
        async invalidateProvidedImages(namespace) {
            calls.push(["invalidateProvidedImages", namespace]);
            return 3;
        },
        async registerSvgImage(id, svg, size, pixelRatio, sdf) {
            calls.push(["registerSvgImage", id, svg, size, pixelRatio, sdf]);
        },
        remove() {
            calls.push(["remove"]);
        },
        ...overrides,
    };
    return controller;
}

test("addImage validates inputs and forwards defaults and options", async () => {
    const controller = makeMockController();
    const map = new MapLibreMap(controller, makeCanvas());

    const rgba = new Uint8Array(2 * 1 * 4).fill(255);
    await map.addImage("pin", { width: 2, height: 1, data: rgba });
    const clamped = new Uint8ClampedArray(1 * 1 * 4);
    await map.addImage("dot", { width: 1, height: 1, data: clamped }, { pixelRatio: 2, sdf: true });

    assert.equal(controller.calls.length, 2);
    assert.deepEqual(controller.calls[0].slice(0, 4), ["addImage", "pin", 2, 1]);
    assert.ok(controller.calls[0][4] instanceof Uint8Array);
    assert.equal(controller.calls[0][4].byteLength, 8);
    assert.deepEqual(controller.calls[0].slice(5), [1, false]);

    assert.deepEqual(controller.calls[1].slice(0, 4), ["addImage", "dot", 1, 1]);
    assert.ok(controller.calls[1][4] instanceof Uint8Array);
    assert.equal(controller.calls[1][4].byteLength, 4);
    assert.deepEqual(controller.calls[1].slice(5), [2, true]);

    await assert.rejects(() => map.addImage("", { width: 1, height: 1, data: clamped }), /non-empty/);
    await assert.rejects(() => map.addImage("bad", { width: 0, height: 1, data: clamped }), /dimensions/);
    await assert.rejects(() => map.addImage("bad", { width: 1.5, height: 1, data: clamped }), /dimensions/);
    await assert.rejects(() => map.addImage("bad", { width: 4097, height: 1, data: clamped }), /dimensions/);
    await assert.rejects(() => map.addImage("bad", { width: 2, height: 1, data: clamped }), /byteLength/);
    await assert.rejects(() => map.addImage("bad", { width: 1, height: 1, data: [0, 0, 0, 0] }), /Uint8Array/);
    await assert.rejects(() => map.addImage("bad", { width: 1, height: 1, data: clamped }, { pixelRatio: 0 }), /pixelRatio/);
    await assert.rejects(() => map.addImage("bad", { width: 1, height: 1, data: clamped }, { pixelRatio: Number.NaN }), /pixelRatio/);
    await assert.rejects(() => map.addImage("bad", { width: 1, height: 1, data: clamped }, { sdf: "yes" }), /boolean/);
    assert.equal(controller.calls.length, 2);
});

test("removeImage, hasImage, listImages, invalidateProvidedImages forward cleanly", async () => {
    const controller = makeMockController();
    const map = new MapLibreMap(controller, makeCanvas());

    await map.removeImage("pin");
    assert.equal(await map.hasImage("pin"), true);
    assert.equal(await map.hasImage("missing"), false);
    assert.deepEqual(await map.listImages(), ["badge", "pin"]);
    assert.equal(await map.invalidateProvidedImages("shield"), 3);

    assert.deepEqual(controller.calls, [
        ["removeImage", "pin"],
        ["hasImage", "pin"],
        ["hasImage", "missing"],
        ["listImages"],
        ["invalidateProvidedImages", "shield"],
    ]);
});

test("registerSvgImage validates arguments and handles missing svg-sprites feature", async () => {
    const controller = makeMockController();
    const map = new MapLibreMap(controller, makeCanvas());

    await map.registerSvgImage("icon", "<svg/>", 24, { pixelRatio: 2, sdf: true });
    assert.deepEqual(controller.calls, [
        ["registerSvgImage", "icon", "<svg/>", 24, 2, true],
    ]);

    await assert.rejects(() => map.registerSvgImage("", "<svg/>", 24), /non-empty/);
    await assert.rejects(() => map.registerSvgImage("x", "", 24), /non-empty/);
    await assert.rejects(() => map.registerSvgImage("x", "<svg/>", 0), /size/);
    await assert.rejects(() => map.registerSvgImage("x", "<svg/>", 4097), /size/);
    await assert.rejects(() => map.registerSvgImage("x", "<svg/>", 16, { pixelRatio: -1 }), /pixelRatio/);

    const mapNoSvg = new MapLibreMap(makeMockController({ registerSvgImage: undefined }), makeCanvas());
    await assert.rejects(() => mapNoSvg.registerSvgImage("x", "<svg/>", 16), /svg-sprites/);
});

test("styleimagemissing attaches lazily, fans out safely, and detaches on off and remove", () => {
    const controller = makeMockController();
    const canvas = makeCanvas();
    const map = new MapLibreMap(controller, canvas);

    const seenA = [];
    const seenB = [];
    const onA = ev => {
        seenA.push(ev);
        map.off("styleimagemissing", onA);
    };
    const onB = ev => seenB.push(ev);

    map.on("styleimagemissing", onA);
    map.on("styleimagemissing", onB);
    assert.equal(controller.calls.filter(c => c[0] === "setStyleImageMissingListener").length, 1);
    assert.equal(typeof controller.listeners.missing, "function");

    controller.listeners.missing("poi:cafe");
    controller.listeners.missing("poi:park");
    assert.deepEqual(seenA, [{ type: "styleimagemissing", id: "poi:cafe" }]);
    assert.deepEqual(seenB, [
        { type: "styleimagemissing", id: "poi:cafe" },
        { type: "styleimagemissing", id: "poi:park" },
    ]);

    map.off("styleimagemissing", onB);
    assert.equal(controller.listeners.missing, null);

    map.on("styleimagemissing", onB);
    assert.equal(typeof controller.listeners.missing, "function");
    map.remove();
    assert.equal(controller.listeners.missing, null);
    assert.deepEqual(controller.calls.at(-1), ["remove"]);
});

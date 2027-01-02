import assert from "node:assert/strict";
import test from "node:test";
import {isSafariOrMobileUserAgent, selectRenderMode} from "../src/browser.ts";
import {startMainThreadController} from "../src/main-thread-client.ts";

class FakeEventTarget {
    constructor() {
        this.listeners = new Map();
    }
    addEventListener(type, fn) {
        let set = this.listeners.get(type);
        if (!set) {
            set = new Set();
            this.listeners.set(type, set);
        }
        set.add(fn);
    }
    removeEventListener(type, fn) {
        this.listeners.get(type)?.delete(fn);
    }
    dispatch(type, event = {}) {
        for (const fn of [...(this.listeners.get(type) ?? [])]) {
            fn(event);
        }
    }
    listenerCount(type) {
        return type ? (this.listeners.get(type)?.size ?? 0) : [...this.listeners.values()].reduce((a, b) => a + b.size, 0);
    }
}

class FakeCanvas extends FakeEventTarget {
    constructor(width = 400, height = 300) {
        super();
        this.clientWidth = width;
        this.clientHeight = height;
        this.tabIndex = -1;
        this.rect = {left: 10, top: 20, width, height};
        this.transferred = false;
        this.focused = false;
        this.captured = [];
    }
    getBoundingClientRect() {
        return this.rect;
    }
    focus() {
        this.focused = true;
    }
    setPointerCapture(id) {
        this.captured.push(id);
    }
    transferControlToOffscreen() {
        this.transferred = true;
        throw new Error("should never transfer canvas in main-thread mode");
    }
}

class FakeWorker {
    constructor() {
        this.posted = [];
        this.terminated = false;
        this.onmessage = null;
    }
    postMessage(msg) {
        this.posted.push(msg);
    }
    terminate() {
        this.terminated = true;
    }
}

function withEnvGlobals(overrides, fn) {
    const saved = {};
    for (const key of Object.keys(overrides)) {
        saved[key] = Object.prototype.hasOwnProperty.call(globalThis, key)
            ? {exists: true, value: globalThis[key]}
            : {exists: false};
        globalThis[key] = overrides[key];
    }
    const restore = () => {
        for (const key of Object.keys(overrides)) {
            if (saved[key].exists) globalThis[key] = saved[key].value;
            else delete globalThis[key];
        }
    };
    return Promise.resolve().then(fn).finally(restore);
}

test("isSafariOrMobileUserAgent detects Safari, iOS, iPadOS desktop UA, and Android without matching desktop Chrome/Firefox/Edge", () => {
    assert.equal(isSafariOrMobileUserAgent("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15"), true);
    assert.equal(isSafariOrMobileUserAgent("Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 Mobile/15E148 Safari/604.1"), true);
    assert.equal(isSafariOrMobileUserAgent("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 Safari/605.1.15", 5), true);
    assert.equal(isSafariOrMobileUserAgent("Mozilla/5.0 (Linux; Android 15; Pixel 9) AppleWebKit/537.36 Chrome/131.0.0.0 Mobile Safari/537.36"), true);
    assert.equal(isSafariOrMobileUserAgent("Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"), false);
    assert.equal(isSafariOrMobileUserAgent("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0"), false);
    assert.equal(isSafariOrMobileUserAgent("Mozilla/5.0 (Macintosh; Intel Mac OS X 14.0; rv:132.0) Gecko/20100101 Firefox/132.0"), false);
    assert.equal(isSafariOrMobileUserAgent(""), false);
});

test("selectRenderMode honors default worker, explicit overrides, auto UA, and missing OffscreenCanvas", () => {
    const chromeUa = "Mozilla/5.0 (X11; Linux x86_64) Chrome/131.0.0.0 Safari/537.36";
    const safariUa = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) Version/18.0 Safari/605.1.15";
    const androidUa = "Mozilla/5.0 (Linux; Android 15) Chrome/131.0.0.0 Mobile Safari/537.36";
    const iPadDesktopUa = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) Chrome/131.0.0.0 Safari/537.36";

    assert.equal(selectRenderMode({canTransferOffscreen: true, userAgent: safariUa}), "worker");
    assert.equal(selectRenderMode({requested: "worker", canTransferOffscreen: true, userAgent: androidUa}), "worker");
    assert.equal(selectRenderMode({requested: "main-thread", canTransferOffscreen: true, userAgent: chromeUa}), "main-thread");
    assert.equal(selectRenderMode({requested: "worker", canTransferOffscreen: false, userAgent: chromeUa}), "main-thread");
    assert.equal(selectRenderMode({requested: "auto", canTransferOffscreen: true, userAgent: chromeUa}), "worker");
    assert.equal(selectRenderMode({requested: "auto", canTransferOffscreen: true, userAgent: safariUa}), "main-thread");
    assert.equal(selectRenderMode({requested: "auto", canTransferOffscreen: true, userAgent: androidUa}), "main-thread");
    assert.equal(selectRenderMode({requested: "auto", canTransferOffscreen: true, userAgent: iPadDesktopUa, maxTouchPoints: 5}), "main-thread");
});

test("startMainThreadController runs directly on HTMLCanvasElement, wires PMTiles/events/resize, and cleans up fully", async () => {
    const fakeWindow = new FakeEventTarget();
    fakeWindow.devicePixelRatio = 2;
    const fakeDoc = new FakeEventTarget();
    fakeDoc.visibilityState = "visible";
    let roCallback = null;
    let roDisconnected = false;
    class FakeResizeObserver {
        constructor(cb) { roCallback = cb; }
        observe() {}
        disconnect() { roDisconnected = true; }
    }
    const fetchCalls = [];
    const savedRange = globalThis.__maplibrePmtilesRange;
    const savedInvalidate = globalThis.__maplibrePmtilesInvalidate;

    await withEnvGlobals({
        MULTITHREADED: false,
        window: fakeWindow,
        document: fakeDoc,
        ResizeObserver: FakeResizeObserver,
        location: {href: "https://example.test/"},
        fetch: async (url, init) => {
            fetchCalls.push({url, headers: init?.headers});
            return new Response(new Uint8Array([1, 2, 3, 4]), {status: 206, statusText: "Partial Content"});
        },
    }, async () => {
        const canvas = new FakeCanvas(400, 300);
        const workers = [];
        const calls = [];
        let tornDown = false;
        let controllerFreed = false;
        let runnerDestroyed = false;
        let runnerFreed = false;
        const innerController = {
            getCamera: async () => ({center: [1, 2], zoom: 3, bearing: 0, pitch: 0}),
            setCameraListener: cb => calls.push(["cameraListener", cb]),
            setStyleImageMissingListener: cb => calls.push(["missingListener", cb]),
            reduceMemoryUse: async () => { calls.push(["reduceMemoryUse"]); },
            free: () => { controllerFreed = true; },
        };
        const fakeRunner = {
            controller: () => innerController,
            resize: (...args) => calls.push(["resize", ...args]),
            modifiers: (...args) => calls.push(["mods", ...args]),
            pointer_button: (...args) => calls.push(["pbtn", ...args]),
            pointer_move: (...args) => calls.push(["pmove", ...args]),
            mouse_wheel: (...args) => calls.push(["wheel", ...args]),
            touch: (...args) => calls.push(["touch", ...args]),
            key: (...args) => calls.push(["key", ...args]),
            set_hud_visible: v => calls.push(["hud", v]),
            destroy: () => { runnerDestroyed = true; },
            free: () => { runnerFreed = true; },
        };
        const fakeModule = {
            seed_preloaded_asset: () => {},
            run_maplibre_offscreen: async (c, w, h, dpr, acquirePort, style) => {
                assert.equal(c, canvas);
                assert.deepEqual([w, h, dpr], [800, 600, 2]);
                assert.equal(style, "{\"version\":8}");
                assert.ok(acquirePort());
                return fakeRunner;
            },
        };
        const fakeMainWasm = {kind: "main"};
        const fakeWorkerWasm = {kind: "worker"};

        const ctrl = await startMainThreadController({
            canvas,
            wasmPath: fakeMainWasm,
            workerWasmPath: "https://example.test/worker.wasm",
            workerPath: undefined,
            styleJson: "{\"version\":8}",
            imageProviderModules: [],
            createPoolWorker: () => {
                const w = new FakeWorker();
                workers.push(w);
                return w;
            },
            maplibreModule: fakeModule,
            initializeWasmFn: async () => ({memory: {}}),
            compileWasmModuleFn: async src => src === fakeMainWasm ? fakeMainWasm : fakeWorkerWasm,
            onTeardown: () => { tornDown = true; },
        });

        assert.equal(canvas.transferred, false);
        assert.ok(workers.length >= 4);
        assert.equal(workers[0].posted[0].type, "wasm_init");
        assert.equal(workers[0].posted[0].pmtilesBroker, true);

        assert.equal(typeof globalThis.__maplibrePmtilesRange, "function");
        const rangeRes = await globalThis.__maplibrePmtilesRange("https://tiles.test/a.pmtiles", 0, 4, []);
        assert.equal(rangeRes.status, 206);
        assert.equal(fetchCalls.length, 1);

        workers[0].onmessage({data: {type: "pmtiles_range_req", reqId: 7, url: "https://tiles.test/a.pmtiles", offset: 0, length: 4, headers: []}});
        await new Promise(r => queueMicrotask(r));
        await new Promise(r => queueMicrotask(r));
        assert.ok(workers[0].posted.some(m => m.type === "pmtiles_range_res" && m.reqId === 7 && m.ok));

        const cam = await ctrl.getCamera();
        assert.deepEqual(cam.center, [1, 2]);
        ctrl.setHudVisible(false);
        await ctrl.reduceMemoryUse();

        canvas.dispatch("pointerdown", {pointerType: "mouse", pointerId: 1, button: 0, clientX: 25, clientY: 50, shiftKey: true, altKey: false, ctrlKey: false, metaKey: false});
        canvas.dispatch("pointermove", {pointerType: "mouse", clientX: 30, clientY: 55});
        canvas.dispatch("pointerup", {pointerType: "mouse", button: 0, clientX: 30, clientY: 55});
        canvas.dispatch("wheel", {clientX: 40, clientY: 60, deltaX: 1, deltaY: -12, deltaMode: 0, shiftKey: false, altKey: false, ctrlKey: false, metaKey: false, preventDefault() {}});
        canvas.dispatch("touchstart", {changedTouches: [{identifier: 9, clientX: 20, clientY: 35}]});
        canvas.dispatch("keydown", {key: "w", shiftKey: false, altKey: false, ctrlKey: false, metaKey: false});
        canvas.clientWidth = 500;
        canvas.rect = {left: 0, top: 0, width: 500, height: 300};
        roCallback();

        assert.deepEqual(calls.find(c => c[0] === "hud"), ["hud", false]);
        assert.deepEqual(calls.find(c => c[0] === "pbtn"), ["pbtn", 0, true, 15, 30]);
        assert.deepEqual(calls.find(c => c[0] === "pmove"), ["pmove", 20, 35]);
        assert.deepEqual(calls.find(c => c[0] === "wheel"), ["wheel", 1, -12, 0, false, false, false]);
        assert.deepEqual(calls.find(c => c[0] === "touch"), ["touch", 9, 0, 10, 15]);
        assert.deepEqual(calls.find(c => c[0] === "key"), ["key", "w", true]);
        assert.deepEqual(calls.find(c => c[0] === "resize"), ["resize", 1000, 600, 2]);
        assert.ok(calls.some(c => c[0] === "reduceMemoryUse"));

        ctrl.remove();
        ctrl.remove();
        assert.equal(tornDown, true);
        assert.equal(controllerFreed, true);
        assert.equal(runnerDestroyed, true);
        assert.equal(runnerFreed, true);
        assert.equal(roDisconnected, true);
        assert.equal(canvas.listenerCount(), 0);
        assert.ok(workers.every(w => w.terminated));
        assert.equal(globalThis.__maplibrePmtilesRange, savedRange);
        assert.equal(globalThis.__maplibrePmtilesInvalidate, savedInvalidate);
    });
});

test("startMainThreadController overlaps async style fetch via run_maplibre_offscreen_deferred", async () => {
    await withEnvGlobals({
        MULTITHREADED: false,
        location: {href: "https://example.test/"},
    }, async () => {
        const canvas = new FakeCanvas(200, 100);
        const workers = [];
        let deferredCalled = false;
        let receivedStyle = null;
        const fakeModule = {
            run_maplibre_offscreen_deferred: async (_c, w, h, dpr, acquirePort, stylePromise) => {
                deferredCalled = true;
                assert.deepEqual([w, h, dpr], [200, 100, 1]);
                assert.ok(acquirePort());
                receivedStyle = await stylePromise;
                return {
                    controller: () => ({free() {}}),
                    destroy() {},
                    free() {},
                };
            },
        };
        const ctrl = await startMainThreadController({
            canvas,
            wasmPath: {kind: "main"},
            workerWasmPath: "https://example.test/worker.wasm",
            workerPath: undefined,
            styleJson: Promise.resolve("{\"version\":8,\"name\":\"deferred\"}"),
            imageProviderModules: [],
            createPoolWorker: () => {
                const w = new FakeWorker();
                workers.push(w);
                return w;
            },
            maplibreModule: fakeModule,
            initializeWasmFn: async () => ({memory: {}}),
            compileWasmModuleFn: async src => src,
        });
        assert.equal(deferredCalled, true);
        assert.equal(receivedStyle, "{\"version\":8,\"name\":\"deferred\"}");
        ctrl.remove();
        assert.ok(workers.every(w => w.terminated));
    });
});

test("startMainThreadController in multithreaded mode binds ports, shares memory, and skips PMTiles broker/worker wasm", async () => {
    const savedRange = globalThis.__maplibrePmtilesRange;
    await withEnvGlobals({
        MULTITHREADED: true,
        MT_INITIAL_MEMORY_PAGES: 32,
        MT_MAX_MEMORY_PAGES: 16384,
        location: {href: "https://example.test/"},
    }, async () => {
        const canvas = new FakeCanvas(320, 240);
        const workers = [];
        const compiledSources = [];
        const fakeMainWasm = {kind: "main-mt"};
        let capturedMemory = null;
        const fakeModule = {
            run_maplibre_offscreen: async (c, w, h, dpr, acquirePort) => {
                assert.equal(c, canvas);
                assert.deepEqual([w, h, dpr], [320, 240, 1]);
                assert.ok(acquirePort());
                return {
                    controller: () => ({free() {}}),
                    destroy() {},
                    free() {},
                };
            },
        };
        const ctrl = await startMainThreadController({
            canvas,
            wasmPath: fakeMainWasm,
            workerWasmPath: "https://example.test/should-not-compile.wasm",
            workerPath: undefined,
            styleJson: "{\"version\":8}",
            imageProviderModules: [],
            createPoolWorker: () => {
                const w = new FakeWorker();
                workers.push(w);
                return w;
            },
            maplibreModule: fakeModule,
            initializeWasmFn: async (_mod, memory) => {
                capturedMemory = memory;
                return {memory: memory ?? {kind: "fallback"}};
            },
            compileWasmModuleFn: async src => {
                compiledSources.push(src);
                return src;
            },
        });

        assert.deepEqual(compiledSources, [fakeMainWasm]);
        assert.equal(globalThis.__maplibrePmtilesRange, savedRange);
        assert.ok(workers.length >= 1);
        for (const w of workers) {
            assert.equal(w.posted[0].type, "bind_port");
            assert.ok(w.posted[0].port);
            assert.equal(w.posted[1].type, "wasm_init");
            assert.equal(w.posted[1].module, fakeMainWasm);
            assert.ok(w.posted[1].memory);
            if (capturedMemory) {
                assert.equal(w.posted[1].memory, capturedMemory);
            }
        }
        ctrl.remove();
        assert.ok(workers.every(w => w.terminated));
    });
});

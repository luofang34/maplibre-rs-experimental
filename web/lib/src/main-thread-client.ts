import type {MapController} from "./wasm/maplibre";
import {
    attachCanvasDomListeners,
    broadcastArrayBuffer,
    broadcastSpriteRgba,
    compileWasmModule,
    createTileWorkerCluster,
    measureCanvas,
} from "./canvas-client-shared.mjs";
import {createPmtilesMetadataBroker} from "./pmtiles-broker.mjs";
import {preloadStyleAssets} from "./style-preload.mjs";

type WasmModuleSource = string | WebAssembly.Module | Promise<WebAssembly.Module> | undefined;

export interface MainThreadStartArgs {
    canvas: HTMLCanvasElement;
    wasmPath: WasmModuleSource;
    workerWasmPath?: WasmModuleSource;
    workerPath: string | undefined;
    styleJson?: string | Promise<string | undefined>;
    styleAbort?: AbortController;
    imageProviderModules: string[];
    createPoolWorker: () => Worker;
    prewarmedPoolWorkers?: Worker[];
    maplibreModule?: Record<string, any>;
    initializeWasmFn?: (source: WasmModuleSource, memory?: WebAssembly.Memory, primary?: boolean) => Promise<any>;
    compileWasmModuleFn?: (source: WasmModuleSource) => Promise<WebAssembly.Module>;
    onTeardown?: () => void;
}

type PmtilesBroker = ReturnType<typeof createPmtilesMetadataBroker>;
let pmtilesRefCount = 0;
let activeBroker: PmtilesBroker | null = null;
let prevPmtilesRange: unknown;
let prevPmtilesInvalidate: unknown;

const acquireMainThreadBroker = (): PmtilesBroker => {
    const g = globalThis as Record<string, unknown>;
    if (pmtilesRefCount === 0) {
        activeBroker = createPmtilesMetadataBroker();
        prevPmtilesRange = g.__maplibrePmtilesRange;
        prevPmtilesInvalidate = g.__maplibrePmtilesInvalidate;
        const broker = activeBroker;
        g.__maplibrePmtilesRange = (url: string, offset: number, length: number, headers?: Array<[string, string]>) =>
            broker.requestRange({url, offset, length, headers: Array.isArray(headers) ? headers : []});
        g.__maplibrePmtilesInvalidate = (url: string) => broker.invalidate(url);
    }
    pmtilesRefCount++;
    return activeBroker!;
};

const releaseMainThreadBroker = (broker: PmtilesBroker) => {
    if (pmtilesRefCount <= 0) return;
    pmtilesRefCount--;
    if (pmtilesRefCount === 0) {
        const g = globalThis as Record<string, unknown>;
        if (prevPmtilesRange === undefined) delete g.__maplibrePmtilesRange;
        else g.__maplibrePmtilesRange = prevPmtilesRange;
        if (prevPmtilesInvalidate === undefined) delete g.__maplibrePmtilesInvalidate;
        else g.__maplibrePmtilesInvalidate = prevPmtilesInvalidate;
        broker.clear();
        activeBroker = null;
        prevPmtilesRange = undefined;
        prevPmtilesInvalidate = undefined;
    }
};

/** Starts the map directly on a main-thread `<canvas>` with off-thread tile workers. */
export const startMainThreadController = async ({
    canvas,
    wasmPath,
    workerWasmPath,
    workerPath,
    styleJson,
    styleAbort,
    imageProviderModules,
    createPoolWorker,
    prewarmedPoolWorkers,
    maplibreModule,
    initializeWasmFn,
    compileWasmModuleFn = compileWasmModule,
    onTeardown,
}: MainThreadStartArgs): Promise<MapController> => {
    if (!maplibreModule || !initializeWasmFn) {
        throw new Error("Main-thread controller requires maplibreModule and initializeWasmFn.");
    }
    const cleanupFns: Array<() => void> = [];
    const pmtilesBroker = !MULTITHREADED ? acquireMainThreadBroker() : null;
    let closed = false;
    let runner: any = null;
    let controller: any = null;

    const cluster = createTileWorkerCluster({
        workerPath,
        imageProviderModules,
        createPoolWorker,
        prewarmedPoolWorkers,
        isClosed: () => closed,
        onWorkerMessage: !MULTITHREADED
            ? (msg, worker, reply) => {
                  pmtilesBroker?.handleWorkerMessage(msg, (payload, transfer) => {
                      reply(worker, payload, transfer);
                  });
              }
            : null,
    });
    const stPool = cluster.stPool;

    const teardown = () => {
        if (closed) return;
        closed = true;
        styleAbort?.abort();
        for (const fn of cleanupFns.splice(0)) fn();
        if (controller) {
            controller.setCameraListener?.(null);
            controller.setStyleImageMissingListener?.(null);
            controller.setArenaCameraListener?.(null);
            controller.setArenaTelemetryListener?.(null);
            controller.free?.();
            controller = null;
        }
        if (runner) {
            runner.destroy?.();
            runner.free?.();
            runner = null;
        }
        cluster.terminate();
        if (!MULTITHREADED && pmtilesBroker) releaseMainThreadBroker(pmtilesBroker);
        onTeardown?.();
    };

    try {
        const initial = measureCanvas(canvas);
        const isThenable = styleJson != null && typeof (styleJson as Promise<string | undefined>).then === "function";
        const stylePromise = isThenable ? Promise.resolve(styleJson) : Promise.resolve(styleJson as string | undefined);
        stylePromise.catch(() => {});

        let wasmReady = false;
        const pendingSeeds: Array<() => void> = [];
        const seedMain = (fn: () => void) => {
            if (closed) return;
            if (wasmReady) fn();
            else pendingSeeds.push(fn);
        };
        const seedAsset = (url: string, buf: ArrayBuffer | null) => {
            if (!buf) return;
            const bytes = new Uint8Array(buf);
            seedMain(() => maplibreModule.seed_preloaded_asset?.(url, bytes));
        };

        stylePromise.then(resolved => {
            if (closed || !resolved) return;
            const targets = () => MULTITHREADED ? cluster.tileWorkers : (stPool?.activeWorkers() ?? []);
            const onSymbolAsset = (url: string, buf: ArrayBuffer | null) => {
                if (MULTITHREADED) seedAsset(url, buf);
                else if (!closed) broadcastArrayBuffer(targets(), "preload_asset", url, buf);
            };
            preloadStyleAssets(resolved, {
                pixelRatio: initial.scaleFactor,
                signal: styleAbort?.signal,
                onBegin: plan => {
                    if (closed || MULTITHREADED) return;
                    const urls = [...plan.spriteJsonUrls, ...plan.spritePngUrls, ...plan.glyphUrls];
                    if (urls.length) for (const w of targets()) w.postMessage({type: "preload_begin", urls});
                },
                onTileJson: seedAsset,
                onSpriteJson: onSymbolAsset,
                onGlyph: onSymbolAsset,
                onSpriteImage: (url, payload) => {
                    if (MULTITHREADED) {
                        seedMain(() => maplibreModule.seed_preloaded_sprite_rgba?.(url, payload.width, payload.height, payload.rgba));
                    } else if (!closed) {
                        broadcastSpriteRgba(targets(), url, payload);
                    }
                },
                onSpritePngRaw: (url, buf) => {
                    if (!MULTITHREADED && !closed) broadcastArrayBuffer(targets(), "preload_asset", url, buf);
                },
            }).catch(() => {});
        }).catch(() => {});

        const mainModulePromise = compileWasmModuleFn(wasmPath);
        const workerReady = cluster.initStWorkers(workerWasmPath, compileWasmModuleFn);

        const mainModule = await mainModulePromise;
        if (closed) return teardown() as never;
        const wasm = await initializeWasmFn(mainModule, cluster.sharedMemory, true);
        if (closed) return teardown() as never;
        const activeMemory = cluster.sharedMemory ?? wasm?.memory;
        cluster.setMainWasm(mainModule, activeMemory);
        wasmReady = true;
        for (const seed of pendingSeeds.splice(0)) seed();

        const ports = cluster.takePorts();
        let nextPort = 0;
        const acquirePort = () => {
            const idx = nextPort++;
            if (idx >= ports.length) return undefined;
            const port = ports[idx];
            if (MULTITHREADED && idx >= cluster.eagerWorkerCount) {
                cluster.dormantSlots?.activate(idx);
                if (!cluster.sharedMemory && activeMemory) {
                    port.postMessage({type: "wasm_init", module: mainModule, memory: activeMemory});
                }
            }
            return port;
        };
        if (MULTITHREADED) {
            cluster.initMtWorkers(mainModule, activeMemory);
        }

        const runnerPromise = isThenable && typeof maplibreModule.run_maplibre_offscreen_deferred === "function"
            ? maplibreModule.run_maplibre_offscreen_deferred(canvas, initial.width, initial.height, initial.scaleFactor, acquirePort, stylePromise)
            : stylePromise.then(resolved => maplibreModule.run_maplibre_offscreen(canvas, initial.width, initial.height, initial.scaleFactor, acquirePort, resolved));
        const [startedRunner] = await Promise.all([runnerPromise, workerReady]);
        if (closed) {
            startedRunner?.destroy?.();
            startedRunner?.free?.();
            throw new Error("the map's host has stopped");
        }
        runner = startedRunner;
        controller = runner.controller();

        cleanupFns.push(attachCanvasDomListeners(canvas, {
            initial,
            isClosed: () => closed,
            onResize: cur => runner.resize(cur.width, cur.height, cur.scaleFactor),
            onHidden: stPool ? () => stPool.pruneIdleWorkers(undefined, {forceAllSurplus: true}) : undefined,
            onModifiers: (shift, alt, ctrl) => runner.modifiers(shift, alt, ctrl),
            onPointerButton: (button, pressed, x, y) => runner.pointer_button(button, pressed, x, y),
            onPointerMove: (x, y) => runner.pointer_move(x, y),
            onWheel: w => {
                runner.pointer_move(w.x, w.y);
                runner.mouse_wheel(w.dx, w.dy, w.mode, w.ctrl, w.shift, w.alt);
            },
            onTouch: (id, phase, x, y) => runner.touch(id, phase, x, y),
            onKey: (key, pressed) => runner.key(key, pressed),
        }));
    } catch (err) {
        teardown();
        throw err;
    }

    const overrides: Record<string, unknown> = {
        setHudVisible: (visible: boolean) => { if (!closed) runner?.set_hud_visible?.(Boolean(visible)); },
        reduceMemoryUse: () => {
            stPool?.pruneIdleWorkers(undefined, {forceAllSurplus: true});
            return controller.reduceMemoryUse?.();
        },
        pruneIdleWorkers: () => stPool?.pruneIdleWorkers() ?? 0,
        remove: teardown,
        destroy: teardown,
        free: teardown,
    };
    return new Proxy(overrides, {
        get(target, prop) {
            if (prop in target) return target[prop as string];
            const val = controller[prop as string];
            return typeof val === "function" ? val.bind(controller) : val;
        },
    }) as unknown as MapController;
};

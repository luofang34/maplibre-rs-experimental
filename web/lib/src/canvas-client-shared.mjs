import {
    computeMtEagerWorkerCount,
    computeMtTargetWorkerCount,
    createDormantPortSlotController,
} from "./mt-pool-slots.mjs";
import {createStTileWorkerPool} from "./st-tile-pool.mjs";

export {computeMtEagerWorkerCount, computeMtTargetWorkerCount};

export const ST_TILE_WORKER_COUNT = 4;

export const computeStTileWorkerCount = () => {
    const cores = Number(globalThis.navigator?.hardwareConcurrency) || 4;
    return Math.min(6, Math.max(ST_TILE_WORKER_COUNT, Math.floor(cores / 2)));
};

const compiledModuleCache = new Map();

/**
 * Compiles and caches a WebAssembly module from a URL, `WebAssembly.Module`, or pending promise.
 * @param {string | WebAssembly.Module | Promise<WebAssembly.Module> | undefined} wasmPath
 * @returns {Promise<WebAssembly.Module>}
 */
export const compileWasmModule = (wasmPath) => {
    if (wasmPath instanceof WebAssembly.Module) {
        return Promise.resolve(wasmPath);
    }
    if (wasmPath && typeof wasmPath.then === "function") {
        return wasmPath;
    }
    const url = wasmPath ?? new URL("./wasm/maplibre_bg.wasm", import.meta.url).href;
    const cached = compiledModuleCache.get(url);
    if (cached) {
        return cached;
    }
    const promise = (async () => {
        const responsePromise = fetch(url);
        if (typeof WebAssembly.compileStreaming === "function") {
            try {
                return await WebAssembly.compileStreaming(responsePromise);
            } catch {
                const fallback = await fetch(url);
                return WebAssembly.compile(await fallback.arrayBuffer());
            }
        }
        const resolved = await responsePromise;
        return WebAssembly.compile(await resolved.arrayBuffer());
    })().catch(err => {
        compiledModuleCache.delete(url);
        throw err;
    });
    compiledModuleCache.set(url, promise);
    return promise;
};

/**
 * Creates a shared linear memory when compiled with `MULTITHREADED`.
 * @returns {WebAssembly.Memory | undefined}
 */
export const createSharedWasmMemory = () => {
    if (
        !MULTITHREADED
        || typeof WebAssembly.Memory !== "function"
        || typeof globalThis.SharedArrayBuffer !== "function"
    ) {
        return undefined;
    }
    try {
        const initial = Math.min(MT_MAX_MEMORY_PAGES, Math.max(MT_INITIAL_MEMORY_PAGES, 32));
        return new WebAssembly.Memory({initial, maximum: MT_MAX_MEMORY_PAGES, shared: true});
    } catch {
        return undefined;
    }
};

/**
 * Measures the backing pixel dimensions and device pixel ratio of a canvas element.
 * @param {HTMLCanvasElement} canvas
 */
export const measureCanvas = (canvas) => {
    const dpr = (typeof window !== "undefined" ? window.devicePixelRatio : 0) || 1;
    const rect = canvas.getBoundingClientRect();
    const cssW = rect.width || canvas.clientWidth || 800;
    const cssH = rect.height || canvas.clientHeight || 600;
    return {
        width: Math.max(1, Math.round(cssW * dpr)),
        height: Math.max(1, Math.round(cssH * dpr)),
        scaleFactor: dpr,
    };
};

/**
 * Transfers an `ArrayBuffer` (or `null`) to each worker, cloning for all but the last recipient.
 * @param {Worker[]} workers
 * @param {string} type
 * @param {string} url
 * @param {ArrayBuffer | null} buffer
 */
export const broadcastArrayBuffer = (workers, type, url, buffer) => {
    if (workers.length === 0) return;
    if (!buffer) {
        for (const worker of workers) {
            worker.postMessage({type, url, buffer: null});
        }
        return;
    }
    const last = workers.length - 1;
    for (let i = 0; i < workers.length; i++) {
        const copy = i === last ? buffer : buffer.slice(0);
        workers[i].postMessage({type, url, buffer: copy}, [copy]);
    }
};

/**
 * Transfers decoded sprite RGBA and raw image buffers to each worker.
 * @param {Worker[]} workers
 * @param {string} url
 * @param {{width: number, height: number, rgba: Uint8Array, rawBuffer: ArrayBuffer}} payload
 */
export const broadcastSpriteRgba = (workers, url, payload) => {
    if (workers.length === 0) return;
    const rgbaBuf =
        payload.rgba.byteOffset === 0
        && payload.rgba.byteLength === payload.rgba.buffer.byteLength
            ? payload.rgba.buffer
            : payload.rgba.slice().buffer;
    const rawBuf = payload.rawBuffer;
    const last = workers.length - 1;
    for (let i = 0; i < workers.length; i++) {
        const rgbaCopy = i === last ? rgbaBuf : rgbaBuf.slice(0);
        const rawCopy = i === last ? rawBuf : rawBuf.slice(0);
        workers[i].postMessage(
            {
                type: "preload_sprite_rgba",
                url,
                width: payload.width,
                height: payload.height,
                rgba: rgbaCopy,
                rawBuffer: rawCopy,
            },
            [rgbaCopy, rawCopy],
        );
    }
};

/**
 * Attaches resize, visibility, and pointer/wheel/touch/keyboard listeners to a canvas.
 * @param {HTMLCanvasElement} canvas
 * @param {any} handlers
 * @returns {() => void}
 */
export const attachCanvasDomListeners = (canvas, handlers) => {
    if (canvas.tabIndex < 0) canvas.tabIndex = 0;
    const cleanups = [];
    let lastW = handlers.initial.width;
    let lastH = handlers.initial.height;
    let lastDpr = handlers.initial.scaleFactor;

    const syncSize = () => {
        if (handlers.isClosed()) return;
        const cur = measureCanvas(canvas);
        if (cur.width !== lastW || cur.height !== lastH || cur.scaleFactor !== lastDpr) {
            handlers.onFlushInput?.();
            lastW = cur.width;
            lastH = cur.height;
            lastDpr = cur.scaleFactor;
            handlers.onResize(cur);
        }
    };

    if (typeof ResizeObserver !== "undefined") {
        const ro = new ResizeObserver(syncSize);
        ro.observe(canvas);
        cleanups.push(() => ro.disconnect());
    }
    if (typeof window !== "undefined") {
        window.addEventListener("resize", syncSize);
        cleanups.push(() => window.removeEventListener("resize", syncSize));
    }
    if (handlers.onHidden && typeof document !== "undefined") {
        const onVisibilityChange = () => {
            if (!handlers.isClosed() && document.visibilityState === "hidden") {
                handlers.onHidden();
            }
        };
        document.addEventListener("visibilitychange", onVisibilityChange);
        cleanups.push(() => document.removeEventListener("visibilitychange", onVisibilityChange));
    }

    const localPoint = (clientX, clientY) => {
        const rect = canvas.getBoundingClientRect();
        return [clientX - rect.left, clientY - rect.top];
    };
    const emitMods = (e) => handlers.onModifiers(e.shiftKey, e.altKey, e.ctrlKey || e.metaKey);

    const onPointerDown = (e) => {
        if (e.pointerType === "touch") return;
        handlers.onFlushInput?.();
        canvas.focus?.({preventScroll: true});
        try {
            canvas.setPointerCapture?.(e.pointerId);
        } catch {
            // Synthetic events may not have an active pointerId.
        }
        const [x, y] = localPoint(e.clientX, e.clientY);
        emitMods(e);
        handlers.onPointerButton(e.button, true, x, y);
    };
    const onPointerMove = (e) => {
        if (e.pointerType === "touch") return;
        const [x, y] = localPoint(e.clientX, e.clientY);
        handlers.onPointerMove(x, y);
    };
    const onPointerUp = (e) => {
        if (e.pointerType === "touch") return;
        handlers.onFlushInput?.();
        const [x, y] = localPoint(e.clientX, e.clientY);
        handlers.onPointerButton(e.button, false, x, y);
    };
    const onWheel = (e) => {
        e.preventDefault?.();
        const [x, y] = localPoint(e.clientX, e.clientY);
        handlers.onWheel({
            x,
            y,
            dx: e.deltaX,
            dy: e.deltaY,
            mode: e.deltaMode,
            ctrl: e.ctrlKey || e.metaKey,
            shift: e.shiftKey,
            alt: e.altKey,
        });
    };
    const forwardTouches = (phase) => (e) => {
        if (phase !== 1) handlers.onFlushInput?.();
        const rect = canvas.getBoundingClientRect();
        for (let i = 0; i < e.changedTouches.length; i++) {
            const t = e.changedTouches[i];
            handlers.onTouch(t.identifier >>> 0, phase, t.clientX - rect.left, t.clientY - rect.top);
        }
    };
    const onKey = (pressed) => (e) => {
        handlers.onFlushInput?.();
        emitMods(e);
        handlers.onKey(e.key, pressed);
    };

    const bindings = [
        ["pointerdown", onPointerDown],
        ["pointermove", onPointerMove],
        ["pointerup", onPointerUp],
        ["pointercancel", onPointerUp],
        ["wheel", onWheel, {passive: false}],
        ["touchstart", forwardTouches(0), {passive: false}],
        ["touchmove", forwardTouches(1), {passive: false}],
        ["touchend", forwardTouches(2)],
        ["touchcancel", forwardTouches(3)],
        ["keydown", onKey(true)],
        ["keyup", onKey(false)],
    ];
    for (const [type, fn, opts] of bindings) {
        canvas.addEventListener(type, fn, opts);
    }
    cleanups.push(() => {
        for (const [type, fn] of bindings) {
            canvas.removeEventListener(type, fn);
        }
    });

    return () => {
        for (const fn of cleanups.splice(0)) fn();
    };
};

/**
 * Creates the tile worker pool and `MessageChannel` wiring using bare compile-time `MULTITHREADED`
 * branches so esbuild eliminates single-threaded or multithreaded pool modules per build variant.
 * @param {any} options
 */
export const createTileWorkerCluster = ({
    workerPath,
    imageProviderModules,
    createPoolWorker,
    prewarmedPoolWorkers = [],
    isClosed,
    onWorkerMessage = null,
}) => {
    const workerCount = MULTITHREADED ? computeMtTargetWorkerCount() : computeStTileWorkerCount();
    const eagerWorkerCount = MULTITHREADED
        ? computeMtEagerWorkerCount(workerCount)
        : workerCount;
    const tileWorkers = [];
    const initialStWorkers = [];
    const channels = [];
    const providerUrls = imageProviderModules.map(url => new URL(url, location.href).href);
    const sharedMemory = createSharedWasmMemory();
    let portsTransferred = false;
    let workerPortsTransferred = false;
    let compiledMainModule = null;
    let compiledWorkerModule = null;
    let activeMemory = sharedMemory;

    const takeOrSpawnTileWorker = () =>
        !workerPath && prewarmedPoolWorkers.length
            ? prewarmedPoolWorkers.pop()
            : (workerPath ? new Worker(workerPath, {type: "module"}) : createPoolWorker());

    const replyWorker = (worker, payload, transfer) => {
        if (isClosed()) return;
        try {
            if (transfer && transfer.length > 0) {
                worker.postMessage(payload, transfer);
            } else {
                worker.postMessage(payload);
            }
        } catch {
            // Worker was reclaimed or terminated before the response arrived.
        }
    };

    const stPool = !MULTITHREADED
        ? createStTileWorkerPool({
              totalCount: workerCount,
              onWorkerMessage: (_slot, msg, worker) => {
                  onWorkerMessage?.(msg, worker, replyWorker);
              },
              spawnWorker: (_slot, port2, replayMessages) => {
                  const worker = takeOrSpawnTileWorker();
                  if (providerUrls.length > 0) {
                      worker.postMessage({type: "image_provider_modules", urls: providerUrls});
                  }
                  if (compiledWorkerModule) {
                      worker.postMessage(
                          {
                              type: "wasm_init",
                              module: compiledWorkerModule,
                              port: port2,
                              replayMessages,
                              pmtilesBroker: true,
                          },
                          [port2],
                      );
                  }
                  return worker;
              },
          })
        : null;

    const dormantSlots = MULTITHREADED
        ? createDormantPortSlotController({
              totalCount: workerCount,
              eagerCount: eagerWorkerCount,
              spawnWorkerForSlot: (_slot, port2) => {
                  const worker = takeOrSpawnTileWorker();
                  tileWorkers.push(worker);
                  worker.postMessage({type: "bind_port", port: port2}, [port2]);
                  if (compiledMainModule && activeMemory) {
                      worker.postMessage({
                          type: "wasm_init",
                          module: compiledMainModule,
                          memory: activeMemory,
                      });
                  }
              },
          })
        : null;

    for (let i = 0; i < workerCount; i++) {
        const channel = new MessageChannel();
        channels.push(channel);
        if (i < eagerWorkerCount) {
            const worker = takeOrSpawnTileWorker();
            if (!MULTITHREADED && providerUrls.length > 0) {
                worker.postMessage({type: "image_provider_modules", urls: providerUrls});
            }
            if (MULTITHREADED) {
                const port2 = channel.port2;
                worker.postMessage({type: "bind_port", port: port2}, [port2]);
                tileWorkers.push(worker);
            } else {
                stPool?.attachInitialWorker(i, worker);
                initialStWorkers.push(worker);
            }
        } else {
            dormantSlots?.setDormant(i, channel.port2);
        }
    }

    return {
        workerCount,
        eagerWorkerCount,
        tileWorkers,
        channels,
        sharedMemory,
        stPool,
        dormantSlots,
        replyWorker,
        setMainWasm(module, memory = activeMemory) {
            compiledMainModule = module;
            activeMemory = memory;
        },
        initMtWorkers(module, memory = activeMemory) {
            if (!MULTITHREADED || !memory) return;
            for (const worker of tileWorkers) {
                if (!isClosed()) {
                    worker.postMessage({type: "wasm_init", module, memory});
                }
            }
        },
        initStWorkers(workerWasmPath, compileFn = compileWasmModule) {
            if (MULTITHREADED) return Promise.resolve();
            const resolvedWorkerWasm =
                workerWasmPath ?? new URL("./wasm/maplibre_tile_worker_bg.wasm", import.meta.url).href;
            return compileFn(resolvedWorkerWasm).then(workerModule => {
                if (isClosed()) return;
                compiledWorkerModule = workerModule;
                workerPortsTransferred = true;
                for (let i = 0; i < workerCount; i++) {
                    const port2 = channels[i].port2;
                    initialStWorkers[i].postMessage(
                        {type: "wasm_init", module: workerModule, port: port2, pmtilesBroker: true},
                        [port2],
                    );
                    stPool?.markInitialized(i);
                }
                initialStWorkers.length = 0;
            });
        },
        takePorts() {
            portsTransferred = true;
            return channels.map(ch => ch.port1);
        },
        terminate() {
            stPool?.terminateAll();
            initialStWorkers.length = 0;
            for (const w of tileWorkers.splice(0)) {
                w.terminate();
            }
            dormantSlots?.closeAll();
            for (const ch of channels.splice(0)) {
                if (!portsTransferred) {
                    ch.port1.close?.();
                }
                if (!MULTITHREADED && !workerPortsTransferred) {
                    ch.port2.close?.();
                }
            }
            compiledMainModule = null;
            compiledWorkerModule = null;
            activeMemory = undefined;
        },
    };
};

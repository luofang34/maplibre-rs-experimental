import type {MapController} from "./wasm/maplibre";
import type {ArenaFrameTelemetry, CameraState} from "./map";
import {
    attachCanvasDomListeners,
    broadcastArrayBuffer,
    broadcastSpriteRgba,
    compileWasmModule,
    computeMtEagerWorkerCount,
    computeMtTargetWorkerCount,
    computeStTileWorkerCount,
    createTileWorkerCluster,
    measureCanvas,
    ST_TILE_WORKER_COUNT,
} from "./canvas-client-shared.mjs";
import {createOffscreenCoalescer} from "./offscreen-coalesce.mjs";
import {preloadStyleAssets} from "./style-preload.mjs";
import {createPmtilesMetadataBroker} from "./pmtiles-broker.mjs";

type Waiter = { resolve: (v: any) => void, reject: (e: any) => void };

export type WasmModuleSource = string | WebAssembly.Module | Promise<WebAssembly.Module> | undefined;

export {
    compileWasmModule,
    computeMtEagerWorkerCount,
    computeMtTargetWorkerCount,
    computeStTileWorkerCount,
    ST_TILE_WORKER_COUNT,
};

export const computeMtTileWorkerCount = (): number => computeMtTargetWorkerCount();

interface OffscreenStartArgs {
    canvas: HTMLCanvasElement
    wasmPath: WasmModuleSource
    workerWasmPath?: WasmModuleSource
    workerPath: string | undefined
    styleJson?: string | Promise<string | undefined>
    styleAbort?: AbortController
    imageProviderModules: string[]
    createRenderWorker: () => Worker
    createPoolWorker: () => Worker
    prewarmedRenderWorker?: Worker
    prewarmedPoolWorkers?: Worker[]
}

export const startOffscreenController = async ({
    canvas,
    wasmPath,
    workerWasmPath,
    workerPath,
    styleJson,
    styleAbort,
    imageProviderModules,
    createRenderWorker,
    createPoolWorker,
    prewarmedRenderWorker,
    prewarmedPoolWorkers,
}: OffscreenStartArgs): Promise<MapController> => {
    const offscreen = canvas.transferControlToOffscreen();
    const renderWorker = prewarmedRenderWorker ?? createRenderWorker();

    let nextRpcId = 1;
    let closed = false;
    let initPosted = false;
    const pmtilesBroker = !MULTITHREADED ? createPmtilesMetadataBroker() : null;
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

    const pending = new Map<number, Waiter>();
    let cameraListener: ((camera: CameraState) => void) | null = null;
    let telemetryListener: ((telemetry: ArenaFrameTelemetry) => void) | null = null;
    let styleImageMissingListener: ((id: string) => void) | null = null;

    const rawRpc = (method: string, args: unknown[], transfer?: Transferable[]): Promise<any> => {
        if (closed) return Promise.resolve(undefined);
        const id = nextRpcId++;
        return new Promise((resolve, reject) => {
            pending.set(id, {resolve, reject});
            if (transfer && transfer.length > 0) {
                renderWorker.postMessage({type: "rpc", id, method, args}, transfer);
            } else {
                renderWorker.postMessage({type: "rpc", id, method, args});
            }
        });
    };

    const coalescer = createOffscreenCoalescer(
        msg => renderWorker.postMessage(msg),
        rawRpc,
        () => closed,
    );

    const rejectAll = (reason: unknown) => {
        for (const entry of pending.values()) {
            entry.reject(reason);
        }
        pending.clear();
        coalescer.rejectQueued(reason);
    };

    const terminateAllWorkers = () => {
        renderWorker.onmessage = null;
        renderWorker.onerror = null;
        renderWorker.terminate();
        cluster.terminate();
    };

    renderWorker.onmessage = (event: MessageEvent<any>) => {
        const msg = event.data;
        if (!msg) return;
        if (
            !MULTITHREADED
            && pmtilesBroker?.handleWorkerMessage(msg, (payload, transfer) => {
                cluster.replyWorker(renderWorker, payload, transfer);
            })
        ) {
            return;
        }
        if (msg.type === "rpc_ok") {
            const waiter = pending.get(msg.id);
            if (waiter) {
                pending.delete(msg.id);
                waiter.resolve(msg.result);
            }
        } else if (msg.type === "rpc_err") {
            const waiter = pending.get(msg.id);
            if (waiter) {
                pending.delete(msg.id);
                waiter.reject(new Error(msg.error));
            }
        } else if (msg.type === "camera") {
            cameraListener?.(msg.payload);
        } else if (msg.type === "telemetry") {
            telemetryListener?.(msg.payload);
        } else if (msg.type === "styleimagemissing") {
            styleImageMissingListener?.(msg.id);
        } else if (msg.type === "spawn_mt_worker") {
            if (closed || !MULTITHREADED) return;
            cluster.dormantSlots?.activate(Number(msg.slot));
        } else if (msg.type === "destroyed") {
            terminateAllWorkers();
        }
    };

    renderWorker.onerror = err => {
        rejectAll(err);
        if (closed) {
            terminateAllWorkers();
        }
    };

    const callRpc = (method: string, args: unknown[], transfer?: Transferable[]): Promise<any> => {
        coalescer.flushBeforeOrderedRpc();
        return rawRpc(method, args, transfer);
    };

    const cleanupFns: Array<() => void> = [];
    const teardown = () => {
        if (closed) return;
        closed = true;
        if (!MULTITHREADED) pmtilesBroker?.clear();
        styleAbort?.abort();
        cameraListener = null;
        telemetryListener = null;
        styleImageMissingListener = null;
        for (const fn of cleanupFns.splice(0)) {
            fn();
        }
        let destroyDispatched = false;
        if (initPosted) {
            try {
                renderWorker.postMessage({type: "destroy"});
                destroyDispatched = true;
            } catch {
                // Worker is unreachable or already terminated.
            }
        }
        rejectAll(new Error("the map's host has stopped"));
        if (!destroyDispatched) {
            terminateAllWorkers();
        }
    };

    try {
        const mainModulePromise = compileWasmModule(wasmPath);
        const workerReadyPromise = cluster.initStWorkers(workerWasmPath, compileWasmModule);
        const initial = measureCanvas(canvas);
        const isThenable =
            styleJson != null && typeof (styleJson as Promise<string | undefined>).then === "function";
        let styleResolved = !isThenable;
        let resolvedStyleValue: string | undefined = isThenable ? undefined : (styleJson as string | undefined);
        let styleErrorValue: unknown = null;
        let styleRejected = false;
        const stylePromise = isThenable
            ? Promise.resolve(styleJson).then(
                  value => {
                      resolvedStyleValue = value;
                      styleResolved = true;
                      return value;
                  },
                  err => {
                      styleRejected = true;
                      styleErrorValue = err;
                      throw err;
                  },
              )
            : Promise.resolve(resolvedStyleValue);
        stylePromise.catch(() => {});

        stylePromise.then(resolvedStyle => {
            if (closed || !resolvedStyle) return;
            const getSymbolTargets = () => MULTITHREADED ? [renderWorker] : (stPool?.activeWorkers() ?? []);
            const onSymbolAsset = (url: string, buffer: ArrayBuffer | null) => {
                if (!closed) broadcastArrayBuffer(getSymbolTargets(), "preload_asset", url, buffer);
            };
            preloadStyleAssets(resolvedStyle, {
                pixelRatio: initial.scaleFactor,
                signal: styleAbort?.signal,
                onBegin: plan => {
                    if (closed) return;
                    const renderUrls = MULTITHREADED
                        ? [
                              ...plan.tileJsonUrls,
                              ...plan.spriteJsonUrls,
                              ...plan.spritePngUrls,
                              ...plan.glyphUrls,
                          ]
                        : plan.tileJsonUrls;
                    if (renderUrls.length > 0) {
                        renderWorker.postMessage({type: "preload_begin", urls: renderUrls});
                    }
                    if (!MULTITHREADED) {
                        const workerUrls = [
                            ...plan.spriteJsonUrls,
                            ...plan.spritePngUrls,
                            ...plan.glyphUrls,
                        ];
                        if (workerUrls.length > 0) {
                            for (const worker of getSymbolTargets()) {
                                worker.postMessage({type: "preload_begin", urls: workerUrls});
                            }
                        }
                    }
                },
                onTileJson: (url, buffer) => {
                    if (!closed) broadcastArrayBuffer([renderWorker], "preload_asset", url, buffer);
                },
                onSpriteJson: onSymbolAsset,
                onGlyph: onSymbolAsset,
                onSpriteImage: (url, payload) => {
                    if (!closed) broadcastSpriteRgba(getSymbolTargets(), url, payload);
                },
                onSpritePngRaw: onSymbolAsset,
            }).catch(() => {});
        }).catch(() => {});

        const renderInitPromise = mainModulePromise.then(module => {
            if (closed) return;
            if (styleRejected) {
                throw styleErrorValue;
            }
            cluster.setMainWasm(module);
            const ports = cluster.takePorts();
            initPosted = true;
            const initId = nextRpcId++;
            const baseInit = {
                id: initId,
                module,
                memory: cluster.sharedMemory,
                canvas: offscreen,
                width: initial.width,
                height: initial.height,
                scaleFactor: initial.scaleFactor,
                ports,
                eagerWorkerCount: cluster.eagerWorkerCount,
                pmtilesBroker: !MULTITHREADED,
            };
            const initDone = new Promise<void>((resolve, reject) => {
                pending.set(initId, {resolve, reject});
                renderWorker.postMessage(
                    {
                        type: styleResolved ? "init" : "preinit_deferred",
                        ...baseInit,
                        ...(styleResolved ? {styleJson: resolvedStyleValue} : {}),
                    },
                    [offscreen, ...ports],
                );
            });
            if (MULTITHREADED && cluster.sharedMemory) {
                cluster.initMtWorkers(module, cluster.sharedMemory);
            }
            if (!styleResolved) {
                stylePromise.then(
                    resolvedStyleJson => {
                        if (closed) return;
                        renderWorker.postMessage({
                            type: "style_ready",
                            styleJson: resolvedStyleJson,
                        });
                    },
                    err => {
                        if (closed) return;
                        renderWorker.postMessage({
                            type: "style_error",
                            error: err instanceof Error ? err.message : String(err),
                        });
                    },
                );
            }
            return initDone;
        });
        await Promise.all([renderInitPromise, workerReadyPromise]);

        cleanupFns.push(attachCanvasDomListeners(canvas, {
            initial,
            isClosed: () => closed,
            onFlushInput: () => coalescer.flushInput(),
            onResize: cur => renderWorker.postMessage({type: "resize", ...cur}),
            onHidden: stPool ? () => stPool.pruneIdleWorkers(undefined, {forceAllSurplus: true}) : undefined,
            onModifiers: (shift, alt, ctrl) => renderWorker.postMessage({type: "mods", shift, alt, ctrl}),
            onPointerButton: (button, pressed, x, y) => renderWorker.postMessage({type: "pbtn", button, pressed, x, y}),
            onPointerMove: (x, y) => coalescer.queuePointerMove(x, y),
            onWheel: w => coalescer.queueWheel(w),
            onTouch: (id, phase, x, y) => {
                if (phase === 1) {
                    coalescer.queueTouchMove(id, x, y);
                } else {
                    renderWorker.postMessage({type: "touch", id, phase, x, y});
                }
            },
            onKey: (key, pressed) => renderWorker.postMessage({type: "key", key, pressed}),
        }));
    } catch (err) {
        teardown();
        throw err;
    }

    const proxy: Record<string, any> = {
        jumpTo: (options: unknown) => coalescer.jumpTo(options),
        easeTo: (options: unknown) => callRpc("easeTo", [options]),
        flyTo: (options: unknown) => callRpc("flyTo", [options]),
        stop: () => callRpc("stop", []),
        getCamera: () => callRpc("getCamera", []),
        setStyle: (style: unknown) => callRpc("setStyle", [style]),
        setPaintProperty: (layer: string, name: string, value: unknown) =>
            callRpc("setPaintProperty", [layer, name, value]),
        setLayoutProperty: (layer: string, name: string, value: unknown) =>
            callRpc("setLayoutProperty", [layer, name, value]),
        setFilter: (layer: string, filter?: unknown) => callRpc("setFilter", [layer, filter]),
        addLayer: (layer: unknown, beforeId?: string) => callRpc("addLayer", [layer, beforeId]),
        removeLayer: (id: string) => callRpc("removeLayer", [id]),
        setGlobalStateProperty: (name: string, value: unknown) =>
            callRpc("setGlobalStateProperty", [name, value]),
        getGlobalState: () => callRpc("getGlobalState", []),
        setGeoJsonData: (source: string, data: unknown) => coalescer.setGeoJsonData(source, data),
        updateGeoJsonData: (source: string, diff: unknown) =>
            callRpc("updateGeoJsonData", [source, diff]),
        queryRenderedFeatures: (geometry?: unknown, options?: unknown) =>
            callRpc("queryRenderedFeatures", [geometry, options]),
        addImage: (
            id: string,
            width: number,
            height: number,
            data: Uint8Array,
            pixelRatio?: number,
            sdf?: boolean,
        ) => {
            const copy = new Uint8Array(data);
            return callRpc("addImage", [id, width, height, copy, pixelRatio, sdf], [copy.buffer]);
        },
        removeImage: (id: string) => callRpc("removeImage", [id]),
        hasImage: (id: string) => callRpc("hasImage", [id]),
        listImages: () => callRpc("listImages", []),
        invalidateProvidedImages: (namespace: string) =>
            callRpc("invalidateProvidedImages", [namespace]),
        registerSvgImage: (
            id: string,
            svg: string,
            size: number,
            pixelRatio?: number,
            sdf?: boolean,
        ) => callRpc("registerSvgImage", [id, svg, size, pixelRatio, sdf]),
        setStyleImageMissingListener: (cb: ((id: string) => void) | null) => {
            styleImageMissingListener = cb;
            if (!closed) {
                renderWorker.postMessage({
                    type: "listen",
                    kind: "styleimagemissing",
                    enabled: Boolean(cb),
                });
            }
        },
        setSky: (options: unknown) => callRpc("setSky", [options]),
        setStars: (packed: Float32Array) => {
            const copy = new Float32Array(packed);
            return callRpc("setStars", [copy], [copy.buffer]);
        },
        setShadowsEnabled: (enabled: boolean) => callRpc("setShadowsEnabled", [enabled]),
        setShadowConfig: (config: unknown) => callRpc("setShadowConfig", [config]),
        reduceMemoryUse: () => {
            stPool?.pruneIdleWorkers(undefined, {forceAllSurplus: true});
            return callRpc("reduceMemoryUse", []);
        },
        project: (lngLat: unknown) => callRpc("project", [lngLat]),
        projectPoints: (lngLats: Float64Array) => {
            const copy = new Float64Array(lngLats);
            return callRpc("projectPoints", [copy], [copy.buffer]);
        },
        unproject: (point: unknown) => callRpc("unproject", [point]),
        setCameraListener: (cb: ((camera: CameraState) => void) | null) => {
            cameraListener = cb;
            if (!closed) {
                renderWorker.postMessage({type: "listen", kind: "camera", enabled: Boolean(cb)});
            }
        },
        setHudVisible: (visible: boolean) => {
            if (!closed) {
                renderWorker.postMessage({type: "hud", visible: Boolean(visible)});
            }
        },
        pruneIdleWorkers: () => stPool?.pruneIdleWorkers() ?? 0,
        remove: teardown,
        destroy: teardown,
        free: teardown,
    };

    if (ARENA_TELEMETRY) {
        proxy.setArenaCameraListener = (cb: ((camera: CameraState) => void) | null) => {
            proxy.setCameraListener(cb);
        };
        proxy.setArenaTelemetryListener = (cb: ((telemetry: ArenaFrameTelemetry) => void) | null) => {
            telemetryListener = cb;
            if (!closed) {
                renderWorker.postMessage({type: "listen", kind: "telemetry", enabled: Boolean(cb)});
            }
        };
        proxy.waitArenaLoaded = async () => {
            await coalescer.waitPendingSettled();
            return callRpc("waitArenaLoaded", []);
        };
        proxy.waitArenaIdle = async () => {
            await coalescer.waitPendingSettled();
            return callRpc("waitArenaIdle", []);
        };
    }

    return proxy as unknown as MapController;
};

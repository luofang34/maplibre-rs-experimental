import * as maplibre from "./wasm/maplibre"
import {initializeWasm} from "./wasm-instance.mjs";
import {
    checkRequirements,
    ensureWebGpuCompatibility,
    isWebGLSupported,
    selectGraphicsBackend,
    selectRenderMode,
    type RenderMode,
} from "./browser";
import {preventDefaultTouchActions} from "./canvas";
import {startMainThreadController} from "./main-thread-client";
import {MapLibreMap} from "./map";
import {
    compileWasmModule,
    computeMtEagerWorkerCount,
    computeStTileWorkerCount,
    startOffscreenController,
    type WasmModuleSource,
} from "./offscreen-client";
import {normalizeStyleInput} from "./style-input.mjs";
import {releaseTrackedWebGpuResources} from "./webgpu-compat.mjs";
// @ts-ignore esbuild plugin is handling this
import MultithreadedPoolWorker from './multithreaded/multithreaded-pool.worker.js';
// @ts-ignore esbuild plugin is handling this
import PoolWorker from './singlethreaded/pool.worker.js';
// @ts-ignore esbuild plugin is handling this
import RenderWorker from './singlethreaded/render.worker.js';

export {selectRenderMode, type RenderMode};

let activeMainThreadMaps = 0;

export type StyleInput =
    | string
    | Record<string, unknown>
    | Promise<string | Record<string, unknown> | undefined>
    | undefined;

export type TransformRequestResult =
    | string
    | { url: string; headers?: HeadersInit; credentials?: RequestCredentials; mode?: RequestMode }
    | null
    | undefined;

export type TransformRequestFn = (url: string, resourceType: string) => TransformRequestResult;

export interface StartMapOptions {
    /** Optional URL, `WebAssembly.Module`, or pending promise for `maplibre_tile_worker_bg.wasm`. */
    workerWasmPath?: WasmModuleSource;
    /** Optional fallback WebGL2 `module.js` URL when WebGPU is unavailable at runtime. */
    webglModulePath?: string;
    /** Optional fallback WebGL2 `.wasm` source paired with `webglModulePath`. */
    webglWasmPath?: WasmModuleSource;
    /** Optional request rewriter applied when `styleJson` is passed as a style URL string. */
    transformRequest?: TransformRequestFn;
    /** Canvas rendering mode: `"worker"` (default), `"main-thread"`, or `"auto"` (Safari/mobile main-thread). */
    renderMode?: RenderMode;
}

const loadWebGlFallback = async (
    workerPath: string | undefined,
    styleJson: string | Promise<string | undefined> | undefined,
    imageProviderModules: string[],
    canvasId: string | undefined,
    options: StartMapOptions | undefined,
): Promise<MapLibreMap | undefined> => {
    const relFallback = ["webgl", "module.js"].join("/");
    const webglUrl = options?.webglModulePath ?? new URL(relFallback, import.meta.url).href;
    try {
        const [resolvedStyle, webglMod] = await Promise.all([
            Promise.resolve(styleJson),
            import(/* @vite-ignore */ webglUrl),
        ]);
        if (typeof webglMod?.startMapLibre === "function") {
            console.warn("WebGPU unavailable in this browser; falling back automatically to WebGL2.");
            return webglMod.startMapLibre(
                options?.webglWasmPath,
                workerPath,
                resolvedStyle,
                imageProviderModules,
                canvasId,
                {workerWasmPath: options?.workerWasmPath, renderMode: options?.renderMode},
            );
        }
    } catch (err) {
        console.warn("WebGL2 fallback module failed to load:", err);
    }
    console.error("WebGPU is unavailable and WebGL2 fallback could not be loaded.");
    return undefined;
};

/**
 * Starts the map. `styleJson` is a MapLibre style document; without it the built-in style is used.
 *
 * `imageProviderModules` are URLs of JavaScript modules that make the images labels name, such
 * as road shields. The tile workers of a single-threaded build import each one and call its
 * default export with `{registerImageProvider(namespace, generation, draw)}`, where `draw`
 * is `(id, pixelRatio) => image | Promise<image>` and an image is `{width, height, data,
 * pixelRatio?, anchor?}`, `null` or `{status: "absent" | "unavailable" | "failed"}`. A
 * multithreaded build shares one registry with Rust providers instead.
 *
 * Resolves to the running map on the page's `maplibre` canvas, or to `undefined` when the
 * browser lacks what the map needs, which is reported to the user instead.
 */
export const startMapLibre = async (
    wasmPath: WasmModuleSource,
    workerPath: string | undefined,
    styleJson?: StyleInput,
    imageProviderModules: string[] = [],
    canvasId?: string,
    options?: StartMapOptions,
): Promise<MapLibreMap | undefined> => {
    const secureCtx = typeof isSecureContext === "boolean" ? isSecureContext : false;
    const coi = typeof crossOriginIsolated === "boolean" ? crossOriginIsolated : false;
    const hasWebGpuFeature = Boolean(
        typeof navigator !== "undefined" &&
        "gpu" in navigator &&
        typeof (navigator as {gpu?: {requestAdapter?: unknown}}).gpu?.requestAdapter === "function",
    );

    if (WEBGL) {
        const message = checkRequirements();
        if (message) {
            console.error(message);
            alert(message);
            return;
        }
    } else {
        const mtEnvReady = !MULTITHREADED || (secureCtx && coi);
        const earlyDecision = selectGraphicsBackend({
            webgl: false,
            hasWebGpu: hasWebGpuFeature,
            hasWebGl: mtEnvReady && hasWebGpuFeature ? false : isWebGLSupported(),
            hasWebglFallbackModule: true,
            multithreaded: MULTITHREADED,
            crossOriginIsolated: coi,
            isSecureContext: secureCtx,
        });
        if (earlyDecision.backend === "fallback-webgl2") {
            if (MULTITHREADED && !mtEnvReady) {
                console.warn(
                    "Multithreaded WebGPU requires crossOriginIsolated (COOP/COEP) in a secure context; falling back to single-threaded WebGL2.",
                );
            }
            const normalizedFallbackStyle = normalizeStyleInput(
                styleJson,
                options?.transformRequest,
            );
            const fallbackStyle: string | Promise<string | undefined> | undefined =
                normalizedFallbackStyle.resolved
                    ? (normalizedFallbackStyle.value as string | undefined)
                    : (normalizedFallbackStyle.promise as Promise<string | undefined>);
            return loadWebGlFallback(
                workerPath,
                fallbackStyle,
                imageProviderModules,
                canvasId,
                options,
            );
        }
        if (earlyDecision.backend === "error") {
            console.error(earlyDecision.message);
            alert(earlyDecision.message);
            return undefined;
        }
    }

    const styleAbort = typeof AbortController === "function" ? new AbortController() : undefined;
    const normalizedStyle = normalizeStyleInput(styleJson, options?.transformRequest, {
        signal: styleAbort?.signal,
    });
    const styleSource: string | Promise<string | undefined> | undefined = normalizedStyle.resolved
        ? (normalizedStyle.value as string | undefined)
        : (normalizedStyle.promise as Promise<string | undefined>);
    if (!normalizedStyle.resolved) {
        (styleSource as Promise<string | undefined>).catch(() => {});
    }

    const mainModulePrefetch = compileWasmModule(wasmPath);
    const workerModulePrefetch =
        !MULTITHREADED
            ? compileWasmModule(
                  options?.workerWasmPath ??
                      new URL("./wasm/maplibre_tile_worker_bg.wasm", import.meta.url).href,
              )
            : undefined;
    preventDefaultTouchActions();
    const targetCanvasId = canvasId || "maplibre";
    const canvas = mapCanvas(targetCanvasId);
    const effectiveRenderMode = selectRenderMode({
        requested: options?.renderMode,
        canTransferOffscreen: Boolean(canvas && typeof canvas.transferControlToOffscreen === "function"),
        userAgent: typeof navigator !== "undefined" ? navigator.userAgent : undefined,
        maxTouchPoints: typeof navigator !== "undefined" ? navigator.maxTouchPoints : undefined,
    });
    const canPrewarmWorkers = !workerPath
        && typeof Worker !== "undefined"
        && (WEBGL ? isWebGLSupported() : hasWebGpuFeature);
    const preRenderWorker =
        canPrewarmWorkers && effectiveRenderMode === "worker"
            ? RenderWorker()
            : undefined;
    const prePoolWorkers: Worker[] = canPrewarmWorkers
        ? Array.from(
              {length: MULTITHREADED ? computeMtEagerWorkerCount() : computeStTileWorkerCount()},
              () => MULTITHREADED ? MultithreadedPoolWorker() : PoolWorker(),
          )
        : [];
    const terminatePrewarmedWorkers = () => {
        preRenderWorker?.terminate();
        while (prePoolWorkers.length > 0) {
            prePoolWorkers.pop()?.terminate();
        }
    };

    if (!WEBGL) {
        ensureWebGpuCompatibility(globalThis, {
            sharedMemory: MULTITHREADED,
            traceGpuCalls: ARENA_TELEMETRY,
        });
    }

    const releaseMainThreadGpu = (releaseGlobalWebGpu: boolean) => {
        if (!WEBGL) {
            if (releaseGlobalWebGpu) {
                releaseTrackedWebGpuResources(globalThis);
            }
        } else if (canvas) {
            try {
                const gl = (canvas.getContext("webgl2") ?? canvas.getContext("webgl")) as WebGLRenderingContext | null;
                gl?.getExtension("WEBGL_lose_context")?.loseContext();
            } catch {
                // Ignore WebGL context-loss errors during teardown.
            }
        }
    };

    const runMainThreadCanvas = async (): Promise<MapLibreMap> => {
        if (MULTITHREADED && imageProviderModules.length > 0) {
            console.warn("JavaScript image providers need a single-threaded build; register Rust providers through image_providers() instead.");
        }
        activeMainThreadMaps++;
        let released = false;
        const onTeardown = () => {
            if (released) return;
            released = true;
            activeMainThreadMaps = Math.max(0, activeMainThreadMaps - 1);
            releaseMainThreadGpu(activeMainThreadMaps === 0);
        };
        try {
            const controller = await startMainThreadController({
                canvas,
                wasmPath: mainModulePrefetch ?? wasmPath,
                workerWasmPath: workerModulePrefetch ?? options?.workerWasmPath,
                workerPath,
                styleJson: styleSource,
                styleAbort,
                imageProviderModules: MULTITHREADED ? [] : imageProviderModules,
                createPoolWorker: () => MULTITHREADED ? MultithreadedPoolWorker() : PoolWorker(),
                prewarmedPoolWorkers: prePoolWorkers,
                maplibreModule: maplibre as unknown as Record<string, any>,
                initializeWasmFn: initializeWasm,
                onTeardown,
            });
            return new MapLibreMap(controller, canvas);
        } catch (err) {
            onTeardown();
            throw err;
        }
    };

    if (canvas && effectiveRenderMode === "worker") {
        if (MULTITHREADED && imageProviderModules.length > 0) {
            console.warn("JavaScript image providers need a single-threaded build; register Rust providers through image_providers() instead.");
        }
        try {
            const controller = await startOffscreenController({
                canvas,
                wasmPath: mainModulePrefetch ?? wasmPath,
                workerWasmPath: workerModulePrefetch ?? options?.workerWasmPath,
                workerPath,
                styleJson: styleSource,
                styleAbort,
                imageProviderModules: MULTITHREADED ? [] : imageProviderModules,
                createRenderWorker: () => RenderWorker(),
                createPoolWorker: () => MULTITHREADED ? MultithreadedPoolWorker() : PoolWorker(),
                prewarmedRenderWorker: preRenderWorker,
                prewarmedPoolWorkers: prePoolWorkers,
            });
            return new MapLibreMap(controller, canvas);
        } catch (err) {
            terminatePrewarmedWorkers();
            if (!WEBGL && !(err instanceof DOMException && err.name === "InvalidStateError") && isWebGLSupported()) {
                const freshCanvas = canvas.cloneNode(false) as HTMLCanvasElement;
                canvas.replaceWith(freshCanvas);
                return loadWebGlFallback(
                    workerPath,
                    styleSource,
                    imageProviderModules,
                    canvasId,
                    options,
                );
            }
            if (!(err instanceof DOMException && err.name === "InvalidStateError")) {
                styleAbort?.abort();
                throw err;
            }
            console.warn("OffscreenCanvas unavailable on canvas, falling back to main-thread surface:", err);
        }
    } else {
        preRenderWorker?.terminate();
    }

    if (canvas && typeof (maplibre as any).run_maplibre_offscreen === "function") {
        try {
            return await runMainThreadCanvas();
        } catch (err) {
            terminatePrewarmedWorkers();
            if (!WEBGL && isWebGLSupported()) {
                const freshCanvas = canvas.cloneNode(false) as HTMLCanvasElement;
                canvas.replaceWith(freshCanvas);
                return loadWebGlFallback(
                    workerPath,
                    styleSource,
                    imageProviderModules,
                    canvasId,
                    options,
                );
            }
            styleAbort?.abort();
            throw err;
        }
    }
    terminatePrewarmedWorkers();
    styleAbort?.abort();
    throw new Error(
        canvas
            ? "A run_maplibre_offscreen binding is required for this build."
            : `Canvas element "#${targetCanvasId}" not found.`,
    );
}

/** The canvas `run_maplibre` draws on. */
const mapCanvas = (id = "maplibre"): HTMLCanvasElement => document.getElementById(id) as HTMLCanvasElement

export * from "./map"

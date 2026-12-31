import type {MapController} from "./wasm/maplibre"

/** A position as `[lng, lat]` or `{lng, lat}`, as GL JS `LngLatLike`. */
export type LngLatLike = [number, number] | { lng: number, lat: number }

/** A screen position in CSS pixels from the canvas's top left, as GL JS `PointLike`. */
export type PointLike = [number, number]

/** What a jump sets, as GL JS `CameraOptions`; angles are degrees and what is left out stays. */
export interface CameraOptions {
    center?: LngLatLike
    zoom?: number
    bearing?: number
    pitch?: number
    roll?: number
    elevation?: number
}

/** A camera move, as GL JS `EaseToOptions`; `duration` is in milliseconds. */
export interface EaseToOptions extends CameraOptions {
    duration?: number
}

/** A flight that zooms out to cross the distance, as GL JS `FlyToOptions`. */
export interface FlyToOptions extends EaseToOptions {
    curve?: number
    speed?: number
    minZoom?: number
}

/** Where the camera is. */
export interface CameraState {
    center: [number, number]
    zoom: number
    bearing: number
    pitch: number
}

/** The options of GL JS `queryRenderedFeatures`. */
export interface QueryRenderedFeaturesOptions {
    layers?: string[]
    filter?: unknown
}

/** A feature under the query, as GL JS `MapGeoJSONFeature` without its geometry. */
export interface MapFeature {
    type: "Feature"
    id?: number
    properties: Record<string, unknown>
    layer: { id: string }
    source: string | null
    sourceLayer: string
    geometryType: "Point" | "LineString" | "Polygon"
    text?: string
}

/** Earth-centred Sun vector and optional disc radius for [`MapLibreMap.setSky`]. */
export interface SkyBodyOptions {
    direction: [number, number, number]
    angularRadiusDeg?: number
}

/** Earth-centred Moon vector and disc radius for [`MapLibreMap.setSky`]. */
export interface SkyMoonOptions {
    direction: [number, number, number]
    angularRadiusDeg: number
}

/** Solar elevation band over which ground illumination shifts from night to day. */
export interface SkyTwilightOptions {
    nightEndDeg?: number
    dayStartDeg?: number
    nightBrightness: number
}

/** Globe atmosphere, daylight terminator, eclipse, and Sun/Moon disc parameters. */
export interface SkyOptions {
    sun?: SkyBodyOptions | null
    moon?: SkyMoonOptions | null
    twilight?: SkyTwilightOptions
    atmosphere?: boolean
    sunVisibleFraction?: number
}

/** Configuration for 2-cascade directional terrain, extrusion, and mesh shadows. */
export interface ShadowConfig {
    enabled?: boolean
    strength?: number
    resolution?: number
    maxDistanceM?: number
    ambientFloor?: number
}

/** Feature-level changes to an inline GeoJSON source, as GL JS `GeoJSONSourceDiff`. */
export interface GeoJsonSourceDiff {
    removeAll?: boolean
    remove?: (string | number)[]
    add?: unknown[]
    update?: unknown[]
}

/** Per-frame telemetry emitted only when built with `--arena-telemetry`. */
export interface ArenaFrameTelemetry {
    frame: number
    hostFrame: number
    cpuMs: number
    gpuMs?: number | null
    uploadBytes: number
    draws: number
    passes?: number
    setVertexBuffers?: number
    writeBufferCalls?: number
    writeBufferBytes?: number
    drapeRedraws: number
    prefetchDrapes: number
    loaded: boolean
    settled: boolean
    wasmMemoryBytes: number
    gpuMemoryBytes: number
    pendingRequests: number
    totalRequests: number
    camera: CameraState
    redrawReasons: {
        changed: boolean
        loading: boolean
        awaitingImages: boolean
        cameraMoved: boolean
        workerResults: boolean
        uploadsDeferred: boolean
    }
    stages: Array<{ name: string; ms: number }>
}

/** Straight-alpha RGBA pixels for [`MapLibreMap.addImage`]. */
export interface StyleImageInput {
    width: number
    height: number
    data: Uint8Array | Uint8ClampedArray
}

/** Optional display scale and SDF flag for runtime style images. */
export interface StyleImageOptions {
    pixelRatio?: number
    sdf?: boolean
}

/** Emitted once per style session when a visible layer references a missing image. */
export interface MapStyleImageMissingEvent {
    type: "styleimagemissing"
    id: string
}

interface SpriteControllerExt {
    addImage?: (
        id: string,
        width: number,
        height: number,
        data: Uint8Array,
        pixelRatio?: number,
        sdf?: boolean,
    ) => Promise<void>
    removeImage?: (id: string) => Promise<void>
    hasImage?: (id: string) => Promise<boolean>
    listImages?: () => Promise<string[]>
    invalidateProvidedImages?: (namespace: string) => Promise<number>
    registerSvgImage?: (
        id: string,
        svg: string,
        size: number,
        pixelRatio?: number,
        sdf?: boolean,
    ) => Promise<void>
    setStyleImageMissingListener?: (callback: ((id: string) => void) | null) => void
}

interface ArenaControllerExt {
    setArenaCameraListener?: (callback: ((camera: CameraState) => void) | null) => void
    setArenaTelemetryListener?: (callback: ((telemetry: ArenaFrameTelemetry) => void) | null) => void
    waitArenaLoaded?: () => Promise<CameraState>
    waitArenaIdle?: () => Promise<CameraState>
}

interface RenderingControllerExt {
    setShadowsEnabled?: (enabled: boolean) => Promise<void>
    setShadowConfig?: (config: ShadowConfig) => Promise<void>
    reduceMemoryUse?: () => Promise<void>
}

/** A pointer event on the map. */
export interface MapMouseEvent {
    type: MapMouseEventType
    /** CSS pixels from the canvas's top left, which `queryRenderedFeatures` takes. */
    point: PointLike
    originalEvent: PointerEvent
}

export type MapMouseEventType = "click" | "mousemove"
export type MapCameraEventType = "move"
export type MapStyleImageMissingEventType = "styleimagemissing"

type MouseListener = (event: MapMouseEvent) => void
type CameraListener = (camera: CameraState) => void
type StyleImageMissingListener = (event: MapStyleImageMissingEvent) => void

/** How far, in CSS pixels, a press may move and still be a click, as GL JS `clickTolerance`. */
const CLICK_TOLERANCE = 3

/** Maximum dimension in pixels accepted for runtime style images. */
const MAX_IMAGE_DIM = 4096

function validateImageOptions(options?: StyleImageOptions): { pixelRatio: number; sdf: boolean } {
    const pixelRatio = options?.pixelRatio ?? 1
    if (typeof pixelRatio !== "number" || !Number.isFinite(pixelRatio) || pixelRatio <= 0) {
        throw new RangeError("pixelRatio must be a positive finite number")
    }
    const sdf = options?.sdf ?? false
    if (typeof sdf !== "boolean") {
        throw new TypeError("sdf must be a boolean")
    }
    return {pixelRatio, sdf}
}

function validateShadowConfig(config: ShadowConfig): ShadowConfig {
    if (!config || typeof config !== "object" || Array.isArray(config)) {
        throw new TypeError("shadow config must be an object")
    }
    const raw = config as Record<string, unknown>
    const normalized: ShadowConfig = {}
    if (raw.enabled !== undefined && raw.enabled !== null) {
        if (typeof raw.enabled !== "boolean") {
            throw new TypeError("shadow config enabled must be a boolean")
        }
        normalized.enabled = raw.enabled
    }
    if (raw.strength !== undefined && raw.strength !== null) {
        if (typeof raw.strength !== "number" || !Number.isFinite(raw.strength) || raw.strength < 0 || raw.strength > 1) {
            throw new RangeError("shadow config strength must be a finite number in [0, 1]")
        }
        normalized.strength = raw.strength
    }
    if (raw.resolution !== undefined && raw.resolution !== null) {
        if (typeof raw.resolution !== "number" || !Number.isInteger(raw.resolution) || raw.resolution < 0 || raw.resolution > 0xffff_ffff) {
            throw new RangeError("shadow config resolution must be a non-negative 32-bit integer")
        }
        normalized.resolution = raw.resolution
    }
    const maxDistance = raw.maxDistanceM ?? raw.max_distance_m
    if (maxDistance !== undefined && maxDistance !== null) {
        if (typeof maxDistance !== "number" || !Number.isFinite(maxDistance) || maxDistance <= 0) {
            throw new RangeError("shadow config maxDistanceM must be a positive finite number")
        }
        normalized.maxDistanceM = maxDistance
    }
    const ambientFloor = raw.ambientFloor ?? raw.ambient_floor
    if (ambientFloor !== undefined && ambientFloor !== null) {
        if (typeof ambientFloor !== "number" || !Number.isFinite(ambientFloor) || ambientFloor < 0 || ambientFloor > 1) {
            throw new RangeError("shadow config ambientFloor must be a finite number in [0, 1]")
        }
        normalized.ambientFloor = ambientFloor
    }
    return normalized
}

/**
 * A running map. Methods carry GL JS's names and argument shapes; each queues a command the
 * map applies between frames, in call order, and returns a promise that settles once it has,
 * rejecting with the reason a command was refused.
 */
export class MapLibreMap {
    private readonly controller: MapController
    readonly canvas: HTMLCanvasElement
    private readonly mouseListeners = new Map<MapMouseEventType, Set<MouseListener>>()
    private readonly moveListeners = new Set<CameraListener>()
    private readonly missingImageListeners = new Set<StyleImageMissingListener>()
    private pressed: { x: number, y: number, id: number } | null = null
    private readonly removeDomListeners: () => void

    constructor(controller: MapController, canvas: HTMLCanvasElement) {
        this.controller = controller
        this.canvas = canvas
        const onPointerDown = (event: PointerEvent) => {
            if (event.isPrimary && event.button === 0) {
                this.pressed = {x: event.clientX, y: event.clientY, id: event.pointerId}
            }
        }
        const onPointerUp = (event: PointerEvent) => {
            const pressed = this.pressed
            this.pressed = null
            if (!pressed || pressed.id !== event.pointerId) return
            const moved = Math.hypot(event.clientX - pressed.x, event.clientY - pressed.y)
            if (moved <= CLICK_TOLERANCE) this.fire("click", event)
        }
        const onPointerCancel = () => {
            this.pressed = null
        }
        const onPointerMove = (event: PointerEvent) => {
            if (event.pointerType !== "touch") this.fire("mousemove", event)
        }
        canvas.addEventListener("pointerdown", onPointerDown)
        canvas.addEventListener("pointerup", onPointerUp)
        canvas.addEventListener("pointercancel", onPointerCancel)
        canvas.addEventListener("pointermove", onPointerMove)
        this.removeDomListeners = () => {
            canvas.removeEventListener("pointerdown", onPointerDown)
            canvas.removeEventListener("pointerup", onPointerUp)
            canvas.removeEventListener("pointercancel", onPointerCancel)
            canvas.removeEventListener("pointermove", onPointerMove)
        }
    }

    /** Calls `listener` for each `type` event, as GL JS `on`. */
    on(type: MapMouseEventType, listener: MouseListener): this
    on(type: MapCameraEventType, listener: CameraListener): this
    on(type: MapStyleImageMissingEventType, listener: StyleImageMissingListener): this
    on(
        type: MapMouseEventType | MapCameraEventType | MapStyleImageMissingEventType,
        listener: MouseListener | CameraListener | StyleImageMissingListener,
    ): this {
        if (type === "move") {
            const wasEmpty = this.moveListeners.size === 0
            this.moveListeners.add(listener as CameraListener)
            if (wasEmpty) {
                this.controller.setCameraListener(camera => {
                    for (const cb of [...this.moveListeners]) cb(camera)
                })
            }
            return this
        }
        if (type === "styleimagemissing") {
            const wasEmpty = this.missingImageListeners.size === 0
            this.missingImageListeners.add(listener as StyleImageMissingListener)
            if (wasEmpty) {
                (this.controller as unknown as SpriteControllerExt).setStyleImageMissingListener?.(id => {
                    for (const cb of [...this.missingImageListeners]) {
                        cb({type: "styleimagemissing", id})
                    }
                })
            }
            return this
        }
        let listeners = this.mouseListeners.get(type)
        if (!listeners) {
            listeners = new Set()
            this.mouseListeners.set(type, listeners)
        }
        listeners.add(listener as MouseListener)
        return this
    }

    /** Stops calling `listener`, as GL JS `off`. */
    off(type: MapMouseEventType, listener: MouseListener): this
    off(type: MapCameraEventType, listener: CameraListener): this
    off(type: MapStyleImageMissingEventType, listener: StyleImageMissingListener): this
    off(
        type: MapMouseEventType | MapCameraEventType | MapStyleImageMissingEventType,
        listener: MouseListener | CameraListener | StyleImageMissingListener,
    ): this {
        if (type === "move") {
            this.moveListeners.delete(listener as CameraListener)
            if (this.moveListeners.size === 0) {
                this.controller.setCameraListener(null)
            }
            return this
        }
        if (type === "styleimagemissing") {
            this.missingImageListeners.delete(listener as StyleImageMissingListener)
            if (this.missingImageListeners.size === 0) {
                (this.controller as unknown as SpriteControllerExt).setStyleImageMissingListener?.(null)
            }
            return this
        }
        this.mouseListeners.get(type)?.delete(listener as MouseListener)
        return this
    }

    private fire(type: MapMouseEventType, originalEvent: PointerEvent) {
        const listeners = this.mouseListeners.get(type)
        if (!listeners || listeners.size === 0) return
        const rect = this.canvas.getBoundingClientRect()
        const point: PointLike = [originalEvent.clientX - rect.left, originalEvent.clientY - rect.top]
        for (const listener of [...listeners]) listener({type, point, originalEvent})
    }

    jumpTo(options: CameraOptions): Promise<void> {
        return this.controller.jumpTo(options)
    }

    /** Resolves to whether the camera arrived, rather than being stopped or moved. */
    easeTo(options: EaseToOptions): Promise<boolean> {
        return this.controller.easeTo(options)
    }

    /** Resolves to whether the camera arrived, rather than being stopped or moved. */
    flyTo(options: FlyToOptions): Promise<boolean> {
        return this.controller.flyTo(options)
    }

    stop(): Promise<void> {
        return this.controller.stop()
    }

    getCamera(): Promise<CameraState> {
        return this.controller.getCamera()
    }

    /** Replaces the active style with a style JSON string, URL, or style specification object, as GL JS `setStyle`. */
    setStyle(style: string | object): Promise<void> {
        return this.controller.setStyle(style)
    }

    setPaintProperty(layerId: string, name: string, value: unknown): Promise<void> {
        return this.controller.setPaintProperty(layerId, name, value)
    }

    setLayoutProperty(layerId: string, name: string, value: unknown): Promise<void> {
        return this.controller.setLayoutProperty(layerId, name, value)
    }

    setFilter(layerId: string, filter?: unknown): Promise<void> {
        return this.controller.setFilter(layerId, filter)
    }

    addLayer(layer: object, beforeId?: string): Promise<void> {
        return this.controller.addLayer(layer, beforeId)
    }

    removeLayer(id: string): Promise<void> {
        return this.controller.removeLayer(id)
    }

    setGlobalStateProperty(name: string, value: unknown): Promise<void> {
        return this.controller.setGlobalStateProperty(name, value)
    }

    getGlobalState(): Promise<Record<string, unknown>> {
        return this.controller.getGlobalState()
    }

    /** Replaces a GeoJSON source's data with a document or its URL, as GL JS `setData`. */
    setGeoJsonData(sourceId: string, data: object | string): Promise<void> {
        return this.controller.setGeoJsonData(sourceId, data)
    }

    /** Changes features of an inline GeoJSON source, as GL JS `updateData`. */
    updateGeoJsonData(sourceId: string, diff: GeoJsonSourceDiff): Promise<void> {
        return this.controller.updateGeoJsonData(sourceId, diff)
    }

    /**
     * Features drawn under a point or a box `[[x0, y0], [x1, y1]]`, or the whole canvas when
     * left out, topmost first. A single-threaded build finds symbols only, since its workers
     * send no index of fill and line geometry.
     */
    queryRenderedFeatures(geometry?: PointLike | [PointLike, PointLike], options?: QueryRenderedFeaturesOptions): Promise<MapFeature[]> {
        return this.controller.queryRenderedFeatures(geometry, options)
    }

    /** Adds or replaces a runtime straight-alpha RGBA image, as GL JS `addImage`. */
    addImage(id: string, image: StyleImageInput, options?: StyleImageOptions): Promise<void> {
        if (typeof id !== "string" || id.length === 0) {
            return Promise.reject(new TypeError("image id must be a non-empty string"))
        }
        if (
            !image
            || !Number.isInteger(image.width)
            || !Number.isInteger(image.height)
            || image.width < 1
            || image.height < 1
            || image.width > MAX_IMAGE_DIM
            || image.height > MAX_IMAGE_DIM
        ) {
            return Promise.reject(new RangeError("image dimensions must be integers in 1..=4096"))
        }
        const raw = image.data
        if (!(raw instanceof Uint8Array || raw instanceof Uint8ClampedArray)) {
            return Promise.reject(new TypeError("image data must be a Uint8Array or Uint8ClampedArray"))
        }
        const expectedBytes = image.width * image.height * 4
        if (raw.byteLength !== expectedBytes) {
            return Promise.reject(
                new RangeError(`image data byteLength ${raw.byteLength} does not match ${expectedBytes}`),
            )
        }
        let parsed: { pixelRatio: number; sdf: boolean }
        try {
            parsed = validateImageOptions(options)
        } catch (err) {
            return Promise.reject(err)
        }
        const ext = this.controller as unknown as SpriteControllerExt
        if (typeof ext.addImage !== "function") {
            return Promise.reject(new Error("addImage is not supported by this controller"))
        }
        const bytes = raw instanceof Uint8Array ? raw : new Uint8Array(raw.buffer, raw.byteOffset, raw.byteLength)
        return ext.addImage(id, image.width, image.height, bytes, parsed.pixelRatio, parsed.sdf)
    }

    /** Removes a runtime style image so future requests emit `styleimagemissing` again. */
    removeImage(id: string): Promise<void> {
        const ext = this.controller as unknown as SpriteControllerExt
        if (typeof ext.removeImage !== "function") {
            return Promise.reject(new Error("removeImage is not supported by this controller"))
        }
        return ext.removeImage(id)
    }

    /** Returns whether a runtime style image with `id` is currently registered. */
    hasImage(id: string): Promise<boolean> {
        const ext = this.controller as unknown as SpriteControllerExt
        if (typeof ext.hasImage !== "function") {
            return Promise.reject(new Error("hasImage is not supported by this controller"))
        }
        return ext.hasImage(id)
    }

    /** Lists all currently registered runtime style image identifiers in sorted order. */
    listImages(): Promise<string[]> {
        const ext = this.controller as unknown as SpriteControllerExt
        if (typeof ext.listImages !== "function") {
            return Promise.reject(new Error("listImages is not supported by this controller"))
        }
        return ext.listImages()
    }

    /** Clears cached provided images for `namespace` and returns how many tiles were re-requested. */
    invalidateProvidedImages(namespace: string): Promise<number> {
        const ext = this.controller as unknown as SpriteControllerExt
        if (typeof ext.invalidateProvidedImages !== "function") {
            return Promise.reject(new Error("invalidateProvidedImages is not supported by this controller"))
        }
        return ext.invalidateProvidedImages(namespace)
    }

    /** Rasterizes an SVG string and registers it as a runtime style image (requires `svg-sprites`). */
    registerSvgImage(id: string, svg: string, size: number, options?: StyleImageOptions): Promise<void> {
        if (typeof id !== "string" || id.length === 0) {
            return Promise.reject(new TypeError("image id must be a non-empty string"))
        }
        if (typeof svg !== "string" || svg.length === 0) {
            return Promise.reject(new TypeError("svg must be a non-empty string"))
        }
        if (!Number.isInteger(size) || size < 1 || size > MAX_IMAGE_DIM) {
            return Promise.reject(new RangeError("svg size must be an integer in 1..=4096"))
        }
        let parsed: { pixelRatio: number; sdf: boolean }
        try {
            parsed = validateImageOptions(options)
        } catch (err) {
            return Promise.reject(err)
        }
        const ext = this.controller as unknown as SpriteControllerExt
        if (typeof ext.registerSvgImage !== "function") {
            return Promise.reject(new Error("registerSvgImage requires the svg-sprites feature"))
        }
        return ext.registerSvgImage(id, svg, size, parsed.pixelRatio, parsed.sdf)
    }

    /** Updates globe Sun/Moon directions, twilight terminator, and atmosphere scattering. */
    setSky(options: SkyOptions): Promise<void> {
        return this.controller.setSky(options)
    }

    /** Replaces the celestial starfield from stride-7 `[ex, ey, ez, vMag, r, g, b]` floats. */
    setStars(packed: Float32Array): Promise<void> {
        return this.controller.setStars(packed)
    }

    /** Enables or disables 2-cascade directional shadows while preserving other shadow settings. */
    setShadowsEnabled(enabled: boolean): Promise<void> {
        if (typeof enabled !== "boolean") {
            return Promise.reject(new TypeError("enabled must be a boolean"))
        }
        const ext = this.controller as unknown as RenderingControllerExt
        if (typeof ext.setShadowsEnabled !== "function") {
            return Promise.reject(new Error("setShadowsEnabled is not supported by this controller"))
        }
        return ext.setShadowsEnabled(enabled)
    }

    /** Replaces the 2-cascade directional shadow configuration for subsequent frames. */
    setShadowConfig(config: ShadowConfig): Promise<void> {
        let normalized: ShadowConfig
        try {
            normalized = validateShadowConfig(config)
        } catch (err) {
            return Promise.reject(err)
        }
        const ext = this.controller as unknown as RenderingControllerExt
        if (typeof ext.setShadowConfig !== "function") {
            return Promise.reject(new Error("setShadowConfig is not supported by this controller"))
        }
        return ext.setShadowConfig(normalized)
    }

    /** Evicts off-screen cached tiles and releases spare GPU and CPU caches. */
    reduceMemoryUse(): Promise<void> {
        const ext = this.controller as unknown as RenderingControllerExt
        if (typeof ext.reduceMemoryUse !== "function") {
            return Promise.reject(new Error("reduceMemoryUse is not supported by this controller"))
        }
        return ext.reduceMemoryUse()
    }

    /** Projects `[lng, lat]` or `{lng, lat}` into CSS pixels, or `null` behind the camera or horizon. */
    project(lngLat: LngLatLike): Promise<PointLike | null> {
        return this.controller.project(lngLat)
    }

    /** Batch-projects packed `[lng0, lat0, ...]` coordinates into `[x0, y0, ...]` (`NaN` when hidden). */
    projectPoints(lngLats: Float64Array): Promise<Float64Array> {
        return this.controller.projectPoints(lngLats)
    }

    /** Unprojects CSS pixels `[x, y]` onto the ground surface, or `null` when pointing into sky. */
    unproject(point: PointLike): Promise<[number, number] | null> {
        return this.controller.unproject(point)
    }

    /** Shows or hides the built-in GPU navigation HUD buttons when the host renders its own UI. */
    setHudVisible(visible: boolean): void {
        (this.controller as unknown as { setHudVisible?: (v: boolean) => void }).setHudVisible?.(visible)
    }

    /** Subscribes to post-frame camera updates (no-op unless built with `--arena-telemetry`). */
    setArenaCameraListener(listener: ((camera: CameraState) => void) | null): void {
        if (ARENA_TELEMETRY) {
            (this.controller as unknown as ArenaControllerExt).setArenaCameraListener?.(listener)
        }
    }

    /** Subscribes to per-frame stats and stage breakdown (no-op unless built with `--arena-telemetry`). */
    setArenaTelemetryListener(listener: ((telemetry: ArenaFrameTelemetry) => void) | null): void {
        if (ARENA_TELEMETRY) {
            (this.controller as unknown as ArenaControllerExt).setArenaTelemetryListener?.(listener)
        }
    }

    /** Resolves once initial tile/glyph/sprite loading has finished (without waiting for fade animations). */
    waitArenaLoaded(): Promise<CameraState> {
        if (ARENA_TELEMETRY) {
            const fn = (this.controller as unknown as ArenaControllerExt).waitArenaLoaded
            if (fn) return fn.call(this.controller)
        }
        return this.waitArenaIdle()
    }

    /** Resolves once the map has settled after loading/animating (falls back to `getCamera` without `--arena-telemetry`). */
    waitArenaIdle(): Promise<CameraState> {
        if (ARENA_TELEMETRY) {
            const fn = (this.controller as unknown as ArenaControllerExt).waitArenaIdle
            if (fn) return fn.call(this.controller)
        }
        return this.getCamera()
    }

    /** Tears down the running map event loop, workers, and GPU resources, as GL JS `remove`. */
    remove(): void {
        this.removeDomListeners()
        this.mouseListeners.clear()
        if (this.moveListeners.size > 0) {
            this.moveListeners.clear()
            this.controller.setCameraListener(null)
        }
        if (this.missingImageListeners.size > 0) {
            this.missingImageListeners.clear()
            ;(this.controller as unknown as SpriteControllerExt).setStyleImageMissingListener?.(null)
        }
        this.controller.remove()
    }

    /** Alias for `remove()`. */
    destroy(): void {
        this.remove()
    }
}

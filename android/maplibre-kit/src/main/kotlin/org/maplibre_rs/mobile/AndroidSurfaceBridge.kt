package org.maplibre_rs.mobile

import android.view.Surface

/**
 * Minimal JNI bridge acquiring and releasing `ANativeWindow*` pointers so [uniffi.maplibre_mobile.MapController]
 * can render directly into an Android `SurfaceView` via `wgpu` (`Vulkan` / `GLES`) with zero CPU readback.
 */
object AndroidSurfaceBridge {
    init {
        System.loadLibrary("maplibre_mobile")
    }

    external fun nativeWindowFromSurface(surface: Surface): Long
    external fun nativeWindowRelease(windowPtr: Long)
}

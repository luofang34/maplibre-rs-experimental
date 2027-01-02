//! Minimal Android JNI shim extracting and releasing `ANativeWindow*` from a Kotlin `Surface`.

use std::ffi::c_void;

use jni::{
    objects::{JClass, JObject},
    sys::jlong,
    EnvUnowned,
};

#[expect(
    unsafe_code,
    reason = "Declares the two NDK functions that turn a Surface into an ANativeWindow"
)]
#[link(name = "android")]
unsafe extern "C" {
    fn ANativeWindow_fromSurface(env: *mut c_void, surface: *mut c_void) -> *mut c_void;
    fn ANativeWindow_release(window: *mut c_void);
}

/// Acquires a retained `ANativeWindow*` handle from an Android `android.view.Surface`.
#[expect(
    unsafe_code,
    reason = "JNI bridge acquiring ANativeWindow* from android.view.Surface"
)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_maplibre_1rs_mobile_AndroidSurfaceBridge_nativeWindowFromSurface(
    env: EnvUnowned<'_>,
    _class: JClass<'_>,
    surface: JObject<'_>,
) -> jlong {
    if surface.is_null() {
        return 0;
    }
    let raw_env = env.as_raw().cast::<c_void>();
    let raw_surface = surface.as_raw().cast::<c_void>();
    // SAFETY: Caller passes a valid JNIEnv and non-null android.view.Surface reference.
    let window = unsafe { ANativeWindow_fromSurface(raw_env, raw_surface) };
    window as usize as jlong
}

/// Releases an `ANativeWindow*` previously returned by `nativeWindowFromSurface`.
#[expect(
    unsafe_code,
    reason = "JNI bridge releasing a retained ANativeWindow* handle"
)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_maplibre_1rs_mobile_AndroidSurfaceBridge_nativeWindowRelease(
    _env: EnvUnowned<'_>,
    _class: JClass<'_>,
    window_ptr: jlong,
) {
    if window_ptr == 0 {
        return;
    }
    // SAFETY: Caller guarantees `window_ptr` came from `nativeWindowFromSurface` and is released once.
    unsafe { ANativeWindow_release(window_ptr as usize as *mut c_void) };
}

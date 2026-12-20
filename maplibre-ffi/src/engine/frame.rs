//! Frame pacing, memory-pressure reporting, and zero-copy Metal presentation helpers.

use std::time::Duration;

use super::MapEngine;
use crate::types::FfiError;

impl MapEngine {
    /// Whether the map has immediately actionable work ready to render without spinning while
    /// remote tile fetches are merely waiting in flight.
    pub fn has_ready_work(&self) -> Result<bool, FfiError> {
        Ok(self
            .runtime
            .handle()
            .call_blocking(|map| map.has_ready_work())?)
    }

    /// Reports available process memory in bytes (`0` clears the cap) so the renderer adjusts
    /// tile and upload budgets under pressure.
    pub fn set_available_memory(&self, available_bytes: u64) -> Result<(), FfiError> {
        let cap = (available_bytes > 0).then_some(available_bytes);
        self.runtime.handle().call_blocking(move |map| {
            map.set_available_memory(cap);
        })?;
        Ok(())
    }

    /// Advances the frame clock by `dt_seconds` and executes one live frame without CPU readback.
    pub fn step_frame(&self, dt_seconds: f64) -> Result<(), FfiError> {
        if !dt_seconds.is_finite() || dt_seconds < 0.0 {
            return Err(FfiError::InvalidNumber("dt_seconds"));
        }
        let dt = Duration::from_secs_f64(dt_seconds.min(0.25));
        self.runtime.handle().call_blocking(move |map| {
            map.frame_input_mut().advance(dt);
            map.run_frame()?;
            map.device()
                .poll(wgpu::PollType::Poll)
                .map_err(|err| FfiError::Frame(err.to_string()))?;
            Ok::<(), FfiError>(())
        })??;
        Ok(())
    }

    /// Returns the raw `id<MTLCommandQueue>` pointer address owned by the map on Apple targets,
    /// or `0` on non-Apple targets or when Metal is unavailable.
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[expect(
        unsafe_code,
        reason = "Zero-copy Apple Metal presentation extracts the wgpu-owned MTLCommandQueue handle"
    )]
    pub fn metal_command_queue_ptr(&self) -> Result<usize, FfiError> {
        Ok(self.runtime.handle().call_blocking(|map| {
            // SAFETY: The map owns the wgpu queue and keeps the Metal command queue alive.
            unsafe { map.queue().inner().as_hal::<wgpu::hal::api::Metal>() }
                .map_or(0, |queue| std::ptr::from_ref(queue.as_raw()) as usize)
        })?)
    }

    /// Returns `0` on non-Apple targets.
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    pub fn metal_command_queue_ptr(&self) -> Result<usize, FfiError> {
        Ok(0)
    }

    /// Advances one live frame and returns the raw `id<MTLTexture>` pointer address of the
    /// offscreen `Bgra8Unorm` target on Apple targets (`0` on non-Apple targets).
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[expect(
        unsafe_code,
        reason = "Zero-copy Apple Metal presentation extracts the wgpu-owned MTLTexture handle"
    )]
    pub fn render_metal_texture_ptr(&self, dt_seconds: f64) -> Result<usize, FfiError> {
        if !dt_seconds.is_finite() || dt_seconds < 0.0 {
            return Err(FfiError::InvalidNumber("dt_seconds"));
        }
        let dt = Duration::from_secs_f64(dt_seconds.min(0.25));
        self.runtime.handle().call_blocking(move |map| {
            map.frame_input_mut().advance(dt);
            map.run_frame()?;
            map.device()
                .poll(wgpu::PollType::Poll)
                .map_err(|err| FfiError::Frame(err.to_string()))?;
            let Some(texture) = map.head_texture() else {
                return Err(FfiError::MissingTargetTexture);
            };
            // SAFETY: The map owns the offscreen render texture until the next resize/frame.
            let ptr = unsafe { texture.as_hal::<wgpu::hal::api::Metal>() }
                .map_or(0, |tex| std::ptr::from_ref(tex.raw_handle()) as usize);
            Ok::<usize, FfiError>(ptr)
        })?
    }

    /// Advances one live frame and returns `0` on non-Apple targets.
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    pub fn render_metal_texture_ptr(&self, dt_seconds: f64) -> Result<usize, FfiError> {
        self.step_frame(dt_seconds)?;
        Ok(0)
    }
}

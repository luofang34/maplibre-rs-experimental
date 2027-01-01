//! Shared browser worker wire protocol, transferables, allocator, and tile-worker calls.
//!
//! Used by both `web-tile-worker` (render-free CPU tile workers) and `web` (main-thread and
//! offscreen WebGPU/WebGL2 browser renderer) so `web-tile-worker` never depends on `web`.

#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::todo,
        clippy::unimplemented
    )
)]
#![deny(unused_imports)]
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

pub mod alloc;
pub mod error;
#[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
pub mod image_provider;
pub mod kernel;
#[cfg(target_arch = "wasm32")]
pub mod startup;
#[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
pub mod tag;
#[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
pub mod transferables;
#[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
pub mod wire;
#[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
pub mod worker_calls;

pub use error::{WebError, WorkerJsError};
pub use kernel::image_providers;
#[cfg(target_arch = "wasm32")]
pub use kernel::{UsedOffscreenKernelEnvironment, WHATWGOffscreenKernelEnvironment};
#[cfg(target_arch = "wasm32")]
pub use startup::{init_wasm_runtime, seed_preloaded_asset, seed_preloaded_sprite_rgba};
#[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
pub use worker_calls::{bind_worker_reply_port, set_kernel_config, TileWorkerCalls};

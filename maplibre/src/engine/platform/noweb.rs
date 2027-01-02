//! Native HTTP, task scheduling and Tokio runtime entry points.

#![deny(missing_docs)]

use std::{
    future::Future,
    sync::atomic::{AtomicUsize, Ordering},
};

#[cfg(feature = "sqlite")]
use crate::io::mbtiles::MbtilesClient;
#[cfg(feature = "pmtiles")]
use crate::io::pmtiles::PmtilesClient;
use crate::{
    environment::{OffscreenKernel, OffscreenKernelConfig},
    io::{
        resource_loader::SharedLoader,
        source_client::{limiter::comfortable_decode_limit, HttpSourceClient, SourceClient},
    },
    platform::http_client::ReqwestHttpClient,
};

pub mod http_client;
pub mod scheduler;
pub mod trace;

/// Default native HTTP transport stack supporting HTTP(S) plus enabled `mbtiles://` and
/// `pmtiles://` protocol adapters.
#[cfg(all(feature = "sqlite", feature = "pmtiles"))]
pub type NativeHttpClient = MbtilesClient<PmtilesClient<ReqwestHttpClient>>;
/// Default native HTTP transport stack supporting `mbtiles://` and HTTP(S).
#[cfg(all(feature = "sqlite", not(feature = "pmtiles")))]
pub type NativeHttpClient = MbtilesClient<ReqwestHttpClient>;
/// Default native HTTP transport stack supporting `pmtiles://` and HTTP(S).
#[cfg(all(not(feature = "sqlite"), feature = "pmtiles"))]
pub type NativeHttpClient = PmtilesClient<ReqwestHttpClient>;
/// Default native HTTP transport stack backed directly by `ReqwestHttpClient`.
#[cfg(all(not(feature = "sqlite"), not(feature = "pmtiles")))]
pub type NativeHttpClient = ReqwestHttpClient;

/// Constructs a [`NativeHttpClient`] with optional disk cache directory `cache_path`.
pub fn native_http_client<P: Into<std::path::PathBuf>>(cache_path: Option<P>) -> NativeHttpClient {
    let client = ReqwestHttpClient::new(cache_path);
    #[cfg(feature = "pmtiles")]
    let client = PmtilesClient::new(client);
    #[cfg(feature = "sqlite")]
    let client = MbtilesClient::new(client);
    client
}

/// Threads of [`run_multithreaded`]: its workers, and the most that may block. Tiles are decoded
/// on both, and archives are read on the blocking threads, so there are more of those than
/// decodes.
pub fn runtime_threads() -> (usize, usize) {
    let decodes = comfortable_decode_limit();
    (decodes.max(2), decodes + 2)
}

/// Creates an I/O- and timer-enabled Tokio runtime and blocks until `future` completes.
/// The runtime is dropped before this function returns; detached work must finish before
/// the supplied future if its results are required.
///
/// # Errors
/// Returns an [`std::io::Error`] if the Tokio runtime cannot be constructed.
pub fn run_multithreaded<F: Future>(future: F) -> std::io::Result<F::Output> {
    let (workers, blocking) = runtime_threads();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .max_blocking_threads(blocking)
        .enable_io()
        .enable_time()
        .thread_name_fn(|| {
            static ATOMIC_ID: AtomicUsize = AtomicUsize::new(0);
            let id = ATOMIC_ID.fetch_add(1, Ordering::SeqCst);
            format!("maplibre-rs-pool-{id}")
        })
        .on_thread_start(|| {
            #[cfg(feature = "trace")]
            tracing_tracy::client::set_thread_name!("tokio-runtime-worker");

            log::info!("Worker thread started")
        })
        .build()?;
    Ok(runtime.block_on(future))
}

/// Drives `future` to completion on a current-thread Tokio runtime with I/O and timers enabled.
#[cfg(test)]
#[cfg(feature = "headless")]
pub(crate) fn run_current_thread<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("failed to build current-thread Tokio runtime")
        .block_on(future)
}

/// Worker services that construct a Reqwest source client using the configured cache directory.
pub struct ReqwestOffscreenKernelEnvironment(OffscreenKernelConfig);

impl OffscreenKernel for ReqwestOffscreenKernelEnvironment {
    type HttpClient = SharedLoader;

    fn create(config: OffscreenKernelConfig) -> Self {
        ReqwestOffscreenKernelEnvironment(config)
    }

    fn source_client(&self) -> SourceClient<Self::HttpClient> {
        let loader = self.0.loader.clone().unwrap_or_else(|| {
            SharedLoader::new(native_http_client::<String>(self.0.cache_directory.clone()))
        });
        SourceClient::new(HttpSourceClient::new(loader))
            .with_asset_cache(self.0.asset_cache.clone())
            .with_image_providers(self.0.image_providers.clone())
    }
}

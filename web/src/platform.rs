pub use maplibre::platform::http_client;
pub use maplibre_web_wire::{
    alloc, image_providers, UsedOffscreenKernelEnvironment, WHATWGOffscreenKernelEnvironment,
};

#[cfg(target_feature = "atomics")]
pub mod multithreaded;

#[cfg(not(target_feature = "atomics"))]
pub mod singlethreaded;

#[cfg(target_feature = "atomics")]
pub type UsedRasterTransferables = maplibre::raster::DefaultRasterTransferables;
#[cfg(not(target_feature = "atomics"))]
pub type UsedRasterTransferables = singlethreaded::transferables::FlatTransferables;

#[cfg(target_feature = "atomics")]
pub type UsedDemTransferables = maplibre::terrain::DefaultDemTransferables;
#[cfg(not(target_feature = "atomics"))]
pub type UsedDemTransferables = singlethreaded::transferables::FlatTransferables;

#[cfg(target_feature = "atomics")]
pub type UsedVectorTransferables = maplibre::vector::DefaultVectorTransferables;
#[cfg(not(target_feature = "atomics"))]
pub type UsedVectorTransferables = singlethreaded::transferables::FlatTransferables;

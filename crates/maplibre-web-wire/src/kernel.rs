//! Browser offscreen worker kernel environment and shared image-provider registry.

use std::sync::OnceLock;

use maplibre::sdf::assets::ImageProviders;

#[cfg(target_arch = "wasm32")]
mod wasm_kernel {
    use maplibre::{
        environment::{OffscreenKernel, OffscreenKernelConfig},
        io::source_client::{HttpSourceClient, SourceClient},
        platform::http_client::{web_http_client, WebHttpClient},
    };

    /// Offscreen workers fetch map sources with the browser HTTP API.
    pub struct WHATWGOffscreenKernelEnvironment(OffscreenKernelConfig);

    impl OffscreenKernel for WHATWGOffscreenKernelEnvironment {
        type HttpClient = WebHttpClient;

        fn create(config: OffscreenKernelConfig) -> Self {
            WHATWGOffscreenKernelEnvironment(config)
        }

        fn source_client(&self) -> SourceClient<Self::HttpClient> {
            let loader = self.0.loader.clone().unwrap_or_else(web_http_client);
            SourceClient::new(HttpSourceClient::new(loader))
                .with_asset_cache(self.0.asset_cache.clone())
                .with_image_providers(self.0.image_providers.clone())
        }
    }

    /// The offscreen worker kernel environment selected for browser builds.
    pub type UsedOffscreenKernelEnvironment = WHATWGOffscreenKernelEnvironment;
}

#[cfg(target_arch = "wasm32")]
pub use wasm_kernel::{UsedOffscreenKernelEnvironment, WHATWGOffscreenKernelEnvironment};

/// The providers of images that labels name and no sprite supplies, for every map and worker
/// of this WebAssembly module. Workers of a single-threaded build run their own copy of the
/// module, so a host registers its providers in each worker as well as on the page.
static IMAGE_PROVIDERS: OnceLock<ImageProviders> = OnceLock::new();

/// The registry this module's tile workers ask for provided images.
pub fn image_providers() -> &'static ImageProviders {
    IMAGE_PROVIDERS.get_or_init(ImageProviders::default)
}

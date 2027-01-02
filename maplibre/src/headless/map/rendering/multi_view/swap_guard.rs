//! Exhaustive swap state and RAII guard for per-slot resources in multi-view frames.

#[cfg(feature = "raster")]
use crate::raster::cross_fade::RasterCrossFade;
use crate::{
    engine::context::MapContext,
    render::{
        eventually::Eventually,
        frame_signals::signals,
        resource::{Surface, Texture},
        AttachmentKey, Renderer,
    },
    sdf::SymbolDepth,
    tcs::world::World,
    terrain::queue_system::edges::EdgeCache,
};
#[cfg(feature = "experimental")]
use crate::{
    overlay::{HostOverlay, OverlayGpu, ProbeGpu},
    starfield::sun::depth::SunDepth,
};

/// View-scoped renderer and world resources exchanged for the duration of a single slot draw.
///
/// [`Self::swap_with`] destructures every field exhaustively so adding a field fails to compile
/// until its swap target is wired up.
pub(super) struct ViewSlotSwapState {
    pub(super) surface: Surface,
    pub(super) depth_readout: bool,
    pub(super) depth_texture: Eventually<Texture>,
    pub(super) depth_readout_texture: Eventually<Texture>,
    pub(super) multisampling_texture: Eventually<Option<Texture>>,
    pub(super) prepared_for: Option<AttachmentKey>,
    pub(super) symbol_depth: Eventually<SymbolDepth>,
    #[cfg(feature = "experimental")]
    pub(super) sun_depth: Eventually<SunDepth>,
    #[cfg(feature = "experimental")]
    pub(super) overlay: HostOverlay,
    #[cfg(feature = "experimental")]
    pub(super) overlay_gpu: Eventually<OverlayGpu>,
    #[cfg(feature = "experimental")]
    pub(super) probe_gpu: Eventually<ProbeGpu>,
    pub(super) edge_cache: EdgeCache,
    /// The camera the slot drew last; empty before its first frame.
    pub(super) cameras: Vec<[f64; 24]>,
    #[cfg(feature = "raster")]
    pub(super) raster_fade: RasterCrossFade,
}

impl ViewSlotSwapState {
    /// Creates uninitialized slot-scoped attachments wrapping `surface` and `depth_readout`.
    pub(super) fn new(surface: Surface, depth_readout: bool) -> Self {
        Self {
            surface,
            depth_readout,
            depth_texture: Eventually::Uninitialized,
            depth_readout_texture: Eventually::Uninitialized,
            multisampling_texture: Eventually::Uninitialized,
            prepared_for: None,
            symbol_depth: Eventually::Uninitialized,
            #[cfg(feature = "experimental")]
            sun_depth: Eventually::Uninitialized,
            #[cfg(feature = "experimental")]
            overlay: HostOverlay::default(),
            #[cfg(feature = "experimental")]
            overlay_gpu: Eventually::Uninitialized,
            #[cfg(feature = "experimental")]
            probe_gpu: Eventually::Uninitialized,
            edge_cache: EdgeCache::default(),
            cameras: Vec::new(),
            #[cfg(feature = "raster")]
            raster_fade: RasterCrossFade::default(),
        }
    }

    fn swap_with(&mut self, renderer: &mut Renderer, world: &mut World) {
        let Self {
            surface,
            depth_readout,
            depth_texture,
            depth_readout_texture,
            multisampling_texture,
            prepared_for,
            symbol_depth,
            #[cfg(feature = "experimental")]
            sun_depth,
            #[cfg(feature = "experimental")]
            overlay,
            #[cfg(feature = "experimental")]
            overlay_gpu,
            #[cfg(feature = "experimental")]
            probe_gpu,
            edge_cache,
            cameras,
            #[cfg(feature = "raster")]
            raster_fade,
        } = self;

        std::mem::swap(surface, &mut renderer.resources.surface);
        std::mem::swap(depth_readout, &mut renderer.settings.depth_readout);
        std::mem::swap(depth_texture, &mut renderer.resources.depth_texture);
        std::mem::swap(
            depth_readout_texture,
            &mut renderer.resources.depth_readout_texture,
        );
        std::mem::swap(
            multisampling_texture,
            &mut renderer.resources.multisampling_texture,
        );
        std::mem::swap(prepared_for, &mut renderer.resources.prepared_for);
        if let Some(world_symbol_depth) = world.resources.get_mut::<Eventually<SymbolDepth>>() {
            std::mem::swap(symbol_depth, world_symbol_depth);
        }
        #[cfg(feature = "experimental")]
        if let Some(world_sun_depth) = world.resources.get_mut::<Eventually<SunDepth>>() {
            std::mem::swap(sun_depth, world_sun_depth);
        }
        #[cfg(feature = "experimental")]
        if let Some(world_overlay) = world.resources.get_mut::<HostOverlay>() {
            std::mem::swap(overlay, world_overlay);
        }
        #[cfg(feature = "experimental")]
        if let Some(world_overlay_gpu) = world.resources.get_mut::<Eventually<OverlayGpu>>() {
            std::mem::swap(overlay_gpu, world_overlay_gpu);
        }
        #[cfg(feature = "experimental")]
        if let Some(world_probe_gpu) = world.resources.get_mut::<Eventually<ProbeGpu>>() {
            std::mem::swap(probe_gpu, world_probe_gpu);
        }
        std::mem::swap(edge_cache, world.resources.get_or_init_mut::<EdgeCache>());
        std::mem::swap(cameras, &mut signals(world).cameras);
        #[cfg(feature = "raster")]
        std::mem::swap(
            raster_fade,
            world.resources.get_or_init_mut::<RasterCrossFade>(),
        );
    }
}

/// RAII guard that swaps a [`ViewSlotSwapState`] into [`MapContext`] and restores it on drop.
pub(super) struct ViewSlotGuard<'a> {
    slot: &'a mut ViewSlotSwapState,
    map_context: &'a mut MapContext,
}

impl<'a> ViewSlotGuard<'a> {
    /// Clears any borrowed render target and swaps `slot` into `map_context` until dropped.
    pub(super) fn enter(slot: &'a mut ViewSlotSwapState, map_context: &'a mut MapContext) -> Self {
        map_context.renderer.resources.render_target.take();
        slot.swap_with(&mut map_context.renderer, &mut map_context.world);
        Self { slot, map_context }
    }

    /// Borrows the active [`MapContext`] with the slot's resources swapped in.
    pub(super) fn map_context_mut(&mut self) -> &mut MapContext {
        self.map_context
    }
}

impl Drop for ViewSlotGuard<'_> {
    fn drop(&mut self) {
        self.map_context.renderer.resources.render_target.take();
        self.slot
            .swap_with(&mut self.map_context.renderer, &mut self.map_context.world);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        headless::{create_headless_renderer_with_settings, map::HeadlessMap},
        map::RenderPlugin,
        render::settings::{BufferPoolSizes, Msaa, RendererSettings},
        style::Style,
        window::PhysicalSize,
    };

    struct SwapFixture {
        map: HeadlessMap,
        slot_swap: ViewSlotSwapState,
        map_size: PhysicalSize,
        slot_size: PhysicalSize,
    }

    fn build_fixture() -> Result<SwapFixture, String> {
        crate::headless::map::test_async::run_async(async {
            let settings = RendererSettings {
                msaa: Msaa { samples: 1 },
                buffer_pools: BufferPoolSizes::EMPTY,
                symbol_pools: BufferPoolSizes::EMPTY,
                depth_readout: false,
                ..RendererSettings::default()
            };
            let (kernel, renderer) = create_headless_renderer_with_settings(64, 64, None, settings)
                .await
                .map_err(|err| err.to_string())?;
            let mut map = HeadlessMap::new(
                Style::empty(),
                renderer,
                kernel,
                vec![Box::new(RenderPlugin)],
            )
            .map_err(|err| err.to_string())?;
            let map_size =
                PhysicalSize::new(64, 64).ok_or_else(|| "nonzero map size".to_owned())?;
            let slot_size =
                PhysicalSize::new(32, 32).ok_or_else(|| "nonzero slot size".to_owned())?;
            let slot_surface = Surface::from_slot_size(
                &map.map_context.renderer.device,
                &map.map_context.renderer.adapter,
                slot_size,
                &map.map_context.renderer.settings,
            );
            let mut slot_swap = ViewSlotSwapState::new(slot_surface, true);
            slot_swap.edge_cache.rebuilt = 42;
            map.map_context
                .world
                .resources
                .get_or_init_mut::<EdgeCache>()
                .rebuilt = 7;
            Ok(SwapFixture {
                map,
                slot_swap,
                map_size,
                slot_size,
            })
        })
    }

    #[test]
    fn guard_swaps_in_and_restores_on_normal_drop() -> Result<(), String> {
        let mut fx = build_fixture()?;
        {
            let mut guard = ViewSlotGuard::enter(&mut fx.slot_swap, &mut fx.map.map_context);
            let ctx = guard.map_context_mut();
            assert_eq!(ctx.renderer.resources.surface.size(), fx.slot_size);
            assert!(ctx.renderer.settings.depth_readout);
            assert_eq!(
                ctx.world.resources.get::<EdgeCache>().map(|c| c.rebuilt),
                Some(42)
            );
        }
        assert_eq!(
            fx.map.map_context.renderer.resources.surface.size(),
            fx.map_size
        );
        assert!(!fx.map.map_context.renderer.settings.depth_readout);
        assert_eq!(
            fx.map
                .map_context
                .world
                .resources
                .get::<EdgeCache>()
                .map(|c| c.rebuilt),
            Some(7)
        );
        assert_eq!(fx.slot_swap.surface.size(), fx.slot_size);
        assert!(fx.slot_swap.depth_readout);
        assert_eq!(fx.slot_swap.edge_cache.rebuilt, 42);
        Ok(())
    }

    #[test]
    fn guard_restores_state_on_early_error_return() -> Result<(), String> {
        let mut fx = build_fixture()?;
        let outcome: Result<(), &'static str> = (|| {
            let mut guard = ViewSlotGuard::enter(&mut fx.slot_swap, &mut fx.map.map_context);
            let ctx = guard.map_context_mut();
            assert_eq!(ctx.renderer.resources.surface.size(), fx.slot_size);
            assert!(ctx.renderer.settings.depth_readout);
            assert_eq!(
                ctx.world.resources.get::<EdgeCache>().map(|c| c.rebuilt),
                Some(42)
            );
            Err("simulated stage error")?;
            Ok(())
        })();
        assert_eq!(outcome, Err("simulated stage error"));
        assert_eq!(
            fx.map.map_context.renderer.resources.surface.size(),
            fx.map_size
        );
        assert!(!fx.map.map_context.renderer.settings.depth_readout);
        assert_eq!(
            fx.map
                .map_context
                .world
                .resources
                .get::<EdgeCache>()
                .map(|c| c.rebuilt),
            Some(7)
        );
        assert_eq!(fx.slot_swap.surface.size(), fx.slot_size);
        assert!(fx.slot_swap.depth_readout);
        assert_eq!(fx.slot_swap.edge_cache.rebuilt, 42);
        Ok(())
    }
}

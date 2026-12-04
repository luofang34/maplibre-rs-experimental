//! Geographic-to-screen projection, spherical limb clipping, and terrain elevation sampling.

use cgmath::{InnerSpace, Matrix4, Point2, Vector3, Vector4};

mod polylines;
use polylines::clip_segment_w_and_near;

use super::{
    tessellate::{tessellate_scene, PolylineStyle, ProjectedMarker, ScreenPoint},
    AltitudeMode, HostTracks, TrackMarker,
};
use crate::{
    coords::{LatLon, WorldCoords, TILE_SIZE},
    overlay::OverlayMesh,
    projection::{
        body::Body,
        globe::{
            camera::GlobeCameraState, lat_lon_to_unit_sphere, ray_sphere_intersection,
            unit_sphere_to_lat_lon,
        },
    },
    render::view_state::ViewState,
    style::Style,
    tcs::world::World,
    terrain::sightline::DrawnTerrain,
    window::PhysicalSize,
};

const MAX_COARSE_STEP_RAD: f64 = 1.5_f64 * std::f64::consts::PI / 180.0;
const MAX_COARSE_SUBSTEPS: usize = 128;
const MAX_TERRAIN_SUBDIV_DEPTH: u8 = 4;
const TARGET_TERRAIN_PX: f64 = 28.0;
const SCREEN_CULL_MARGIN_PX: f64 = 192.0;

/// Cache key distinguishing when [`HostTracks`] must re-project onto the viewport.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct TrackViewKey {
    pub(crate) tracks_rev: u64,
    pub(crate) style_rev: u64,
    pub(crate) dem_epoch: u64,
    pub(crate) surface: (u32, u32),
    pub(crate) vp_bits: [[u64; 4]; 4],
    pub(crate) eye_bits: [u64; 3],
    pub(crate) pixel_ratio_bits: u32,
}

impl TrackViewKey {
    /// Captures the exact camera, viewport, and terrain revision key for caching.
    pub(crate) fn capture(
        tracks_rev: u64,
        style: &Style,
        view_state: &ViewState,
        world: &World,
        surface: PhysicalSize,
    ) -> Self {
        let vp_bits = globe_or_flat_vp_bits(style, view_state);
        let eye_bits = crate::render::projection::globe_camera_for_view(view_state)
            .map(|c| {
                let p = c.camera_position();
                [p.x.to_bits(), p.y.to_bits(), p.z.to_bits()]
            })
            .unwrap_or([0; 3]);
        Self {
            tracks_rev,
            style_rev: style.revision(),
            dem_epoch: crate::tcs::tile_epochs::dem_arrival_epoch(world),
            surface: (surface.width(), surface.height()),
            vp_bits,
            eye_bits,
            pixel_ratio_bits: physical_pixel_ratio(world, view_state, surface).to_bits(),
        }
    }
}

fn globe_or_flat_vp_bits(style: &Style, view_state: &ViewState) -> [[u64; 4]; 4] {
    let uses_globe = style.projection.as_ref().is_some_and(|p| {
        p.projection_type
            .globe_transition(view_state.zoom().value())
            > 0.0
    });
    let mat: Matrix4<f64> = if uses_globe {
        crate::render::projection::globe_camera_for_view(view_state)
            .map(|c| c.wgpu_view_projection())
            .unwrap_or_else(|_| view_state.view_projection().0)
    } else {
        view_state.view_projection().0
    };
    let raw: [[f64; 4]; 4] = mat.into();
    raw.map(|col| col.map(f64::to_bits))
}

#[inline]
fn physical_pixel_ratio(world: &World, view_state: &ViewState, surface: PhysicalSize) -> f32 {
    let sx = surface.width() as f64 / view_state.width().max(1.0);
    world
        .resources
        .get::<crate::sdf::provided::DisplayPixelRatio>()
        .map_or(sx as f32, |r| r.0)
        .max(0.5)
}

enum ProjectionBackend<'a> {
    Globe {
        cam: Box<GlobeCameraState>,
        vp: Matrix4<f64>,
        eye: Vector3<f64>,
        core_radius: f64,
        scale_xy: (f64, f64),
        bounds: (f64, f64),
    },
    Flat {
        view_state: &'a ViewState,
        world_size: f64,
        scale_xy: (f64, f64),
        bounds: (f64, f64),
    },
}

struct Projector<'a> {
    world: &'a World,
    view_state: &'a ViewState,
    body: Body,
    terrain: Option<DrawnTerrain<'a>>,
    style_zoom: f64,
    backend: ProjectionBackend<'a>,
}

impl<'a> Projector<'a> {
    fn new(
        style: &Style,
        view_state: &'a ViewState,
        world: &'a World,
        surface: PhysicalSize,
    ) -> Self {
        let body = view_state.body();
        let terrain_index = world
            .resources
            .get::<crate::terrain::coverage::TerrainCoverageIndex>();
        let terrain = (style.terrain.is_some())
            .then_some(terrain_index)
            .flatten()
            .map(|index| DrawnTerrain {
                index,
                tiles: &world.tiles,
                body,
            });
        let sw = f64::from(surface.width().max(1));
        let sh = f64::from(surface.height().max(1));
        let scale_xy = (
            sw / view_state.width().max(1.0),
            sh / view_state.height().max(1.0),
        );
        let transition = style.projection.as_ref().map_or(0.0, |p| {
            p.projection_type
                .globe_transition(view_state.zoom().value())
        });
        let backend = if transition >= 0.5 {
            if let Ok(cam) = crate::render::projection::globe_camera_for_view(view_state) {
                let min_elev = terrain.map_or(0.0, |t| t.index.min_elevation().min(0.0));
                ProjectionBackend::Globe {
                    vp: cam.wgpu_view_projection(),
                    eye: cam.camera_position(),
                    core_radius: body.unit_radius_at(min_elev) - 1e-5,
                    cam: Box::new(cam),
                    scale_xy,
                    bounds: (sw, sh),
                }
            } else {
                flat_backend(view_state, scale_xy, (sw, sh))
            }
        } else {
            flat_backend(view_state, scale_xy, (sw, sh))
        };
        Self {
            world,
            view_state,
            body,
            terrain,
            style_zoom: view_state.style_zoom().value(),
            backend,
        }
    }

    fn resolve_elevation(&self, loc: LatLon, alt_m: f64, mode: AltitudeMode) -> f64 {
        match mode {
            AltitudeMode::ClampToDatum => 0.0,
            AltitudeMode::AbsoluteMeters => {
                if alt_m.is_finite() {
                    alt_m
                } else {
                    0.0
                }
            }
            AltitudeMode::ClampToGround => self
                .terrain
                .and_then(|t| t.ground_at(loc).ok().flatten())
                .or_else(|| {
                    crate::terrain::elevation::ground_under(
                        self.world,
                        loc,
                        self.style_zoom,
                        self.body,
                    )
                })
                .unwrap_or(0.0),
        }
    }

    fn is_occluded(&self, world_pt: Vector3<f64>) -> bool {
        let ProjectionBackend::Globe {
            eye, core_radius, ..
        } = &self.backend
        else {
            return false;
        };
        let to_pt = world_pt - *eye;
        let len_sq = to_pt.magnitude2();
        if len_sq < 1e-24 {
            return false;
        }
        let len = len_sq.sqrt();
        let dir = to_pt / len;
        ray_sphere_intersection(*eye, dir, *core_radius)
            .is_some_and(|hit| hit.t_min > 0.0 && hit.t_min < len * (1.0 - 1e-6))
    }

    fn world_point(&self, unit: Vector3<f64>, alt_m: f64, mode: AltitudeMode) -> Vector3<f64> {
        let loc = unit_sphere_to_lat_lon(unit);
        let elev = self.resolve_elevation(loc, alt_m, mode);
        unit * self.body.unit_radius_at(elev)
    }

    fn project_clip_globe(&self, world_pt: Vector3<f64>) -> Option<Vector4<f64>> {
        let ProjectionBackend::Globe { vp, .. } = &self.backend else {
            return None;
        };
        let clip = (*vp) * world_pt.extend(1.0);
        if [clip.x, clip.y, clip.z, clip.w]
            .iter()
            .all(|v| v.is_finite())
        {
            Some(clip)
        } else {
            None
        }
    }

    fn clip_to_screen(&self, clip: Vector4<f64>) -> Option<ScreenPoint> {
        let ProjectionBackend::Globe { cam, scale_xy, .. } = &self.backend else {
            return None;
        };
        if clip.w <= 1e-7 {
            return None;
        }
        let ndc = clip.truncate() / clip.w;
        if !(0.0..=1.0).contains(&ndc.z) {
            return None;
        }
        let logical = cam.ndc_to_pixel(Point2::new(ndc.x, ndc.y));
        Some(ScreenPoint {
            pos: [
                (logical.x * scale_xy.0) as f32,
                (logical.y * scale_xy.1) as f32,
            ],
            depth: (ndc.z as f32).clamp(0.0, 1.0),
        })
    }

    fn inside_padded_screen(&self, pt: ScreenPoint) -> bool {
        let (w, h) = match self.backend {
            ProjectionBackend::Globe { bounds, .. } | ProjectionBackend::Flat { bounds, .. } => {
                bounds
            }
        };
        let x = f64::from(pt.pos[0]);
        let y = f64::from(pt.pos[1]);
        x >= -SCREEN_CULL_MARGIN_PX
            && x <= w + SCREEN_CULL_MARGIN_PX
            && y >= -SCREEN_CULL_MARGIN_PX
            && y <= h + SCREEN_CULL_MARGIN_PX
    }

    fn project_segment_globe(
        &self,
        p0: Vector3<f64>,
        p1: Vector3<f64>,
    ) -> Option<(ScreenPoint, ScreenPoint)> {
        let c0 = self.project_clip_globe(p0)?;
        let c1 = self.project_clip_globe(p1)?;
        let (c0, c1) = clip_segment_w_and_near(c0, c1)?;
        let s0 = self.clip_to_screen(c0)?;
        let s1 = self.clip_to_screen(c1)?;
        if !self.inside_padded_screen(s0) && !self.inside_padded_screen(s1) {
            return None;
        }
        Some((s0, s1))
    }

    fn project_point_flat(
        &self,
        lat: f64,
        lon: f64,
        alt_m: f64,
        mode: AltitudeMode,
        wrap_shift_world_px: f64,
    ) -> Option<ScreenPoint> {
        let ProjectionBackend::Flat {
            view_state,
            scale_xy,
            ..
        } = &self.backend
        else {
            return None;
        };
        let loc = LatLon::new(lat.clamp(-85.051_128, 85.051_128), lon);
        let elev = self.resolve_elevation(loc, alt_m, mode);
        let wc = WorldCoords::from_lat_lon(loc, self.view_state.zoom());
        let clip = view_state.view_projection().project(Vector4::new(
            wc.x + wrap_shift_world_px,
            wc.y,
            elev,
            1.0,
        ));
        if clip.w <= 1e-7
            || ![clip.x, clip.y, clip.z, clip.w]
                .iter()
                .all(|v| v.is_finite())
        {
            return None;
        }
        let ndc = clip.truncate() / clip.w;
        let px = (ndc.x * 0.5 + 0.5) * view_state.width() * scale_xy.0;
        let py = (-ndc.y * 0.5 + 0.5) * view_state.height() * scale_xy.1;
        Some(ScreenPoint {
            pos: [px as f32, py as f32],
            depth: 1.0,
        })
    }

    fn project_marker(&self, m: &TrackMarker, pixel_ratio: f32) -> Option<ProjectedMarker> {
        let [lat, lon, alt] = m.position;
        if !lat.is_finite() || !lon.is_finite() {
            return None;
        }
        let screen = match self.backend {
            ProjectionBackend::Globe { .. } => {
                let unit = lat_lon_to_unit_sphere(LatLon::new(lat, lon));
                let wp = self.world_point(unit, alt, m.altitude_mode);
                if self.is_occluded(wp) {
                    return None;
                }
                let clip = self.project_clip_globe(wp)?;
                self.clip_to_screen(clip)?
            }
            ProjectionBackend::Flat { .. } => {
                self.project_point_flat(lat, lon, alt, m.altitude_mode, 0.0)?
            }
        };
        if !self.inside_padded_screen(screen) {
            return None;
        }
        Some(ProjectedMarker {
            center: screen.pos,
            depth: screen.depth,
            radius_px: m.radius_px * pixel_ratio,
            fill_color: m.fill_color,
            stroke_color: m.stroke_color,
            stroke_width_px: m.stroke_width_px * pixel_ratio,
            outer_ring_radius_px: m.outer_ring_radius_px * pixel_ratio,
            z_order: m.z_order,
        })
    }
}

fn flat_backend<'a>(
    view_state: &'a ViewState,
    scale_xy: (f64, f64),
    bounds: (f64, f64),
) -> ProjectionBackend<'a> {
    let world_size = TILE_SIZE * 2.0_f64.powf(view_state.zoom().value());
    ProjectionBackend::Flat {
        view_state,
        world_size,
        scale_xy,
        bounds,
    }
}

/// Projects and tessellates `tracks` into an [`OverlayMesh`] at physical pixel resolution.
pub(crate) fn collect_track_mesh(
    tracks: &HostTracks,
    style: &Style,
    view_state: &ViewState,
    world: &World,
    surface: PhysicalSize,
) -> OverlayMesh {
    let scene = tracks.scene();
    if scene.is_empty() {
        return OverlayMesh::default();
    }
    let ratio = physical_pixel_ratio(world, view_state, surface);
    let projector = Projector::new(style, view_state, world, surface);
    let mut strips = Vec::with_capacity(scene.polylines.len());
    for poly in &scene.polylines {
        let chains = projector.project_polyline(poly);
        if !chains.is_empty() {
            strips.push((
                PolylineStyle {
                    z_order: poly.z_order,
                    core_color: poly.color,
                    casing_color: poly.casing_color,
                    core_width_px: poly.width_px * ratio,
                    casing_width_px: poly.casing_width_px * ratio,
                    dash_px: [poly.dash_px[0] * ratio, poly.dash_px[1] * ratio],
                    dash_phase_px: poly.dash_phase_px * ratio,
                },
                chains,
            ));
        }
    }
    let mut markers = Vec::with_capacity(scene.markers.len());
    for marker in &scene.markers {
        if let Some(projected) = projector.project_marker(marker, ratio) {
            markers.push(projected);
        }
    }
    tessellate_scene(&mut strips, &mut markers)
}

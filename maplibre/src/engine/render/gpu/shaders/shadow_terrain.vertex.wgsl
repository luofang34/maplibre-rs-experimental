// @include terrain_surface.wgsl.part

struct ShadowCasterUniforms {
    cascade_vp: mat4x4<f32>,
    shadow_origin_merc: vec4<f32>,
};

@group(0) @binding(0) var<uniform> caster: ShadowCasterUniforms;
@group(1) @binding(0) var<uniform> terrain_tile: TerrainTileUniforms;
@group(1) @binding(1) var dem_texture: texture_2d<f32>;
@group(1) @binding(4) var edge_heights: texture_2d<f32>;

@vertex
fn main(
    @location(0) raw_position: vec2<i32>,
    @location(1) _skirt: vec2<u32>,
) -> @builtin(position) vec4<f32> {
    let position = clamp(vec2<f32>(raw_position), vec2<f32>(0.0), vec2<f32>(TERRAIN_EXTENT));
    let elevation = stitched_elevation(position, terrain_elevation(position));
    let d_merc = (terrain_tile.tile_mercator_coords.xy - caster.shadow_origin_merc.xy)
        + position * terrain_tile.tile_mercator_coords.zw;
    let world_pos_m = vec3<f32>(d_merc * caster.shadow_origin_merc.z, elevation);
    var clip = caster.cascade_vp * vec4<f32>(world_pos_m, 1.0);
    clip.z = max(clip.z, 0.0);
    return clip;
}

@fragment
fn depth_fragment() {}

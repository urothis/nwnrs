// Native NWN effect batch renderer.
//
// The Mesh3d attached to an effect batch is an immutable fixed-size draw
// envelope. Actual vertices are uploaded to the material storage buffer when
// the simulation revision changes, so the render path never mutates Assets<Mesh>
// while particles, ribbons, or dangly vertices are moving.

import bevy_pbr::render::{
    mesh_functions,
    mesh_view_bindings::view,
    view_transformations::position_world_to_clip,
};

struct EffectHeader {
    params: vec4<f32>,
    range: vec4<u32>,
}

struct EffectVertex {
    position: vec4<f32>,
    uv_side: vec4<f32>,
    color: vec4<f32>,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(0)
var<storage, read> effect_headers: array<EffectHeader>;

@group(constants::MATERIAL_BIND_GROUP) @binding(1)
var<storage, read> effect_vertices: array<EffectVertex>;

@group(constants::MATERIAL_BIND_GROUP) @binding(2)
var effect_texture: texture_2d<f32>;

@group(constants::MATERIAL_BIND_GROUP) @binding(3)
var effect_sampler: sampler;

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
}

@vertex
fn vertex(
    @builtin(vertex_index) vertex_index: u32,
    @builtin(instance_index) instance_index: u32,
) -> VertexOutput {
    var output: VertexOutput;
    let tag = mesh_functions::get_tag(instance_index);
    let effect_header = effect_headers[tag];
    let vertex_count = effect_header.range.y;
    if vertex_index >= vertex_count {
        // Keep inactive slots outside the clip volume. The fixed envelope can
        // therefore be drawn without changing its vertex/index range.
        output.clip_position = vec4<f32>(0.0, 0.0, 2.0, 1.0);
        output.uv = vec2<f32>(0.0);
        output.color = vec4<f32>(0.0);
        return output;
    }

    let source = effect_vertices[effect_header.range.x + vertex_index];
    var local_position = source.position.xyz;
    let effect_kind = u32(effect_header.params.x + 0.5);
    // Ribbon vertices carry side (-1/+1) in uv_side.z. The simulation keeps
    // the trail camera-independent; this stable local-X expansion gives a
    // visible strip while leaving the rest of the effect data untouched.
    if effect_kind == 1u {
        local_position = vec3<f32>(
            local_position.x + source.uv_side.z * effect_header.params.y,
            local_position.y,
            local_position.z,
        );
    }
    if effect_kind == 3u {
        local_position += vec3<f32>(source.uv_side.w, source.position.w, 0.0);
    }

    let world_from_local = mesh_functions::get_world_from_local(instance_index);
    var world_position = mesh_functions::mesh_position_local_to_world(
        world_from_local,
        vec4<f32>(local_position, 1.0),
    );
    if effect_kind == 0u {
        // Camera basis is view-local, so one billboard batch renders correctly
        // in every camera without a main-world "first camera" transform.
        world_position += vec4<f32>(
            normalize(view.world_from_view[0].xyz) * source.uv_side.w
                + normalize(view.world_from_view[1].xyz) * source.position.w,
            0.0,
        );
    }
    if effect_kind == 4u {
        let light_position = world_position.xyz;
        let camera_position = view.world_position;
        let camera_forward = -normalize(view.world_from_view[2].xyz);
        if dot(light_position - camera_position, camera_forward) <= 0.0 {
            output.clip_position = vec4<f32>(0.0, 0.0, 2.0, 1.0);
            output.uv = source.uv_side.xy;
            output.color = vec4<f32>(0.0);
            return output;
        }
        var light_to_camera = camera_position - light_position;
        if length(light_to_camera) <= 0.0001 {
            light_to_camera = -camera_forward;
        }
        let axis = normalize(light_to_camera);
        let flare_center = light_position + axis * effect_header.params.z;
        world_position = vec4<f32>(
            flare_center
                + normalize(view.world_from_view[0].xyz) * source.uv_side.w * effect_header.params.y
                + normalize(view.world_from_view[1].xyz) * source.position.w * effect_header.params.y,
            1.0,
        );
    }
    output.clip_position = position_world_to_clip(world_position.xyz);
    output.uv = source.uv_side.xy;
    output.color = source.color;
    return output;
}

@fragment
fn fragment(input: VertexOutput) -> @location(0) vec4<f32> {
    let sampled = textureSample(effect_texture, effect_sampler, input.uv);
    let color = input.color * sampled;
    if color.a <= 0.001 {
        discard;
    }
    return color;
}

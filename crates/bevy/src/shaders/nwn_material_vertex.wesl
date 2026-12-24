// StandardMaterial-compatible vertex path with an opt-in NWN animmesh pose.
// Ordinary and native-morph meshes follow Bevy's stock implementation. Only
// graph clips that need animated UVs/face topology read the extra storage
// buffer selected by MeshTag.

import bevy_pbr::render::{
    mesh_bindings::mesh,
    mesh_functions,
    mesh_functions::get_tag,
    skinning,
    morph::{morph_position, morph_normal, morph_tangent},
    forward_io::{Vertex, VertexOutput, UncompressedVertex, decompress_vertex},
    view_transformations::position_world_to_clip,
};

struct NwnLightUniform {
    position_radius: vec4<f32>,
    color_multiplier: vec4<f32>,
    ambient_only: f32,
};

struct NwnLightUniforms {
    ambient: array<NwnLightUniform, 4>,
    dynamic: array<NwnLightUniform, 4>,
    counts: vec4<f32>,
};

struct NwnMaterialBufferEntry {
    color_alpha: vec4<f32>,
    self_illumination: vec4<f32>,
    light_radius: vec4<f32>,
    animmesh: vec4<f32>,
    lights: NwnLightUniforms,
};

struct NwnAnimMeshGpuVertex {
    position: vec4<f32>,
    normal: vec4<f32>,
    uv: vec4<f32>,
};

@group(constants::MATERIAL_BIND_GROUP) @binding(103)
var<storage, read> nwn_material_instances: array<NwnMaterialBufferEntry>;

@group(constants::MATERIAL_BIND_GROUP) @binding(104)
var<storage, read> nwn_animmesh_vertices: array<NwnAnimMeshGpuVertex>;

@if(MORPH_TARGETS)
fn nwn_morph_vertex(vertex_in: UncompressedVertex, instance_index: u32) -> UncompressedVertex {
    var vertex = vertex_in;
    let first_vertex = mesh[instance_index].first_vertex_index;
    let vertex_index = vertex.index - first_vertex;
    let descriptor = mesh[instance_index].morph_descriptor_index;
    let weight_count = bevy_pbr::render::morph::layer_count(descriptor);
    for (var i: u32 = 0u; i < weight_count; i += 1u) {
        let weight = bevy_pbr::render::morph::weight_at(i, descriptor);
        if weight == 0.0 {
            continue;
        }
        vertex.position += weight * morph_position(vertex_index, i, descriptor);
@if(VERTEX_NORMALS)
        vertex.normal += weight * morph_normal(vertex_index, i, descriptor);
@if(VERTEX_TANGENTS)
        vertex.tangent += vec4<f32>(weight * morph_tangent(vertex_index, i, descriptor), 0.0);
    }
    return vertex;
}

@vertex
fn vertex(
    vertex_no_morph: Vertex,
    @if(!MORPH_TARGETS) @builtin(vertex_index) raw_vertex_index: u32,
) -> VertexOutput {
    var out: VertexOutput;
    let decoded = decompress_vertex(vertex_no_morph, vertex_no_morph.instance_index);
    @if(MORPH_TARGETS)
    var vertex = nwn_morph_vertex(decoded, vertex_no_morph.instance_index);
    @else
    var vertex = decoded;

    let instance_index = vertex_no_morph.instance_index;
    let state = nwn_material_instances[get_tag(instance_index)];
    let first_vertex = mesh[instance_index].first_vertex_index;
@if(MORPH_TARGETS)
    let absolute_vertex_index = vertex.index;
@else
    let absolute_vertex_index = raw_vertex_index;
    let local_vertex_index = absolute_vertex_index - first_vertex;
    let fallback_enabled = state.animmesh.z > 0.5;
    let fallback_count = u32(max(state.animmesh.y, 0.0));
    let fallback_active = fallback_enabled && local_vertex_index < fallback_count;
    if fallback_active {
        let source_index = u32(max(state.animmesh.x, 0.0)) + local_vertex_index;
        let source = nwn_animmesh_vertices[source_index];
        vertex.position = source.position.xyz;
@if(VERTEX_NORMALS)
        vertex.normal = source.normal.xyz;
@if(VERTEX_UVS_A)
        vertex.uv = source.uv.xy;
    }

    let mesh_world_from_local = mesh_functions::get_world_from_local(instance_index);
@if(SKINNED)
    var world_from_local = skinning::skin_model(
        vertex.joint_indices,
        vertex.joint_weights,
        instance_index,
    );
@else
    var world_from_local = mesh_world_from_local;

@if(VERTEX_NORMALS && SKINNED)
    out.world_normal = skinning::skin_normals(world_from_local, vertex.normal);
@if(VERTEX_NORMALS && !SKINNED)
    out.world_normal = mesh_functions::mesh_normal_local_to_world(vertex.normal, instance_index);

@if(VERTEX_POSITIONS) {
    out.world_position = mesh_functions::mesh_position_local_to_world(
        world_from_local,
        vec4<f32>(vertex.position, 1.0),
    );
    out.position = position_world_to_clip(out.world_position.xyz);
    if fallback_enabled && !fallback_active {
        // The authored face override contains fewer corners than the immutable
        // source mesh. Keep the unused draw slots outside the clip volume.
        out.position = vec4<f32>(0.0, 0.0, 2.0, 1.0);
    }
}

@if(VERTEX_UVS_A)
    out.uv = vertex.uv;
@if(VERTEX_UVS_B)
    out.uv_b = vertex.uv_b;
@if(VERTEX_TANGENTS)
    out.world_tangent = mesh_functions::mesh_tangent_local_to_world(
        world_from_local,
        vertex.tangent,
        instance_index,
    );
@if(VERTEX_COLORS)
    out.color = vertex.color;
@if(VERTEX_OUTPUT_INSTANCE_INDEX)
    out.instance_index = instance_index;
@if(VISIBILITY_RANGE_DITHER)
    out.visibility_range_dither = mesh_functions::get_visibility_range_dither_level(
        instance_index,
        mesh_world_from_local[3],
    );
    return out;
}

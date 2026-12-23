// Aurora extension for Bevy's StandardMaterial.
//
// StandardMaterial owns texture sampling, alpha handling, normal mapping,
// shadows, prepass output, and the native PBR lighting path. This extension
// only applies NWN values that have no native equivalent yet. In particular,
// the NWN ambient factor remains in the extension uniform so model conversion
// does not need a second material implementation or copy-on-write material
// assets.

import bevy_pbr::render::{
    forward_io::{VertexOutput, FragmentOutput},
    mesh_functions::get_tag,
    pbr_fragment::pbr_input_from_standard_material,
    pbr_functions::{alpha_discard, apply_pbr_lighting, main_pass_post_lighting_processing},
    pbr_types::STANDARD_MATERIAL_FLAGS_UNLIT_BIT,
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

struct NwnMaterialUniform {
    ambient: vec4<f32>,
};

struct NwnMaterialBufferEntry {
    color_alpha: vec4<f32>,
    self_illumination: vec4<f32>,
    light_radius: vec4<f32>,
    animmesh: vec4<f32>,
    lights: NwnLightUniforms,
};

@group(constants::MATERIAL_BIND_GROUP) @binding(100) var<uniform> nwn_material: NwnMaterialUniform;

// Every NWN material extension points at this one shared storage asset. The
// mesh tag, rather than the material handle, chooses an instance's entry.
@group(constants::MATERIAL_BIND_GROUP) @binding(103) var<storage, read> nwn_material_instances: array<NwnMaterialBufferEntry>;

// This optional binding preserves the NWN specular texture role, which is
// feature-gated in StandardMaterial on some Bevy backends. Bevy's native
// roughness and height maps are used directly by the base material.
@group(constants::MATERIAL_BIND_GROUP) @binding(101) var nwn_specular_texture: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(102) var nwn_specular_sampler: sampler;

fn nwn_one_light(
    light: NwnLightUniform,
    world_position: vec3<f32>,
    normal: vec3<f32>,
) -> vec3<f32> {
    let delta = light.position_radius.xyz - world_position;
    let light_distance = length(delta);
    let radius = light.position_radius.w;
    var attenuation = 1.0;
    if radius > 0.0 {
        attenuation = clamp(1.0 - light_distance / radius, 0.0, 1.0);
    }
    var incidence = 1.0;
    if light.ambient_only < 0.5 && light_distance > 0.0001 {
        incidence = max(dot(normal, delta / light_distance), 0.0);
    }
    return light.color_multiplier.rgb
        * light.color_multiplier.w
        * attenuation
        * incidence;
}

fn nwn_special_lighting(
    state: NwnMaterialBufferEntry,
    world_position: vec3<f32>,
    normal: vec3<f32>,
) -> vec3<f32> {
    var contribution = vec3<f32>(0.0);
    for (var index = 0u; index < 4u; index += 1u) {
        if (f32(index) < state.lights.counts.x) {
            contribution += nwn_one_light(
                state.lights.ambient[index],
                world_position,
                normal,
            );
        }
        if (f32(index) < state.lights.counts.y) {
            contribution += nwn_one_light(
                state.lights.dynamic[index],
                world_position,
                normal,
            );
        }
    }
    return contribution;
}

@fragment
fn fragment(
    vertex_output: VertexOutput,
    @builtin(front_facing) is_front: bool,
) -> FragmentOutput {
    let instance_index = vertex_output.instance_index;
    let material_state = nwn_material_instances[get_tag(instance_index)];
    var material_vertex_output = vertex_output;
    var pbr_input = pbr_input_from_standard_material(material_vertex_output, is_front);

    // Node color and alpha are per primitive and must not mutate the shared
    // StandardMaterial asset. Self-illumination is carried directly by the
    // instance entry while the native emissive texture remains sampled.
    pbr_input.material.base_color = vec4<f32>(
        pbr_input.material.base_color.rgb * material_state.color_alpha.rgb,
        material_state.color_alpha.a,
    );
    pbr_input.material.emissive = vec4<f32>(
        pbr_input.material.emissive.rgb * material_state.self_illumination.rgb,
        pbr_input.material.emissive.a,
    );

    // Preserve StandardMaterial's alpha-mask semantics and native shadow
    // compatibility before applying Aurora's ambient factor.
    pbr_input.material.base_color = alpha_discard(
        pbr_input.material.flags,
        pbr_input.material.alpha_cutoff,
        pbr_input.material.base_color,
    );
    let aurora_environment = max(nwn_material.ambient.rgb, vec3<f32>(0.0));
    pbr_input.material.base_color = vec4<f32>(
        pbr_input.material.base_color.rgb * aurora_environment,
        pbr_input.material.base_color.a,
    );
    @if(VERTEX_UVS_A) {
    // StandardMaterial's specular map is optional in Bevy's feature set. An
    // unbound optional texture resolves to the neutral fallback, so this
    // preserves authored intensity without creating a material variant.
    let specular_texel = textureSample(
        nwn_specular_texture,
        nwn_specular_sampler,
        (pbr_input.material.uv_transform * vec3<f32>(vertex_output.uv, 1.0)).xy,
    );
    pbr_input.material.reflectance *= max(max(specular_texel.r, specular_texel.g), specular_texel.b);
    }

    var out: FragmentOutput;
    if (pbr_input.material.flags & STANDARD_MATERIAL_FLAGS_UNLIT_BIT) == 0u {
        out.color = apply_pbr_lighting(pbr_input);
        let aurora_lighting = nwn_special_lighting(
            material_state,
            vertex_output.world_position.xyz,
            pbr_input.N,
        );
        out.color = vec4<f32>(
            max(
                out.color.rgb + aurora_lighting * pbr_input.material.base_color.rgb,
                vec3<f32>(0.0),
            ),
            out.color.a,
        );
    } else {
        out.color = pbr_input.material.base_color;
    }
    out.color = main_pass_post_lighting_processing(pbr_input, out.color);
    out.color = vec4<f32>(
        out.color.rgb * material_state.light_radius.x,
        out.color.a,
    );

    return out;
}

//! NWN indexes positions and UVs separately. Bevy's [`Mesh`] uses one index for
//! all attributes. Expanding each triangle corner into a position, normal, UV
//! and color keeps seams intact.

use std::collections::HashMap;

use bevy::{
    asset::RenderAssetUsages,
    image::{Image, ImageAddressMode, ImageSampler, ImageSamplerDescriptor},
    math::Vec3,
    mesh::{Indices, Mesh, MeshVertexAttribute, PrimitiveTopology, VertexAttributeValues},
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
};
use nwtypes::{
    dds::{DdsFormat, DdsMipLevel},
    mdl::{NwnFace, NwnPrimitive},
};

use crate::{
    NwnBevyError,
    skinning::{collect_skin_bone_names, source_skin},
};

/// The position-space conversion used by NWN scenes.
///
/// NWN/Aurora authoring is Z-up while Bevy's 3D world is Y-up. Scene roots
/// normally carry this basis as a transform; these helpers are provided for
/// geometry, picking, and tests that need an explicit conversion.
#[must_use]
pub const fn nwn_to_bevy_position(value: [f32; 3]) -> [f32; 3] {
    let [x, y, z] = value;
    [x, z, -y]
}

/// Converts an NWN direction (normal, tangent, or ray) to Bevy coordinates.
#[must_use]
pub const fn nwn_to_bevy_direction(value: [f32; 3]) -> [f32; 3] {
    nwn_to_bevy_position(value)
}

/// A custom UV attribute retained for authored UV sets after Bevy's built-in
/// `UV_0` and `UV_1` attributes.
pub const ATTRIBUTE_NWN_UV_2: MeshVertexAttribute = MeshVertexAttribute::new(
    "Nwn_Uv_2",
    8,
    bevy::render::render_resource::VertexFormat::Float32x2,
);
/// Third authored UV set (source-order slot two).
pub const ATTRIBUTE_NWN_UV_3: MeshVertexAttribute = MeshVertexAttribute::new(
    "Nwn_Uv_3",
    9,
    bevy::render::render_resource::VertexFormat::Float32x2,
);
/// Fourth authored UV set (source-order slot three).
pub const ATTRIBUTE_NWN_UV_4: MeshVertexAttribute = MeshVertexAttribute::new(
    "Nwn_Uv_4",
    10,
    bevy::render::render_resource::VertexFormat::Float32x2,
);
/// Fifth authored UV set (source-order slot four).
pub const ATTRIBUTE_NWN_UV_5: MeshVertexAttribute = MeshVertexAttribute::new(
    "Nwn_Uv_5",
    11,
    bevy::render::render_resource::VertexFormat::Float32x2,
);
/// Sixth authored UV set (source-order slot five).
pub const ATTRIBUTE_NWN_UV_6: MeshVertexAttribute = MeshVertexAttribute::new(
    "Nwn_Uv_6",
    12,
    bevy::render::render_resource::VertexFormat::Float32x2,
);
/// Seventh authored UV set (source-order slot six).
pub const ATTRIBUTE_NWN_UV_7: MeshVertexAttribute = MeshVertexAttribute::new(
    "Nwn_Uv_7",
    13,
    bevy::render::render_resource::VertexFormat::Float32x2,
);

/// The first custom mesh attribute used for danglymesh constraint values.
pub const ATTRIBUTE_NWN_CONSTRAINT: MeshVertexAttribute = MeshVertexAttribute::new(
    "Nwn_Constraint",
    32,
    bevy::render::render_resource::VertexFormat::Float32,
);

/// Expanded NWN primitive.
#[derive(Debug)]
pub struct ConvertedPrimitive {
    /// Bevy mesh containing one complete vertex for every source triangle
    /// corner.
    pub mesh:                  Mesh,
    /// Source position index for each expanded vertex.
    pub source_vertex_indices: Vec<u32>,
    /// Source UV index stream for each authored UV set. Each inner vector is
    /// aligned with the expanded vertices.
    pub source_uv_indices:     Vec<Vec<u32>>,
    /// Face material/surface values in source face order.
    pub face_material_indices: Vec<i32>,
    /// Face smoothing groups in source face order.
    pub face_groups:           Vec<i32>,
    /// Authored multimaterial labels.
    pub surface_labels:        Vec<String>,
    /// Unique source bone names in first-seen order.
    pub bone_names:            Vec<String>,
    /// Whether joint index and joint weight attributes were emitted.
    pub has_skinning:          bool,
    /// Whether a dangly constraint attribute was emitted.
    pub has_constraints:       bool,
}

/// Texture pixels consumed by the Bevy adapter.
///
/// This small renderer-facing value replaces the former dependency on the
/// higher-level document representation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NwnTextureData {
    /// Canonical resource identity used in diagnostics.
    pub resource:   String,
    /// Texture width in pixels.
    pub width:      u32,
    /// Texture height in pixels.
    pub height:     u32,
    /// Decoded, top-left-origin RGBA8 pixels.
    pub rgba8:      Vec<u8>,
    /// Optional compressed first mip, used when `rgba8` is empty.
    pub compressed: Option<NwnCompressedTexture>,
}

/// Compact DDS first-mip data retained until Bevy image conversion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NwnCompressedTexture {
    /// DXT compression format.
    pub format: DdsFormat,
    /// Compressed first-mip bytes.
    pub data:   Vec<u8>,
}

/// Builds a Bevy mesh from an NWN primitive. Expands position and UV indices,
/// keeps face metadata, derives missing normals from smoothing groups and
/// converts valid named weights into skinning attributes.
///
/// # Errors
///
/// Returns [`NwnBevyError`] for invalid indices, dimensions or numeric values.
pub fn convert_primitive(primitive: &NwnPrimitive) -> Result<ConvertedPrimitive, NwnBevyError> {
    validate_positions(primitive)?;
    validate_faces(primitive)?;
    validate_uvs(primitive)?;

    let generated_normals = generated_normals(primitive);
    let bone_names = collect_skin_bone_names(primitive);
    if bone_names.len() > usize::from(u16::MAX) + 1 {
        return Err(geometry_error(format!(
            "primitive references {} bones; Bevy supports at most {} joint indices",
            bone_names.len(),
            usize::from(u16::MAX) + 1
        )));
    }
    let has_skinning = primitive.weight_rows.iter().any(|row| {
        row.iter()
            .any(|influence| influence.weight.is_finite() && influence.weight > 0.0)
    }) && !bone_names.is_empty();
    let has_colors = primitive.color_rows.iter().any(|row| !row.is_empty());
    let has_tangents = primitive
        .tangents
        .iter()
        .any(|row| row.len() >= 3 && row.iter().take(3).all(|value| value.is_finite()));
    let has_constraints = primitive.constraint_rows.iter().any(|row| !row.is_empty());

    let vertex_count = primitive
        .faces
        .len()
        .checked_mul(3)
        .ok_or_else(|| geometry_error("expanded vertex count overflow"))?;
    let mut positions = Vec::with_capacity(vertex_count);
    let mut normals = Vec::with_capacity(vertex_count);
    let mut uv_sets = primitive
        .uv_sets
        .iter()
        .map(|_| Vec::with_capacity(vertex_count))
        .collect::<Vec<_>>();
    let mut tangents = has_tangents.then(|| Vec::with_capacity(vertex_count));
    let mut colors = has_colors.then(|| Vec::with_capacity(vertex_count));
    let mut joint_indices = has_skinning.then(|| Vec::with_capacity(vertex_count));
    let mut joint_weights = has_skinning.then(|| Vec::with_capacity(vertex_count));
    let mut constraints = has_constraints.then(|| Vec::with_capacity(vertex_count));
    let mut source_vertex_indices = Vec::with_capacity(vertex_count);
    let mut source_uv_indices = primitive
        .uv_sets
        .iter()
        .map(|_| Vec::with_capacity(vertex_count))
        .collect::<Vec<_>>();

    for face in &primitive.faces {
        for corner in 0..3 {
            let source_index = face
                .vertex_indices
                .get(corner)
                .copied()
                .ok_or_else(|| geometry_error("face is missing a vertex corner"))?;
            let source_index_usize = usize::try_from(source_index).map_err(|error| {
                geometry_error(format!("vertex index does not fit in usize: {error}"))
            })?;
            let position = primitive
                .positions
                .get(source_index_usize)
                .copied()
                .ok_or_else(|| geometry_error("face vertex index is out of bounds"))?;
            positions.push(position);
            source_vertex_indices.push(source_index);

            let normal = primitive
                .normals
                .get(source_index_usize)
                .copied()
                .filter(|value| finite3(*value))
                .map(normalize_or_default)
                .unwrap_or_else(|| {
                    if face.group > 0 {
                        generated_normals
                            .get(&(source_index, face.group))
                            .copied()
                            .map(normalize_vec3_or_default)
                            .unwrap_or_else(|| face_normal(primitive, face))
                    } else {
                        face_normal(primitive, face)
                    }
                });
            normals.push(normal);

            let uv_index = face
                .uv_indices
                .get(corner)
                .copied()
                .ok_or_else(|| geometry_error("face is missing a UV corner"))?;
            for (set_index, set) in primitive.uv_sets.iter().enumerate() {
                let uv_index_usize = usize::try_from(uv_index).map_err(|error| {
                    geometry_error(format!("UV index does not fit in usize: {error}"))
                })?;
                let uv = set
                    .coordinates
                    .get(uv_index_usize)
                    .copied()
                    .ok_or_else(|| geometry_error("face UV index is out of bounds"))?;
                uv_sets
                    .get_mut(set_index)
                    .ok_or_else(|| geometry_error("UV set storage is inconsistent"))?
                    .push(uv);
                source_uv_indices
                    .get_mut(set_index)
                    .ok_or_else(|| geometry_error("UV index storage is inconsistent"))?
                    .push(uv_index);
            }

            if let Some(values) = tangents.as_mut() {
                values.push(source_tangent(primitive, source_index_usize));
            }
            if let Some(values) = colors.as_mut() {
                values.push(source_color(primitive, source_index_usize));
            }
            if let Some((indices, weights)) = joint_indices.as_mut().zip(joint_weights.as_mut()) {
                let (source_indices, source_weights) =
                    source_skin(primitive, source_index_usize, &bone_names);
                indices.push(source_indices);
                weights.push(source_weights);
            }
            if let Some(values) = constraints.as_mut() {
                values.push(source_constraint(primitive, source_index_usize));
            }
        }
    }

    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    );
    if !positions.is_empty() {
        mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions.clone());
        mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
        if let Some(values) = select_uv_set(&uv_sets, primitive, 0) {
            mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, values.to_vec());
        }
        if let Some(values) = select_uv_set(&uv_sets, primitive, 1) {
            mesh.insert_attribute(Mesh::ATTRIBUTE_UV_1, values.to_vec());
        }
        insert_custom_uv_sets(&mut mesh, &uv_sets);
        if let Some(values) = tangents {
            mesh.insert_attribute(Mesh::ATTRIBUTE_TANGENT, values);
        }
        if let Some(values) = colors {
            mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, values);
        }
        if let Some(values) = joint_indices {
            mesh.insert_attribute(
                Mesh::ATTRIBUTE_JOINT_INDEX,
                VertexAttributeValues::Uint16x4(values),
            );
        }
        if let Some(values) = joint_weights {
            mesh.insert_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT, values);
        }
        if let Some(values) = constraints.as_ref() {
            mesh.insert_attribute(ATTRIBUTE_NWN_CONSTRAINT, values.clone());
        }
        let indices = (0..positions.len())
            .map(|index| {
                u32::try_from(index).map_err(|error| {
                    geometry_error(format!(
                        "expanded vertex index does not fit in u32: {error}"
                    ))
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        mesh.insert_indices(Indices::U32(indices));
    }

    Ok(ConvertedPrimitive {
        mesh,
        source_vertex_indices,
        source_uv_indices,
        face_material_indices: primitive
            .faces
            .iter()
            .map(|face| face.material_index)
            .collect(),
        face_groups: primitive.faces.iter().map(|face| face.group).collect(),
        surface_labels: primitive.surface_labels.clone(),
        bone_names,
        has_skinning,
        has_constraints,
    })
}

/// Converts a decoded scene texture to a Bevy sRGB image.
///
/// Compressed NWN DDS payloads are decoded through `nwtypes` so the result has
/// the same top-left-origin RGBA convention as TGA and PLT textures.
///
/// # Errors
///
/// Returns [`NwnBevyError`] for missing pixels, invalid dimensions, malformed
/// compressed data, or a byte-count mismatch.
pub fn convert_texture(texture: &NwnTextureData) -> Result<Image, NwnBevyError> {
    // NWN materials are authored with repeating UVs unless their TXI
    // explicitly requests `clamp 1`.  Bevy's linear sampler defaults to
    // ClampToEdge, which turns out-of-range tile coordinates into stretched
    // edge pixels (most visible on walkmesh and water textures).  Start with
    // the Aurora default here; the scene importer applies per-texture TXI
    // clamp/nearest overrides when those directives are available.
    let mut descriptor = ImageSamplerDescriptor::linear();
    descriptor.set_address_mode(ImageAddressMode::Repeat);
    let sampler = ImageSampler::Descriptor(descriptor);
    convert_texture_with_options(texture, true, sampler)
}

/// Converts a scene texture with an explicit color-space and sampler policy.
///
/// Normal, roughness, and other data textures should generally pass
/// `is_srgb = false`; diffuse and emissive textures should use `true`.
///
/// # Errors
///
/// Returns [`NwnBevyError`] when the texture payload cannot be decoded.
pub fn convert_texture_with_options(
    texture: &NwnTextureData,
    is_srgb: bool,
    sampler: ImageSampler,
) -> Result<Image, NwnBevyError> {
    let width = texture.width;
    let height = texture.height;
    if width == 0 || height == 0 {
        return Err(texture_error(
            texture,
            "texture dimensions must be non-zero",
        ));
    }
    let expected_len = texture_byte_len(width, height)?;
    let rgba8 = if !texture.rgba8.is_empty() {
        if texture.rgba8.len() != expected_len {
            return Err(texture_error(
                texture,
                format!(
                    "RGBA payload has {} bytes, expected {expected_len}",
                    texture.rgba8.len()
                ),
            ));
        }
        texture.rgba8.clone()
    } else {
        let compressed = texture.compressed.as_ref().ok_or_else(|| {
            texture_error(
                texture,
                "texture has neither decoded pixels nor compressed data",
            )
        })?;
        DdsMipLevel {
            level: 0,
            width,
            height,
            data: compressed.data.clone(),
        }
        .decode_rgba8(compressed.format)
        .map_err(|error| texture_error(texture, format!("failed to decode DDS mip: {error}")))?
    };
    if rgba8.len() != expected_len {
        return Err(texture_error(
            texture,
            format!(
                "decoded RGBA payload has {} bytes, expected {expected_len}",
                rgba8.len()
            ),
        ));
    }

    let format = if is_srgb {
        TextureFormat::Rgba8UnormSrgb
    } else {
        TextureFormat::Rgba8Unorm
    };
    let mut image = Image::new(
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        rgba8,
        format,
        RenderAssetUsages::default(),
    );
    image.sampler = sampler;
    Ok(image)
}

fn validate_positions(primitive: &NwnPrimitive) -> Result<(), NwnBevyError> {
    if primitive
        .positions
        .iter()
        .any(|position| !finite3(*position))
    {
        return Err(geometry_error(
            "position stream contains a non-finite value",
        ));
    }
    Ok(())
}

fn validate_faces(primitive: &NwnPrimitive) -> Result<(), NwnBevyError> {
    for face in &primitive.faces {
        for index in face.vertex_indices {
            let index = usize::try_from(index).map_err(|error| {
                geometry_error(format!("vertex index does not fit in usize: {error}"))
            })?;
            if index >= primitive.positions.len() {
                return Err(geometry_error("face vertex index is out of bounds"));
            }
        }
    }
    Ok(())
}

fn validate_uvs(primitive: &NwnPrimitive) -> Result<(), NwnBevyError> {
    for set in &primitive.uv_sets {
        if set
            .coordinates
            .iter()
            .any(|&[u, v]| !u.is_finite() || !v.is_finite())
        {
            return Err(geometry_error("UV stream contains a non-finite value"));
        }
    }
    if primitive.uv_sets.is_empty() {
        return Ok(());
    }
    for face in &primitive.faces {
        for index in face.uv_indices {
            let index = usize::try_from(index).map_err(|error| {
                geometry_error(format!("UV index does not fit in usize: {error}"))
            })?;
            if primitive
                .uv_sets
                .iter()
                .any(|set| index >= set.coordinates.len())
            {
                return Err(geometry_error("face UV index is out of bounds"));
            }
        }
    }
    Ok(())
}

fn generated_normals(primitive: &NwnPrimitive) -> HashMap<(u32, i32), Vec3> {
    let mut accumulated = HashMap::new();
    for face in &primitive.faces {
        if face.group <= 0 {
            continue;
        }
        let normal = face_normal_vec3(primitive, face);
        for vertex in face.vertex_indices {
            accumulated
                .entry((vertex, face.group))
                .and_modify(|value: &mut Vec3| *value += normal)
                .or_insert(normal);
        }
    }
    accumulated
}

fn face_normal(primitive: &NwnPrimitive, face: &NwnFace) -> [f32; 3] {
    normalize_vec3_or_default(face_normal_vec3(primitive, face))
}

fn face_normal_vec3(primitive: &NwnPrimitive, face: &NwnFace) -> Vec3 {
    let Some(first) = face
        .vertex_indices
        .first()
        .and_then(|index| usize::try_from(*index).ok())
        .and_then(|index| primitive.positions.get(index))
        .copied()
    else {
        return Vec3::Z;
    };
    let Some(second) = face
        .vertex_indices
        .get(1)
        .and_then(|index| usize::try_from(*index).ok())
        .and_then(|index| primitive.positions.get(index))
        .copied()
    else {
        return Vec3::Z;
    };
    let Some(third) = face
        .vertex_indices
        .get(2)
        .and_then(|index| usize::try_from(*index).ok())
        .and_then(|index| primitive.positions.get(index))
        .copied()
    else {
        return Vec3::Z;
    };
    (Vec3::from(second) - Vec3::from(first)).cross(Vec3::from(third) - Vec3::from(first))
}

fn normalize_or_default(value: [f32; 3]) -> [f32; 3] {
    normalize_vec3_or_default(Vec3::from(value))
}

fn normalize_vec3_or_default(value: Vec3) -> [f32; 3] {
    let length_squared = value.length_squared();
    if !length_squared.is_finite() || length_squared <= f32::EPSILON {
        [0.0, 0.0, 1.0]
    } else {
        value.normalize().to_array()
    }
}

fn finite3(value: [f32; 3]) -> bool {
    value.iter().all(|component| component.is_finite())
}

fn source_tangent(primitive: &NwnPrimitive, source_index: usize) -> [f32; 4] {
    let Some(row) = primitive.tangents.get(source_index) else {
        return [1.0, 0.0, 0.0, 1.0];
    };
    [
        finite_or(row.first().copied(), 1.0),
        finite_or(row.get(1).copied(), 0.0),
        finite_or(row.get(2).copied(), 0.0),
        finite_or(row.get(3).copied(), 1.0),
    ]
}

fn source_color(primitive: &NwnPrimitive, source_index: usize) -> [f32; 4] {
    let Some(row) = primitive.color_rows.get(source_index) else {
        return [1.0; 4];
    };
    [
        finite_or(row.first().copied(), 1.0),
        finite_or(row.get(1).copied(), 1.0),
        finite_or(row.get(2).copied(), 1.0),
        finite_or(row.get(3).copied(), 1.0),
    ]
}

fn source_constraint(primitive: &NwnPrimitive, source_index: usize) -> f32 {
    primitive
        .constraint_rows
        .get(source_index)
        .and_then(|row| row.first())
        .copied()
        .filter(|value| value.is_finite())
        .unwrap_or(0.0)
}

fn finite_or(value: Option<f32>, fallback: f32) -> f32 {
    value.filter(|value| value.is_finite()).unwrap_or(fallback)
}

fn select_uv_set<'a>(
    uv_sets: &'a [Vec<[f32; 2]>],
    primitive: &NwnPrimitive,
    desired_index: usize,
) -> Option<&'a [[f32; 2]]> {
    let exact = primitive
        .uv_sets
        .iter()
        .position(|set| set.index == desired_index);
    let selected = exact.or_else(|| {
        (desired_index <= 1)
            .then_some(desired_index)
            .filter(|index| *index < uv_sets.len())
    })?;
    uv_sets.get(selected).map(Vec::as_slice)
}

fn insert_custom_uv_sets(mesh: &mut Mesh, uv_sets: &[Vec<[f32; 2]>]) {
    let attributes = [
        ATTRIBUTE_NWN_UV_2,
        ATTRIBUTE_NWN_UV_3,
        ATTRIBUTE_NWN_UV_4,
        ATTRIBUTE_NWN_UV_5,
        ATTRIBUTE_NWN_UV_6,
        ATTRIBUTE_NWN_UV_7,
    ];
    for (source_slot, attribute) in attributes.into_iter().enumerate() {
        let set_index = source_slot + 2;
        let Some(values) = uv_sets.get(set_index) else {
            continue;
        };
        mesh.insert_attribute(attribute, values.clone());
    }
}

fn texture_byte_len(width: u32, height: u32) -> Result<usize, NwnBevyError> {
    let width = usize::try_from(width)
        .map_err(|error| geometry_error(format!("texture width does not fit in usize: {error}")))?;
    let height = usize::try_from(height).map_err(|error| {
        geometry_error(format!("texture height does not fit in usize: {error}"))
    })?;
    width
        .checked_mul(height)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| geometry_error("texture byte count overflow"))
}

fn geometry_error(message: impl Into<String>) -> NwnBevyError {
    NwnBevyError::new("convert geometry", message, None)
}

fn texture_error(texture: &NwnTextureData, message: impl Into<String>) -> NwnBevyError {
    NwnBevyError::new("convert texture", message, Some(texture.resource.clone()))
}

#[cfg(test)]
mod tests {
    use bevy::mesh::VertexAttributeValues;
    use nwtypes::mdl::{NwnFace, NwnPrimitive, NwnSkinWeight, NwnUvSet};

    use super::*;

    fn primitive() -> NwnPrimitive {
        NwnPrimitive {
            sample_period:   None,
            positions:       vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            faces:           vec![NwnFace {
                vertex_indices: [0, 1, 2],
                group:          1,
                uv_indices:     [0, 1, 2],
                material_index: 4,
            }],
            uv_sets:         vec![NwnUvSet {
                index:       0,
                coordinates: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
            }],
            normals:         Vec::new(),
            tangents:        Vec::new(),
            color_rows:      Vec::new(),
            weight_rows:     Vec::new(),
            constraint_rows: Vec::new(),
            surface_labels:  vec!["stone".into()],
            texture_names:   Vec::new(),
            material:        Some(4),
        }
    }

    #[test]
    fn expansion_preserves_independent_corner_streams_and_metadata() {
        let mut source = primitive();
        source.faces.push(NwnFace {
            vertex_indices: [0, 2, 1],
            group:          0,
            uv_indices:     [2, 1, 0],
            material_index: 7,
        });
        let converted_result = convert_primitive(&source);
        assert!(converted_result.is_ok(), "primitive conversion failed");
        let Some(converted) = converted_result.ok() else {
            return;
        };
        assert_eq!(converted.mesh.count_vertices(), 6);
        assert_eq!(converted.face_material_indices, vec![4, 7]);
        assert_eq!(converted.face_groups, vec![1, 0]);
        assert_eq!(converted.surface_labels, vec!["stone"]);
        let normal_attribute = converted.mesh.attribute(Mesh::ATTRIBUTE_NORMAL);
        assert!(normal_attribute.is_some(), "normal attribute missing");
        let Some(VertexAttributeValues::Float32x3(normals)) = normal_attribute else {
            return;
        };
        assert_eq!(normals.len(), 6);
        assert_eq!(normals.first().copied(), Some([0.0, 0.0, 1.0]));
        let uv_attribute = converted.mesh.attribute(Mesh::ATTRIBUTE_UV_0);
        assert!(uv_attribute.is_some(), "UV attribute missing");
        let Some(VertexAttributeValues::Float32x2(uvs)) = uv_attribute else {
            return;
        };
        assert_eq!(uvs.get(3).copied(), Some([0.0, 1.0]));
        assert_eq!(
            converted.source_uv_indices.first(),
            Some(&vec![0, 1, 2, 2, 1, 0])
        );
    }

    #[test]
    fn smoothing_group_accumulates_shared_face_normals() {
        let mut primitive = primitive();
        primitive.positions.push([0.0, 0.0, 1.0]);
        let uv_set = primitive.uv_sets.first_mut();
        assert!(uv_set.is_some(), "primitive UV set missing");
        let Some(uv_set) = uv_set else {
            return;
        };
        uv_set.coordinates.push([1.0, 1.0]);
        primitive.faces.push(NwnFace {
            vertex_indices: [0, 2, 3],
            group:          1,
            uv_indices:     [0, 2, 3],
            material_index: 4,
        });
        let converted_result = convert_primitive(&primitive);
        assert!(converted_result.is_ok(), "primitive conversion failed");
        let Some(converted) = converted_result.ok() else {
            return;
        };
        let normal_attribute = converted.mesh.attribute(Mesh::ATTRIBUTE_NORMAL);
        assert!(normal_attribute.is_some(), "normal attribute missing");
        let Some(VertexAttributeValues::Float32x3(normals)) = normal_attribute else {
            return;
        };
        assert_eq!(normals.len(), 6);
        assert!(normals.first().is_some_and(|&[x, _, z]| x > 0.5 && z > 0.5));
    }

    #[test]
    fn skin_weights_keep_strongest_four_and_normalize() {
        let mut primitive = primitive();
        primitive.weight_rows = vec![
            vec![
                NwnSkinWeight {
                    bone:   "a".into(),
                    weight: 0.1,
                },
                NwnSkinWeight {
                    bone:   "b".into(),
                    weight: 0.2,
                },
                NwnSkinWeight {
                    bone:   "c".into(),
                    weight: 0.3,
                },
                NwnSkinWeight {
                    bone:   "d".into(),
                    weight: 0.4,
                },
                NwnSkinWeight {
                    bone:   "e".into(),
                    weight: 0.5,
                },
            ],
            Vec::new(),
            Vec::new(),
        ];
        let converted_result = convert_primitive(&primitive);
        assert!(converted_result.is_ok(), "primitive conversion failed");
        let Some(converted) = converted_result.ok() else {
            return;
        };
        assert!(converted.has_skinning);
        let weight_attribute = converted.mesh.attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT);
        assert!(weight_attribute.is_some(), "joint weight attribute missing");
        let Some(VertexAttributeValues::Float32x4(weights)) = weight_attribute else {
            return;
        };
        let first = weights.first();
        assert!(first.is_some(), "joint weight vertex missing");
        let Some(first) = first else {
            return;
        };
        assert!((first.iter().sum::<f32>() - 1.0).abs() < 1e-6);
        let first_weight = first.first().copied();
        assert!(first_weight.is_some(), "joint weight vertex is empty");
        let Some(first_weight) = first_weight else {
            return;
        };
        assert!((first_weight - 0.5 / 1.4).abs() < 1.0e-6);
    }

    #[test]
    fn basis_matches_authored_root_rotation() {
        assert_eq!(nwn_to_bevy_position([1.0, 2.0, 3.0]), [1.0, 3.0, -2.0]);
        assert_eq!(nwn_to_bevy_direction([0.0, 1.0, 0.0]), [0.0, 0.0, -1.0]);
    }

    #[test]
    fn malformed_face_index_is_reported_as_typed_error() {
        let mut source = primitive();
        let face = source.faces.first_mut();
        assert!(face.is_some(), "primitive face missing");
        let Some(face) = face else {
            return;
        };
        face.vertex_indices = [0, 1, 99];
        let error = convert_primitive(&source).err();
        assert!(error.is_some());
        assert_eq!(
            error.as_ref().map(NwnBevyError::operation),
            Some("convert geometry")
        );
    }

    #[test]
    fn rgba_texture_keeps_top_left_payload_and_color_space() {
        let texture = NwnTextureData {
            resource:   "test.tga".into(),
            width:      2,
            height:     1,
            rgba8:      vec![1, 2, 3, 4, 5, 6, 7, 8],
            compressed: None,
        };
        let image_result = convert_texture_with_options(&texture, false, ImageSampler::nearest());
        assert!(image_result.is_ok(), "texture conversion failed");
        let Some(image) = image_result.ok() else {
            return;
        };
        assert_eq!(image.data, Some(texture.rgba8));
        assert_eq!(image.texture_descriptor.format, TextureFormat::Rgba8Unorm);
        assert_eq!(image.texture_descriptor.size.width, 2);
        assert_eq!(image.texture_descriptor.size.height, 1);
        assert_eq!(image.sampler, ImageSampler::nearest());
    }

    #[test]
    fn default_texture_sampler_repeats_authored_uvs() {
        let texture = NwnTextureData {
            resource:   "repeated.tga".into(),
            width:      1,
            height:     1,
            rgba8:      vec![255, 255, 255, 255],
            compressed: None,
        };
        let image_result = convert_texture(&texture);
        assert!(image_result.is_ok(), "texture conversion failed");
        let Some(image) = image_result.ok() else {
            return;
        };
        let ImageSampler::Descriptor(descriptor) = image.sampler else {
            panic!("default NWN texture sampler was not explicit");
        };
        assert_eq!(descriptor.address_mode_u, ImageAddressMode::Repeat);
        assert_eq!(descriptor.address_mode_v, ImageAddressMode::Repeat);
        assert_eq!(descriptor.mag_filter, bevy::image::ImageFilterMode::Linear);
        assert_eq!(descriptor.min_filter, bevy::image::ImageFilterMode::Linear);
    }

    #[test]
    fn compressed_texture_decodes_its_top_level_mip() {
        let texture = NwnTextureData {
            resource:   "test.dds".into(),
            width:      4,
            height:     4,
            rgba8:      Vec::new(),
            compressed: Some(NwnCompressedTexture {
                format: DdsFormat::Dxt1,
                // DXT1 color 0 is red, color 1 is black, and every selector
                // points at color 0.
                data:   vec![0x00, 0xf8, 0x00, 0x00, 0, 0, 0, 0],
            }),
        };
        let image_result = convert_texture(&texture);
        assert!(image_result.is_ok(), "compressed texture conversion failed");
        let Some(image) = image_result.ok() else {
            return;
        };
        let data = image.data;
        assert!(data.is_some(), "decoded image has no data");
        let Some(data) = data else {
            return;
        };
        assert_eq!(data.len(), 4 * 4 * 4);
        assert_eq!(data.first().copied(), Some(255));
        assert_eq!(data.get(1).copied(), Some(0));
        assert_eq!(data.get(2).copied(), Some(0));
        assert_eq!(data.get(3).copied(), Some(255));
    }

    #[test]
    fn texture_payload_length_mismatch_is_rejected() {
        let texture = NwnTextureData {
            resource:   "bad.tga".into(),
            width:      1,
            height:     1,
            rgba8:      vec![0, 0, 0],
            compressed: None,
        };
        assert!(convert_texture(&texture).is_err());
    }
}

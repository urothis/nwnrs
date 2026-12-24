//! NWN DDS, TGA, and PLT image loading for the `nwn://` asset source.

use std::io::Cursor;

use bevy::{
    asset::{AssetLoader, LoadContext, io::Reader},
    image::{Image, ImageAddressMode, ImageSampler, ImageSamplerDescriptor},
    prelude::{FromWorld, World},
    reflect::TypePath,
};
#[cfg(feature = "install")]
use nwtypes::resman::CachePolicy;
use nwtypes::{
    dds::DdsTexture,
    plt::{PltRenderSpec, read_plt},
    tga::read_tga,
};

use crate::{NwnBevyError, geometry::NwnTextureData};

/// Loads NWN texture resources directly as shared Bevy [`Image`] assets.
#[derive(TypePath)]
pub struct NwnTextureLoader {
    #[cfg(feature = "install")]
    resources: Option<crate::asset_source::NwnResourceSnapshot>,
}

impl FromWorld for NwnTextureLoader {
    fn from_world(_world: &mut World) -> Self {
        Self {
            #[cfg(feature = "install")]
            resources:                             _world
                .get_resource::<crate::asset_source::NwnResourceSnapshot>()
                .cloned(),
        }
    }
}

impl AssetLoader for NwnTextureLoader {
    type Asset = Image;
    type Error = NwnBevyError;
    type Settings = ();

    async fn load(
        &self,
        reader: &mut dyn Reader,
        _settings: &Self::Settings,
        load_context: &mut LoadContext<'_>,
    ) -> Result<Self::Asset, Self::Error> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await.map_err(|error| {
            texture_error(
                load_context,
                format!("failed to read texture bytes: {error}"),
            )
        })?;
        let extension = load_context
            .path()
            .get_extension()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let resource = load_context.path().to_string();
        let texture = match extension.as_str() {
            "dds" => {
                let parsed = DdsTexture::read_from_texture_bytes(&bytes).map_err(|error| {
                    texture_error(load_context, format!("failed to parse NWN DDS: {error}"))
                })?;
                NwnTextureData {
                    resource,
                    width: parsed.width,
                    height: parsed.height,
                    rgba8: parsed.decode_rgba8().map_err(|error| {
                        texture_error(load_context, format!("failed to decode NWN DDS: {error}"))
                    })?,
                    compressed: None,
                }
            }
            "tga" => {
                let parsed = read_tga(&mut Cursor::new(bytes)).map_err(|error| {
                    texture_error(load_context, format!("failed to parse TGA: {error}"))
                })?;
                NwnTextureData {
                    resource,
                    width: u32::from(parsed.width),
                    height: u32::from(parsed.height),
                    rgba8: parsed.decode_rgba8().map_err(|error| {
                        texture_error(load_context, format!("failed to decode TGA: {error}"))
                    })?,
                    compressed: None,
                }
            }
            "plt" => {
                let parsed = read_plt(&mut Cursor::new(bytes)).map_err(|error| {
                    texture_error(load_context, format!("failed to parse PLT: {error}"))
                })?;
                #[cfg(feature = "install")]
                let rgba8 = if let Some(rows) =
                    crate::asset_source::palette_rows_from_path(load_context.path().path())
                {
                    let snapshot = self.resources.as_ref().ok_or_else(|| {
                        texture_error(
                            load_context,
                            "palette PLT path requires NwnAssetSourcePlugin",
                        )
                    })?;
                    parsed
                        .render_nwn_rgba8(&mut snapshot.new_resman(), &rows, CachePolicy::Bypass)
                        .map_err(|error| {
                            texture_error(
                                load_context,
                                format!("failed to render NWN palette PLT: {error}"),
                            )
                        })?
                } else {
                    parsed
                        .render_rgba8(&PltRenderSpec::default())
                        .map_err(|error| {
                            texture_error(load_context, format!("failed to render PLT: {error}"))
                        })?
                };
                #[cfg(not(feature = "install"))]
                let rgba8 = parsed
                    .render_rgba8(&PltRenderSpec::default())
                    .map_err(|error| {
                        texture_error(load_context, format!("failed to render PLT: {error}"))
                    })?;
                NwnTextureData {
                    resource,
                    width: parsed.width,
                    height: parsed.height,
                    rgba8,
                    compressed: None,
                }
            }
            _ => {
                return Err(texture_error(
                    load_context,
                    format!("unsupported NWN texture extension {extension:?}"),
                ));
            }
        };
        let mut sampler = ImageSamplerDescriptor::linear();
        sampler.set_address_mode(ImageAddressMode::Repeat);
        crate::geometry::convert_texture_with_options(
            &texture,
            true,
            ImageSampler::Descriptor(sampler),
        )
    }

    fn extensions(&self) -> &[&str] {
        &["dds", "tga", "plt"]
    }
}

fn texture_error(load_context: &LoadContext<'_>, message: impl Into<String>) -> NwnBevyError {
    NwnBevyError::new(
        "load texture",
        message,
        Some(load_context.path().to_string()),
    )
}

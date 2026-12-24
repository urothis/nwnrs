//! Reusable NWN:EE NUI-skinned Bevy UI controls.
//!
//! The launcher owns layout and actions. This module supplies image-backed
//! panel, button, menu item, tab, and titlebar controls plus a parsed retail
//! NUI theme.

use std::{collections::HashMap, fmt};

use bevy::{
    asset::{AssetServer, Assets, RenderAssetUsages},
    camera::visibility::{InheritedVisibility, VisibilitySystems},
    color::Alpha,
    ecs::{query::Has, schedule::IntoScheduleConfigs},
    math::{Rect, Vec2},
    picking::{Pickable, hover::Hovered},
    prelude::{
        App, BackgroundColor, Color, Component, Entity, Handle, Image, Node, Plugin, PostUpdate,
        Query, Res, Resource, Update, Visibility, With, ZIndex,
    },
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
    sprite::{BorderRect, SliceScaleMode, TextureSlicer},
    text::{Font, TextFont},
    ui::{
        BackgroundGradient, ColorStop, ComputedNode, FocusPolicy, InteractionDisabled,
        LinearGradient, Pressed, ScrollPosition, UiSystems,
        widget::{ImageNode, NodeImageMode},
    },
    ui_widgets::Button,
};
use nwtypes::{
    resman::{CachePolicy, ResolvedResRef},
    tga::TgaTexture,
};

use crate::NwnResourceSnapshot;

const SKIN_RESOURCE: &str = "nui_skin.tml";
const UI_NAMESPACE: &str = "global";

/// Skin image references loaded from the installed retail NUI theme.
#[derive(Clone, Debug)]
pub struct NwnUiThemeImages {
    /// Window border image (`nui_windowh`).
    pub panel:                 Handle<Image>,
    /// Header and selected tab image (`nui_header`).
    pub header:                Handle<Image>,
    /// Button normal state (`nui_button_n`).
    pub button_normal:         Handle<Image>,
    /// Button hover state (`nui_button_h`).
    pub button_hover:          Handle<Image>,
    /// Button pressed state (`nui_button_a`).
    pub button_active:         Handle<Image>,
    /// Compact button normal state, cropped from the installed NUI texture.
    pub compact_button_normal: Handle<Image>,
    /// Compact button hover state, cropped from the installed NUI texture.
    pub compact_button_hover:  Handle<Image>,
    /// Compact button pressed state, cropped from the installed NUI texture.
    pub compact_button_active: Handle<Image>,
    /// Close control icon (`nui_close`).
    pub close:                 Handle<Image>,
    /// Minimize control icon (`nui_cnt_down`).
    pub minimize:              Handle<Image>,
    /// Compact vertical scrollbar track from `[scrollv].normal`.
    pub scroll_track:          Handle<Image>,
    /// Draggable vertical scrollbar cursor from `[scrollv].cursor_normal`.
    pub scroll_thumb:          Handle<Image>,
    /// Vertical scrollbar decrement button image.
    pub scroll_up:             Handle<Image>,
    /// Vertical scrollbar increment button image.
    pub scroll_down:           Handle<Image>,
}

/// Launcher palette derived from the installed NUI skin and NWN's gold trim.
#[derive(Clone, Copy, Debug)]
pub struct NwnUiPalette {
    /// Default button label color from `[button].text_normal`.
    pub text:              Color,
    /// Button label color from `[button].text_hover`.
    pub hover_text:        Color,
    /// Button label color from `[button].text_active`.
    pub active_text:       Color,
    /// Gold accent used for headings and highlighted values.
    pub accent:            Color,
    /// Secondary label color from `[window.header].label_normal`.
    pub muted_text:        Color,
    /// Secondary label color from `[window.header].label_hover`.
    pub muted_hover_text:  Color,
    /// Secondary label color from `[window.header].label_active`.
    pub muted_active_text: Color,
    /// Suggested text color for disabled controls.
    pub disabled_text:     Color,
    /// Window surface color from `[window].background`.
    pub background:        Color,
    /// Dark layer over decorative art so labels remain readable.
    pub artwork_scrim:     Color,
}

/// Pixel insets that keep a texture's corners and borders intact while sizing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NwnUiInsets {
    /// Left border inset.
    pub left:   u16,
    /// Right border inset.
    pub right:  u16,
    /// Top border inset.
    pub top:    u16,
    /// Bottom border inset.
    pub bottom: u16,
}

impl NwnUiInsets {
    /// Symmetric edge insets.
    #[must_use]
    pub const fn all(value: u16) -> Self {
        Self {
            left:   value,
            right:  value,
            top:    value,
            bottom: value,
        }
    }

    fn slicer(self) -> TextureSlicer {
        TextureSlicer {
            border:            BorderRect {
                min_inset: bevy::math::Vec2::new(f32::from(self.left), f32::from(self.top)),
                max_inset: bevy::math::Vec2::new(f32::from(self.right), f32::from(self.bottom)),
            },
            center_scale_mode: SliceScaleMode::Stretch,
            sides_scale_mode:  SliceScaleMode::Stretch,
            max_corner_scale:  1.0,
        }
    }
}

/// Parsed font, image references, colors, and nine-slice measurements for the
/// installed NWN:EE retail NUI skin.
#[derive(Clone, Debug, Resource)]
pub struct NwnUiTheme {
    /// Parsed image references used by the reusable controls.
    pub images:        NwnUiThemeImages,
    /// Main UI font resolved from `[[fonts]]` in `nui_skin.tml`.
    pub font:          Handle<Font>,
    /// Default UI font size declared by the installed NUI skin.
    pub font_size:     f32,
    /// Theme colors available to launcher labels.
    pub palette:       NwnUiPalette,
    /// Frame insets for the window background texture.
    pub panel_insets:  NwnUiInsets,
    /// Frame insets for button textures.
    pub button_insets: NwnUiInsets,
    /// Frame insets for the header texture.
    pub header_insets: NwnUiInsets,
}

impl NwnUiTheme {
    /// Checks that an installed game can supply the resources used by these
    /// controls before a window is opened. References come from its NUI skin.
    pub fn validate_snapshot(snapshot: &NwnResourceSnapshot) -> Result<(), NwnUiThemeError> {
        let skin = read_skin(snapshot)?;
        let mut resources = Vec::new();
        for (section, key) in [
            ("button", "normal"),
            ("button", "hover"),
            ("button", "active"),
            ("window", "border_image"),
            ("tab", "background"),
            ("window.header.close_button", "normal"),
            ("window.header.minimize_button", "normal"),
            ("scrollv", "normal"),
            ("scrollv", "cursor_normal"),
            ("scrollv.dec_button", "normal"),
            ("scrollv.inc_button", "normal"),
        ] {
            resources.push((skin.required_asset(section, key)?, "tga"));
        }
        resources.push((skin.required_value("fonts", "resref")?, "ttf"));

        let mut resman = snapshot.new_resman();
        for (name, extension) in resources {
            let filename = if name
                .to_ascii_lowercase()
                .ends_with(&format!(".{extension}"))
            {
                name
            } else {
                format!("{name}.{extension}")
            };
            let reference = ResolvedResRef::from_filename(&filename).map_err(|error| {
                NwnUiThemeError::new(format!("invalid NUI resource {filename}: {error}"))
            })?;
            let resource = resman
                .demand(reference.base(), CachePolicy::Bypass)
                .map_err(|error| {
                    NwnUiThemeError::new(format!("could not read installed {filename}: {error}"))
                })?;
            resource.read_all(CachePolicy::Bypass).map_err(|error| {
                NwnUiThemeError::new(format!("could not read installed {filename}: {error}"))
            })?;
        }
        Ok(())
    }

    /// Reads and parses `nui_skin.tml` from the installed global NWN resource
    /// snapshot, then requests its referenced images and font from Bevy.
    ///
    /// Add [`crate::NwnAssetSourcePlugin`] before `DefaultPlugins`. The `ui`
    /// feature enables Bevy's TGA image support for the skin textures.
    pub fn from_snapshot(
        asset_server: &AssetServer,
        snapshot: &NwnResourceSnapshot,
        image_assets: &mut Assets<Image>,
    ) -> Result<Self, NwnUiThemeError> {
        let skin = read_skin(snapshot)?;
        let button_normal = skin.required_asset("button", "normal")?;
        let button_hover = skin.required_asset("button", "hover")?;
        let button_active = skin.required_asset("button", "active")?;
        let panel = skin.required_asset("window", "border_image")?;
        let header = skin.required_asset("tab", "background")?;
        let close = skin.required_asset("window.header.close_button", "normal")?;
        let minimize = skin.required_asset("window.header.minimize_button", "normal")?;
        let scroll_track = skin.required_asset("scrollv", "normal")?;
        let scroll_thumb = skin.required_asset("scrollv", "cursor_normal")?;
        let scroll_up = skin.required_asset("scrollv.dec_button", "normal")?;
        let scroll_down = skin.required_asset("scrollv.inc_button", "normal")?;
        let font_resref = skin.required_value("fonts", "resref")?;
        let font_size = skin
            .optional_value("fonts", "font_size")
            .and_then(|value| value.parse::<f32>().ok())
            .filter(|size| size.is_finite() && *size > 0.0)
            .unwrap_or(17.0);

        let path = |resref: &str, extension: &str| {
            let stem = resref
                .strip_suffix(&format!(".{extension}"))
                .or_else(|| resref.strip_suffix(&format!(".{}", extension.to_ascii_uppercase())))
                .unwrap_or(resref);
            format!("nwn://{UI_NAMESPACE}/{stem}.{extension}")
        };
        let font = asset_server.load(path(&font_resref, "ttf"));
        let compact_button_normal =
            compact_skin_image(snapshot, &button_normal, image_assets, 32, 32, 8)?;
        let compact_button_hover =
            compact_skin_image(snapshot, &button_hover, image_assets, 32, 32, 8)?;
        let compact_button_active =
            compact_skin_image(snapshot, &button_active, image_assets, 32, 32, 8)?;
        let compact_scroll_track =
            compact_skin_image(snapshot, &scroll_track, image_assets, 18, 32, 4)?;
        let text = skin
            .optional_value("button", "text_normal")
            .and_then(|value| parse_color(&value))
            .unwrap_or(Color::WHITE);
        let hover_text = skin
            .optional_value("button", "text_hover")
            .and_then(|value| parse_color(&value))
            .unwrap_or(text);
        let active_text = skin
            .optional_value("button", "text_active")
            .and_then(|value| parse_color(&value))
            .unwrap_or(text);
        let muted_text = skin
            .optional_value("window.header", "label_normal")
            .and_then(|value| parse_color(&value))
            .unwrap_or(Color::srgb_u8(200, 200, 200));
        let muted_hover_text = skin
            .optional_value("window.header", "label_hover")
            .and_then(|value| parse_color(&value))
            .unwrap_or(muted_text);
        let muted_active_text = skin
            .optional_value("window.header", "label_active")
            .and_then(|value| parse_color(&value))
            .unwrap_or(text);
        let background = skin
            .optional_value("window", "background")
            .and_then(|value| parse_color(&value))
            .unwrap_or(Color::BLACK);
        let accent = skin
            .optional_value("scrollv", "border_color")
            .or_else(|| skin.optional_value("window", "scaler"))
            .and_then(|value| parse_color(&value))
            .unwrap_or(Color::srgb_u8(0xad, 0x8e, 0x60));

        Ok(Self {
            images: NwnUiThemeImages {
                panel: asset_server.load(path(&panel, "tga")),
                header: asset_server.load(path(&header, "tga")),
                button_normal: asset_server.load(path(&button_normal, "tga")),
                button_hover: asset_server.load(path(&button_hover, "tga")),
                button_active: asset_server.load(path(&button_active, "tga")),
                compact_button_normal,
                compact_button_hover,
                compact_button_active,
                close: asset_server.load(path(&close, "tga")),
                minimize: asset_server.load(path(&minimize, "tga")),
                scroll_track: compact_scroll_track,
                scroll_thumb: asset_server.load(path(&scroll_thumb, "tga")),
                scroll_up: asset_server.load(path(&scroll_up, "tga")),
                scroll_down: asset_server.load(path(&scroll_down, "tga")),
            },
            font,
            font_size,
            palette: NwnUiPalette {
                text,
                hover_text,
                active_text,
                accent,
                muted_text,
                muted_hover_text,
                muted_active_text,
                disabled_text: Color::srgb_u8(133, 128, 113),
                background,
                artwork_scrim: Color::srgba(0.0, 0.0, 0.0, 0.58),
            },
            // The 512x350 panel keeps its 4px frame. The 228x42 buttons keep
            // 8px corners; the 341x42 header keeps 8px horizontal and 6px
            // vertical corners. NUI TML has no inset metadata.
            panel_insets: NwnUiInsets::all(4),
            button_insets: NwnUiInsets::all(8),
            header_insets: NwnUiInsets {
                left:   8,
                right:  8,
                top:    6,
                bottom: 6,
            },
        })
    }

    /// Main NWN UI font handle.
    #[must_use]
    pub fn font(&self) -> Handle<Font> {
        self.font.clone()
    }

    /// Default text size requested by the installed NUI skin.
    #[must_use]
    pub const fn default_font_size(&self) -> f32 {
        self.font_size
    }

    /// Creates a text style using the installed NWN UI font.
    #[must_use]
    pub fn text_font(&self, size: f32) -> TextFont {
        TextFont::from_font_size(size).with_font(self.font.clone())
    }

    /// Primary label color.
    #[must_use]
    pub const fn text_color(&self) -> Color {
        self.palette.text
    }

    /// Button label color while hovered.
    #[must_use]
    pub const fn hover_text_color(&self) -> Color {
        self.palette.hover_text
    }

    /// Button label color while pressed.
    #[must_use]
    pub const fn active_text_color(&self) -> Color {
        self.palette.active_text
    }

    /// Gold accent color for headings and selected values.
    #[must_use]
    pub const fn accent_color(&self) -> Color {
        self.palette.accent
    }

    /// Muted color for secondary or status text.
    #[must_use]
    pub const fn muted_text_color(&self) -> Color {
        self.palette.muted_text
    }

    /// Muted color for secondary labels while hovered.
    #[must_use]
    pub const fn muted_hover_text_color(&self) -> Color {
        self.palette.muted_hover_text
    }

    /// Muted color for secondary labels while pressed.
    #[must_use]
    pub const fn muted_active_text_color(&self) -> Color {
        self.palette.muted_active_text
    }

    /// Color for disabled labels.
    #[must_use]
    pub const fn disabled_text_color(&self) -> Color {
        self.palette.disabled_text
    }

    /// Dark layer for text over decorative panel art.
    #[must_use]
    pub const fn artwork_scrim_color(&self) -> Color {
        self.palette.artwork_scrim
    }

    /// Creates a titlebar image component that uses the NUI header texture.
    #[must_use]
    pub fn titlebar_image(&self) -> ImageNode {
        sliced_image(&self.images.header, self.header_insets)
    }

    /// Creates the narrow NUI vertical scrollbar track image.
    #[must_use]
    pub fn scroll_track_image(&self) -> ImageNode {
        sliced_image(&self.images.scroll_track, NwnUiInsets::all(4))
    }

    /// Creates the NUI scrollbar cursor, cropped by two source pixels on each
    /// side so its ribs retain their original pixel width inside the track.
    #[must_use]
    pub fn scroll_thumb_image(&self) -> ImageNode {
        let mut slicer = NwnUiInsets::all(4).slicer();
        slicer.center_scale_mode = SliceScaleMode::Tile {
            stretch_value: 1.0
        };
        slicer.sides_scale_mode = SliceScaleMode::Tile {
            stretch_value: 1.0
        };
        ImageNode::new(self.images.scroll_thumb.clone())
            .with_rect(Rect::new(2.0, 0.0, 14.0, 16.0))
            .with_mode(NodeImageMode::Sliced(slicer))
    }

    /// Creates the installed NUI up-arrow image.
    #[must_use]
    pub fn scroll_up_image(&self) -> ImageNode {
        ImageNode::new(self.images.scroll_up.clone())
    }

    /// Creates the installed NUI down-arrow image.
    #[must_use]
    pub fn scroll_down_image(&self) -> ImageNode {
        ImageNode::new(self.images.scroll_down.clone())
    }

    /// Creates an icon image node for the close control.
    #[must_use]
    pub fn close_icon(&self) -> ImageNode {
        ImageNode::new(self.images.close.clone())
    }

    /// Creates an icon image node for the minimize control.
    #[must_use]
    pub fn minimize_icon(&self) -> ImageNode {
        ImageNode::new(self.images.minimize.clone())
    }
}

/// Error raised while reading or parsing an installed NUI skin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NwnUiThemeError {
    message: String,
}

impl NwnUiThemeError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for NwnUiThemeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for NwnUiThemeError {}

/// Marker for a nine-sliced NUI window/panel background.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct NwnUiPanel;

impl NwnUiPanel {
    /// Builds a panel bundle with the theme's window texture.
    ///
    /// Keep the frame node unpadded so the nine-slice image can reach its
    /// edges. Put panel content in a full-size child [`Node`] and apply layout
    /// padding to that child.
    #[must_use]
    #[expect(
        clippy::new_ret_no_self,
        reason = "constructor returns a Bevy bundle for this component"
    )]
    pub fn new(theme: &NwnUiTheme, node: Node) -> impl bevy::ecs::bundle::Bundle {
        (
            Self,
            node,
            sliced_image(&theme.images.panel, theme.panel_insets),
        )
    }

    /// Builds a panel frame with the same NUI trim as normal buttons.
    #[must_use]
    pub fn button_trim(theme: &NwnUiTheme, node: Node) -> impl bevy::ecs::bundle::Bundle {
        (
            Self,
            node,
            sliced_image(&theme.images.button_normal, theme.button_insets),
        )
    }

    /// Builds a panel whose skin remains visible over artwork behind it.
    #[must_use]
    pub fn translucent(
        theme: &NwnUiTheme,
        node: Node,
        opacity: f32,
    ) -> impl bevy::ecs::bundle::Bundle {
        let mut image = sliced_image(&theme.images.panel, theme.panel_insets);
        image.color = Color::srgba(1.0, 1.0, 1.0, opacity);
        (Self, node, image)
    }
}

/// Image that fills its UI node while preserving the source aspect ratio.
///
/// The plugin crops the source image after layout, so the image can follow
/// changes to its panel size without stretching the artwork.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct NwnUiCoverImage;

impl NwnUiCoverImage {
    /// Builds a cover image node. The caller supplies its position and size.
    #[must_use]
    #[expect(
        clippy::new_ret_no_self,
        reason = "constructor returns a Bevy bundle for this component"
    )]
    pub fn new(image: Handle<Image>, node: Node) -> impl bevy::ecs::bundle::Bundle {
        (
            Self,
            node,
            ImageNode::new(image).with_mode(NodeImageMode::Stretch),
        )
    }
}

/// Marker for a stateful NUI button.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct NwnUiButton;

impl NwnUiButton {
    /// Builds an interactive button bundle with normal, hover, pressed, and
    /// disabled NUI images. The standard Bevy [`Button`] and [`Hovered`]
    /// components are included for launcher actions.
    #[must_use]
    #[expect(
        clippy::new_ret_no_self,
        reason = "constructor returns a Bevy bundle for this component"
    )]
    pub fn new(theme: &NwnUiTheme, node: Node) -> impl bevy::ecs::bundle::Bundle {
        Self::translucent(theme, node, 1.0)
    }

    /// Builds a compact button from the installed NUI button textures.
    ///
    /// The retail textures are very wide. Cropping their center before
    /// nine-slicing keeps their gold frame legible on titlebar-size controls.
    #[must_use]
    pub fn compact(theme: &NwnUiTheme, node: Node, opacity: f32) -> impl bevy::ecs::bundle::Bundle {
        let visual = NwnUiStateImages {
            normal:   image_style(&theme.images.compact_button_normal, theme.button_insets),
            hover:    image_style(&theme.images.compact_button_hover, theme.button_insets),
            active:   image_style(&theme.images.compact_button_active, theme.button_insets),
            disabled: image_style(&theme.images.compact_button_normal, theme.button_insets)
                .with_tint(Color::srgba_u8(170, 165, 145, 255)),
            selected: None,
        }
        .with_opacity(opacity);
        (
            Self,
            Button,
            Hovered::default(),
            FocusPolicy::Block,
            node,
            visual.normal.image_node(),
            visual,
        )
    }

    /// Builds a button whose normal, hover, pressed, and disabled images share
    /// the requested opacity. Labels remain fully opaque in child nodes.
    #[must_use]
    pub fn translucent(
        theme: &NwnUiTheme,
        node: Node,
        opacity: f32,
    ) -> impl bevy::ecs::bundle::Bundle {
        let visual = NwnUiStateImages {
            normal:   image_style(&theme.images.button_normal, theme.button_insets),
            hover:    image_style(&theme.images.button_hover, theme.button_insets),
            active:   image_style(&theme.images.button_active, theme.button_insets),
            disabled: image_style(&theme.images.button_normal, theme.button_insets)
                .with_tint(Color::srgba_u8(170, 165, 145, 255)),
            selected: None,
        }
        .with_opacity(opacity);
        (
            Self,
            Button,
            Hovered::default(),
            FocusPolicy::Block,
            node,
            visual.normal.image_node(),
            visual,
        )
    }
}

/// Marker for a selectable NUI tab.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct NwnUiTab;

impl NwnUiTab {
    /// Builds an interactive tab bundle. Set [`NwnUiSelected::0`] when the
    /// active tab changes.
    #[must_use]
    #[expect(
        clippy::new_ret_no_self,
        reason = "constructor returns a Bevy bundle for this component"
    )]
    pub fn new(theme: &NwnUiTheme, node: Node, selected: bool) -> impl bevy::ecs::bundle::Bundle {
        (Self, selectable_control(theme, node, selected, 1.0))
    }
}

/// Marker for a selectable NUI game-menu item.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct NwnUiMenuItem;

impl NwnUiMenuItem {
    /// Builds a vertical menu choice with normal, hover, pressed, and selected
    /// images. Set [`NwnUiSelected::0`] when the active menu page changes.
    #[must_use]
    #[expect(
        clippy::new_ret_no_self,
        reason = "constructor returns a Bevy bundle for this component"
    )]
    pub fn new(theme: &NwnUiTheme, node: Node, selected: bool) -> impl bevy::ecs::bundle::Bundle {
        Self::translucent(theme, node, selected, 1.0)
    }

    /// Builds a menu item with the same opacity in every visual state.
    #[must_use]
    pub fn translucent(
        theme: &NwnUiTheme,
        node: Node,
        selected: bool,
        opacity: f32,
    ) -> impl bevy::ecs::bundle::Bundle {
        (Self, selectable_control(theme, node, selected, opacity))
    }
}

fn selectable_control(
    theme: &NwnUiTheme,
    node: Node,
    selected: bool,
    opacity: f32,
) -> impl bevy::ecs::bundle::Bundle {
    let selected_style = image_style(&theme.images.header, theme.header_insets);
    let visual = NwnUiStateImages {
        normal:   image_style(&theme.images.button_normal, theme.button_insets),
        hover:    image_style(&theme.images.button_hover, theme.button_insets),
        active:   image_style(&theme.images.button_active, theme.button_insets),
        disabled: image_style(&theme.images.button_normal, theme.button_insets)
            .with_tint(Color::srgba_u8(170, 165, 145, 255)),
        selected: Some(selected_style),
    }
    .with_opacity(opacity);
    (
        Button,
        Hovered::default(),
        FocusPolicy::Block,
        NwnUiSelected(selected),
        node,
        if selected {
            visual
                .selected
                .as_ref()
                .map_or_else(|| visual.normal.image_node(), NwnUiImageStyle::image_node)
        } else {
            visual.normal.image_node()
        },
        visual,
    )
}

/// Marker for the NUI header texture used behind the custom titlebar.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct NwnUiTitlebar;

impl NwnUiTitlebar {
    /// Builds a titlebar background bundle using the NUI header image.
    #[must_use]
    #[expect(
        clippy::new_ret_no_self,
        reason = "constructor returns a Bevy bundle for this component"
    )]
    pub fn new(theme: &NwnUiTheme, node: Node) -> impl bevy::ecs::bundle::Bundle {
        (
            Self,
            node,
            sliced_image(&theme.images.header, theme.header_insets),
        )
    }
}

/// Marks a button or tab as visually disabled.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NwnUiDisabled(pub bool);

/// Marks a tab or menu item as selected. `NwnUiPlugin` updates its image.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NwnUiSelected(pub bool);

/// Stateful row surface for a compact NUI table.
#[derive(Component, Clone, Copy, Debug)]
pub struct NwnUiTableRow {
    normal:         Color,
    hover:          Color,
    selected:       Color,
    selected_hover: Color,
    active:         Color,
}

impl NwnUiTableRow {
    /// Builds a table row with alternating dark surfaces and skin-colored
    /// states.
    #[must_use]
    #[expect(
        clippy::new_ret_no_self,
        reason = "constructor returns a Bevy bundle for this component"
    )]
    pub fn new(
        theme: &NwnUiTheme,
        node: Node,
        selected: bool,
        striped: bool,
    ) -> impl bevy::ecs::bundle::Bundle {
        let accent = theme.accent_color();
        let visual = Self {
            normal:         Color::srgba(0.0, 0.0, 0.0, if striped { 0.42 } else { 0.26 }),
            hover:          accent.with_alpha(0.22),
            selected:       accent.with_alpha(0.36),
            selected_hover: accent.with_alpha(0.44),
            active:         accent.with_alpha(0.52),
        };
        (
            visual,
            Button,
            Hovered::default(),
            FocusPolicy::Block,
            NwnUiSelected(selected),
            node,
            BackgroundColor(if selected {
                visual.selected
            } else {
                visual.normal
            }),
        )
    }
}

/// Installs the state-to-skin system for NUI button, tab, and menu bundles.
#[derive(Debug, Default)]
pub struct NwnUiPlugin;

impl Plugin for NwnUiPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, (update_nui_control_images, update_nui_table_rows))
            .add_systems(
                PostUpdate,
                (
                    update_cover_image_crops,
                    update_scroll_fades.after(VisibilitySystems::VisibilityPropagate),
                )
                    .in_set(UiSystems::PostLayout),
            );
    }
}

/// Which end of a scrollable area a fade covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NwnUiScrollEdge {
    /// The beginning of a vertical list.
    Top,
    /// The end of a vertical list.
    Bottom,
}

/// A directional fade that appears only while more content exists beyond its
/// edge.
#[derive(Component, Clone, Copy, Debug)]
pub struct NwnUiScrollFade {
    target: Entity,
    edge:   NwnUiScrollEdge,
}

impl NwnUiScrollFade {
    /// Builds a pointer-transparent overlay. The caller positions it over the
    /// scrollable area, excluding any separate scrollbar.
    #[must_use]
    #[expect(
        clippy::new_ret_no_self,
        reason = "constructor returns a Bevy bundle for this component"
    )]
    pub fn new(
        target: Entity,
        edge: NwnUiScrollEdge,
        node: Node,
    ) -> impl bevy::ecs::bundle::Bundle {
        let dark = Color::srgba(0.0, 0.0, 0.0, 0.72);
        let clear = Color::srgba(0.0, 0.0, 0.0, 0.0);
        let (start, end) = match edge {
            NwnUiScrollEdge::Top => (dark, clear),
            NwnUiScrollEdge::Bottom => (clear, dark),
        };
        (
            Self {
                target,
                edge,
            },
            node,
            BackgroundGradient::from(LinearGradient::to_bottom(vec![
                ColorStop::percent(start, 0.0),
                ColorStop::percent(end, 100.0),
            ])),
            FocusPolicy::Pass,
            Pickable::IGNORE,
            ZIndex(1),
            Visibility::Hidden,
        )
    }
}

fn update_scroll_fades(
    scrollables: Query<(&ScrollPosition, &ComputedNode, &InheritedVisibility)>,
    mut fades: Query<(&NwnUiScrollFade, &mut Visibility)>,
) {
    for (fade, mut visibility) in &mut fades {
        let Ok((position, computed, inherited_visibility)) = scrollables.get(fade.target) else {
            continue;
        };
        let visible_height =
            (computed.size().y - computed.scrollbar_size.y) * computed.inverse_scale_factor();
        let content_height = computed.content_size().y * computed.inverse_scale_factor();
        let max_scroll = (content_height - visible_height).max(0.0);
        let show = inherited_visibility.get()
            && match fade.edge {
                NwnUiScrollEdge::Top => position.y > 0.5,
                NwnUiScrollEdge::Bottom => position.y < max_scroll - 0.5,
            };
        let desired = if show {
            Visibility::Visible
        } else {
            Visibility::Hidden
        };
        if *visibility != desired {
            *visibility = desired;
        }
    }
}

#[derive(Clone, Debug)]
struct NwnUiImageStyle {
    image:  Handle<Image>,
    slicer: TextureSlicer,
    tint:   Color,
}

impl NwnUiImageStyle {
    fn image_node(&self) -> ImageNode {
        ImageNode::new(self.image.clone())
            .with_color(self.tint)
            .with_mode(NodeImageMode::Sliced(self.slicer.clone()))
    }
}

#[derive(Component, Clone, Debug)]
struct NwnUiStateImages {
    normal:   NwnUiImageStyle,
    hover:    NwnUiImageStyle,
    active:   NwnUiImageStyle,
    disabled: NwnUiImageStyle,
    selected: Option<NwnUiImageStyle>,
}

impl NwnUiStateImages {
    fn with_opacity(mut self, opacity: f32) -> Self {
        let opacity = opacity.clamp(0.0, 1.0);
        for style in [
            &mut self.normal,
            &mut self.hover,
            &mut self.active,
            &mut self.disabled,
        ] {
            style.tint = style.tint.with_alpha(opacity);
        }
        if let Some(selected) = &mut self.selected {
            selected.tint = selected.tint.with_alpha(opacity);
        }
        self
    }
}

fn image_style(image: &Handle<Image>, insets: NwnUiInsets) -> NwnUiImageStyle {
    NwnUiImageStyle {
        image:  image.clone(),
        slicer: insets.slicer(),
        tint:   Color::WHITE,
    }
}

impl NwnUiImageStyle {
    fn with_tint(mut self, tint: Color) -> Self {
        self.tint = tint;
        self
    }
}

fn sliced_image(image: &Handle<Image>, insets: NwnUiInsets) -> ImageNode {
    ImageNode::new(image.clone()).with_mode(NodeImageMode::Sliced(insets.slicer()))
}

fn update_nui_table_rows(
    mut rows: Query<(
        Has<Pressed>,
        &Hovered,
        &NwnUiSelected,
        &NwnUiTableRow,
        &mut BackgroundColor,
    )>,
) {
    for (pressed, hovered, selected, visual, mut background) in &mut rows {
        let color = match (pressed, hovered.0) {
            (true, _) => visual.active,
            (false, true) if selected.0 => visual.selected_hover,
            (false, true) => visual.hover,
            (false, false) if selected.0 => visual.selected,
            (false, false) => visual.normal,
        };
        if background.0 != color {
            background.0 = color;
        }
    }
}

type NwnUiControlImageData<'a> = (
    &'a mut ImageNode,
    &'a NwnUiStateImages,
    Has<Pressed>,
    Option<&'a Hovered>,
    Option<&'a NwnUiDisabled>,
    Option<&'a InteractionDisabled>,
    Option<&'a NwnUiSelected>,
);

fn update_nui_control_images(mut controls: Query<NwnUiControlImageData<'_>>) {
    for (mut image_node, styles, pressed, hovered, disabled, interaction_disabled, selected) in
        &mut controls
    {
        let style = if disabled.is_some_and(|value| value.0) || interaction_disabled.is_some() {
            &styles.disabled
        } else {
            match (pressed, hovered.is_some_and(|v| v.0)) {
                (true, _) => &styles.active,
                (false, true) => &styles.hover,
                (false, false) if selected.is_some_and(|value| value.0) => {
                    styles.selected.as_ref().unwrap_or(&styles.normal)
                }
                (false, false) => &styles.normal,
            }
        };
        let mode = NodeImageMode::Sliced(style.slicer.clone());
        if image_node.image != style.image {
            image_node.image = style.image.clone();
        }
        if image_node.image_mode != mode {
            image_node.image_mode = mode;
        }
        if image_node.color != style.tint {
            image_node.color = style.tint;
        }
    }
}

fn update_cover_image_crops(
    images: Res<Assets<Image>>,
    mut covers: Query<(&ComputedNode, &mut ImageNode), With<NwnUiCoverImage>>,
) {
    for (computed, mut node) in &mut covers {
        let Some(image) = images.get(&node.image) else {
            continue;
        };
        let target = computed.size();
        let source = image.size_f32();
        if target.x <= 0.0 || target.y <= 0.0 || source.x <= 0.0 || source.y <= 0.0 {
            continue;
        }

        let target_ratio = target.x / target.y;
        let source_ratio = source.x / source.y;
        let crop_size = if source_ratio > target_ratio {
            Vec2::new(source.y * target_ratio, source.y)
        } else {
            Vec2::new(source.x, source.x / target_ratio)
        };
        let rect = Rect::from_center_size(source * 0.5, crop_size);
        if node.rect != Some(rect) {
            node.rect = Some(rect);
        }
    }
}

fn compact_skin_image(
    snapshot: &NwnResourceSnapshot,
    resref: &str,
    image_assets: &mut Assets<Image>,
    target_width: usize,
    target_height: usize,
    inset: usize,
) -> Result<Handle<Image>, NwnUiThemeError> {
    let filename = if resref.to_ascii_lowercase().ends_with(".tga") {
        resref.to_owned()
    } else {
        format!("{resref}.tga")
    };
    let reference = ResolvedResRef::from_filename(&filename).map_err(|error| {
        NwnUiThemeError::new(format!("invalid NUI image resource {filename}: {error}"))
    })?;
    let mut resman = snapshot.new_resman();
    let resource = resman
        .demand(reference.base(), CachePolicy::Bypass)
        .map_err(|error| {
            NwnUiThemeError::new(format!("could not read installed {filename}: {error}"))
        })?;
    let texture = TgaTexture::from_res(&resource, CachePolicy::Bypass).map_err(|error| {
        NwnUiThemeError::new(format!("could not decode installed {filename}: {error}"))
    })?;
    let width = usize::from(texture.width);
    let height = usize::from(texture.height);
    if width < target_width
        || height < target_height
        || target_width <= 2 * inset
        || target_height <= 2 * inset
    {
        return Err(NwnUiThemeError::new(format!(
            "installed {filename} cannot supply a {target_width}x{target_height} NUI slice: \
             {width}x{height}"
        )));
    }
    let source = texture.decode_rgba8().map_err(|error| {
        NwnUiThemeError::new(format!("could not decode installed {filename}: {error}"))
    })?;
    let mut compact = vec![0_u8; target_width * target_height * 4];
    let map_axis = |position: usize, source_size: usize, target_size: usize| {
        if position < inset {
            position
        } else if position >= target_size - inset {
            source_size - target_size + position
        } else {
            source_size / 2 - (target_size - 2 * inset) / 2 + position - inset
        }
    };
    for y in 0..target_height {
        let source_y = map_axis(y, height, target_height);
        for x in 0..target_width {
            let source_x = map_axis(x, width, target_width);
            let source_offset = (source_y * width + source_x) * 4;
            let target_offset = (y * target_width + x) * 4;
            let target_end = target_offset
                .checked_add(4)
                .ok_or_else(|| NwnUiThemeError::new("NUI slice pixel offset overflowed"))?;
            let source_end = source_offset
                .checked_add(4)
                .ok_or_else(|| NwnUiThemeError::new("NUI source pixel offset overflowed"))?;
            let target_pixel = compact
                .get_mut(target_offset..target_end)
                .ok_or_else(|| NwnUiThemeError::new("NUI slice pixel is out of bounds"))?;
            let source_pixel = source
                .get(source_offset..source_end)
                .ok_or_else(|| NwnUiThemeError::new("NUI source pixel is out of bounds"))?;
            target_pixel.copy_from_slice(source_pixel);
        }
    }
    Ok(image_assets.add(Image::new(
        Extent3d {
            width:                 u32::try_from(target_width)
                .map_err(|_error| NwnUiThemeError::new("NUI slice width exceeds u32"))?,
            height:                u32::try_from(target_height)
                .map_err(|_error| NwnUiThemeError::new("NUI slice height exceeds u32"))?,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        compact,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::default(),
    )))
}

fn read_skin(snapshot: &NwnResourceSnapshot) -> Result<ParsedSkin, NwnUiThemeError> {
    let resource = ResolvedResRef::from_filename(SKIN_RESOURCE).map_err(|error| {
        NwnUiThemeError::new(format!("invalid NUI skin resource name: {error}"))
    })?;
    let mut resman = snapshot.new_resman();
    let resource = resman
        .demand(resource.base(), CachePolicy::Bypass)
        .map_err(|error| {
            NwnUiThemeError::new(format!("could not read installed {SKIN_RESOURCE}: {error}"))
        })?;
    let bytes = resource.read_all(CachePolicy::Bypass).map_err(|error| {
        NwnUiThemeError::new(format!("could not read installed {SKIN_RESOURCE}: {error}"))
    })?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|error| NwnUiThemeError::new(format!("{SKIN_RESOURCE} is not UTF-8: {error}")))?;
    Ok(ParsedSkin::parse(text))
}

#[derive(Debug, Default)]
struct ParsedSkin {
    sections: HashMap<String, Vec<HashMap<String, String>>>,
}

impl ParsedSkin {
    fn parse(text: &str) -> Self {
        let mut parsed = Self::default();
        let mut current_section: Option<String> = None;
        for line in text.lines() {
            let line = remove_comment(line).trim();
            if line.is_empty() {
                continue;
            }
            if let Some(section) = section_name(line) {
                let section = section.to_ascii_lowercase();
                parsed
                    .sections
                    .entry(section.clone())
                    .or_default()
                    .push(HashMap::new());
                current_section = Some(section);
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let Some(section) = current_section.as_ref() else {
                continue;
            };
            let Some(values) = parsed.sections.get_mut(section) else {
                continue;
            };
            let Some(current) = values.last_mut() else {
                continue;
            };
            current.insert(
                key.trim().to_ascii_lowercase(),
                trim_value(value.trim()).to_string(),
            );
        }
        parsed
    }

    fn required_value(&self, section: &str, key: &str) -> Result<String, NwnUiThemeError> {
        self.optional_value(section, key).ok_or_else(|| {
            NwnUiThemeError::new(format!("{SKIN_RESOURCE} is missing [{section}].{key}"))
        })
    }

    fn optional_value(&self, section: &str, key: &str) -> Option<String> {
        self.sections
            .get(&section.to_ascii_lowercase())?
            .iter()
            .rev()
            .find_map(|values| values.get(&key.to_ascii_lowercase()).cloned())
    }

    fn required_asset(&self, section: &str, key: &str) -> Result<String, NwnUiThemeError> {
        let value = self.required_value(section, key)?;
        let filename = value
            .rsplit_once('/')
            .map_or(value.as_str(), |(_, filename)| filename);
        let stem = filename
            .rsplit_once('.')
            .map_or(filename, |(_, without_extension)| without_extension);
        if stem.is_empty() {
            return Err(NwnUiThemeError::new(format!(
                "{SKIN_RESOURCE} has an empty [{section}].{key} reference"
            )));
        }
        Ok(stem.to_ascii_lowercase())
    }
}

fn section_name(line: &str) -> Option<&str> {
    if let Some(inner) = line
        .strip_prefix("[[")
        .and_then(|value| value.strip_suffix("]]"))
    {
        return Some(inner.trim());
    }
    line.strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .map(str::trim)
}

fn remove_comment(line: &str) -> &str {
    let mut quoted = false;
    for (index, character) in line.char_indices() {
        if character == '"' {
            quoted = !quoted;
        } else if !quoted
            && (character == ';'
                || (character == '/'
                    && line.get(index..).is_some_and(|tail| tail.starts_with("//"))))
        {
            return line.get(..index).unwrap_or(line);
        }
    }
    line
}

fn trim_value(value: &str) -> &str {
    value
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .unwrap_or(value)
        .trim()
}

fn parse_color(value: &str) -> Option<Color> {
    let hex = value.strip_prefix('#')?;
    match hex.len() {
        6 => {
            let red = u8::from_str_radix(hex.get(0..2)?, 16).ok()?;
            let green = u8::from_str_radix(hex.get(2..4)?, 16).ok()?;
            let blue = u8::from_str_radix(hex.get(4..6)?, 16).ok()?;
            Some(Color::srgb_u8(red, green, blue))
        }
        8 => {
            let red = u8::from_str_radix(hex.get(0..2)?, 16).ok()?;
            let green = u8::from_str_radix(hex.get(2..4)?, 16).ok()?;
            let blue = u8::from_str_radix(hex.get(4..6)?, 16).ok()?;
            let alpha = u8::from_str_radix(hex.get(6..8)?, 16).ok()?;
            Some(Color::srgba_u8(red, green, blue, alpha))
        }
        _ => None,
    }
}


#[cfg(test)]
mod tests {
    use super::{ParsedSkin, parse_color};

    #[test]
    fn parses_retail_nui_sections_and_color_values() {
        let skin = ParsedSkin::parse(
            r##"
[button]
normal="nui_button_n"
hover="nui_button_h"
active="nui_button_a"
text_normal="#FFFFFFFF"
[window]
border_image="nui_windowh"
background="#000000FF"
[tab]
background="nui_header"
[window.header.close_button]
normal="nui_close"
[[fonts]]
name="(default)"
resref="fnt_maintext"
font_size=17.0
"##,
        );
        assert_eq!(
            skin.required_asset("button", "normal").ok().as_deref(),
            Some("nui_button_n")
        );
        assert_eq!(
            skin.required_asset("window.header.close_button", "normal")
                .ok()
                .as_deref(),
            Some("nui_close")
        );
        assert_eq!(
            skin.optional_value("fonts", "resref").as_deref(),
            Some("fnt_maintext")
        );
        assert_eq!(
            skin.optional_value("window", "background").as_deref(),
            Some("#000000FF")
        );
        assert_eq!(
            parse_color("#C8C8C8FF"),
            Some(bevy::prelude::Color::srgba_u8(200, 200, 200, 255))
        );
    }
}

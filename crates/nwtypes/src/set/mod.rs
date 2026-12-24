#![forbid(unsafe_code)]
#![doc = include_str!("README.md")]

use std::{
    collections::BTreeMap,
    fmt,
    fs::File,
    io::{self, Read, Write},
    path::Path,
};

use nwtypes::{encoding::prelude::*, resman::prelude::*};
use tracing::instrument;

/// NWN resource type id for `set`.
pub const SET_RES_TYPE: ResType = ResType(2013);

/// Errors while reading or parsing `SET` payloads.
#[derive(Debug)]
pub enum SetError {
    /// An I/O operation failed.
    Io(io::Error),
    /// Resource-manager access failed.
    ResMan(ResManError),
    /// Native text could not be encoded.
    Encoding(EncodingConversionError),
    /// Invalid or unsupported payload.
    Message(String),
}

impl SetError {
    /// Creates a free-form `SET` error message.
    ///
    /// # Examples
    ///
    /// ```rust,no_run
    /// let error = nwtypes::set::SetError::msg("bad set");
    /// assert_eq!(error.to_string(), "bad set");
    /// ```
    pub fn msg(message: impl Into<String>) -> Self {
        Self::Message(message.into())
    }
}

impl fmt::Display for SetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => error.fmt(f),
            Self::ResMan(error) => error.fmt(f),
            Self::Encoding(error) => error.fmt(f),
            Self::Message(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for SetError {}

impl From<io::Error> for SetError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<ResManError> for SetError {
    fn from(value: ResManError) -> Self {
        Self::ResMan(value)
    }
}

impl From<EncodingConversionError> for SetError {
    fn from(value: EncodingConversionError) -> Self {
        Self::Encoding(value)
    }
}

/// Result type for `SET` operations.
pub type SetResult<T> = Result<T, SetError>;

/// Encoding retained by a source-preserving SET document.
///
/// SET files are native text resources and are normally encoded using one of
/// the two Windows code pages selected by [`NwnTextContext`]. The enum keeps
/// that choice visible to an editor without exposing the internal text decoder
/// implementation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SetSourceEncoding {
    /// Windows-1252 (the default English/Western-European encoding).
    Windows1252,
    /// Windows-1250 (the Polish/Central-European encoding).
    Windows1250,
}

impl SetSourceEncoding {
    /// Returns the corresponding native legacy encoding.
    #[must_use]
    pub const fn legacy(self) -> LegacyEncoding {
        match self {
            Self::Windows1252 => LegacyEncoding::Windows1252,
            Self::Windows1250 => LegacyEncoding::Windows1250,
        }
    }

    /// Returns the canonical encoding label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        self.legacy().label()
    }
}

impl From<LegacyEncoding> for SetSourceEncoding {
    fn from(value: LegacyEncoding) -> Self {
        match value {
            LegacyEncoding::Windows1252 => Self::Windows1252,
            LegacyEncoding::Windows1250 => Self::Windows1250,
        }
    }
}

impl From<SetSourceEncoding> for LegacyEncoding {
    fn from(value: SetSourceEncoding) -> Self {
        value.legacy()
    }
}

/// Line-ending style observed in a SET source document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SetLineEnding {
    /// Unix line feeds (`\n`).
    Lf,
    /// Windows carriage-return/line-feed pairs (`\r\n`).
    CrLf,
    /// Classic-Mac carriage returns (`\r`).
    Cr,
    /// More than one style occurs in the source.
    Mixed,
    /// The source has no line terminators.
    None,
}

impl SetLineEnding {
    /// Returns the terminator used for structural insertions. `Mixed`, `None`,
    /// and an empty source use LF as the deterministic fallback.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lf | Self::Mixed | Self::None => "\n",
            Self::CrLf => "\r\n",
            Self::Cr => "\r",
        }
    }
}

/// Severity of a source/document diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SetDiagnosticSeverity {
    /// A recoverable authored-data issue.
    Warning,
    /// An issue that prevents a safe package operation.
    Error,
}

/// A typed diagnostic retaining the source location of an authored issue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetDiagnostic {
    /// Stable diagnostic code.
    pub code:     String,
    /// Human-readable diagnostic message.
    pub message:  String,
    /// Severity used by an editor or package operation.
    pub severity: SetDiagnosticSeverity,
    /// Section containing the issue, if known.
    pub section:  Option<String>,
    /// Key containing the issue, if known.
    pub key:      Option<String>,
    /// One-based source line, if known.
    pub line:     Option<usize>,
}

impl SetDiagnostic {
    fn warning(
        code: impl Into<String>,
        message: impl Into<String>,
        section: Option<String>,
        key: Option<String>,
        line: Option<usize>,
    ) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            severity: SetDiagnosticSeverity::Warning,
            section,
            key,
            line,
        }
    }
}

/// Classification of one physical source line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SetSourceLineKind {
    /// Empty or whitespace-only line.
    Blank,
    /// Full-line comment (`;` or `//`).
    Comment,
    /// Section header (`[NAME]`).
    Section,
    /// A key/value assignment containing `=`.
    Entry,
    /// Non-empty content that is not a section or assignment.
    Malformed,
}

/// Physical line in the source-preserving document.
///
/// Byte offsets refer to the UTF-8 decoded source text returned by
/// [`decode_legacy_preserving`]. They are safe to use with [`SetSourcePatch`];
/// untouched spans are re-encoded through the reversible legacy codec so their
/// original native bytes remain intact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetSourceLine {
    /// One-based line number.
    pub line:        usize,
    /// Text excluding its line terminator.
    pub text:        String,
    /// Exact line terminator (`"\\n"`, `"\\r\\n"`, `"\\r"`, or empty).
    pub line_ending: String,
    /// Byte offset of the line's first character.
    pub byte_start:  usize,
    /// Byte offset immediately after the line, including its terminator.
    pub byte_end:    usize,
    /// Parsed line classification.
    pub kind:        SetSourceLineKind,
}

/// Authored key/value entry, including duplicate and unknown entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetSourceEntry {
    /// Original key spelling, excluding surrounding key whitespace.
    pub key:         String,
    /// Value with surrounding assignment whitespace removed, but otherwise
    /// untouched (including malformed text and quotes).
    pub value:       String,
    /// One-based source line.
    pub line:        usize,
    /// Byte offset of the physical line start.
    pub byte_start:  usize,
    /// Byte offset immediately after the physical line.
    pub byte_end:    usize,
    /// Byte range covering only the value's meaningful span. Replacing this
    /// range keeps indentation and `key =  value` spacing intact.
    pub value_start: usize,
    /// End of [`Self::value_start`] range.
    pub value_end:   usize,
    /// Whether this assignment repeats another key in the same section.
    pub duplicate:   bool,
    /// Whether the key is not part of the typed SET schema.
    pub unknown:     bool,
}

/// Section in authored source order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetSourceSection {
    /// Original section-name spelling without brackets.
    pub name:       String,
    /// Zero-based occurrence among case-insensitively matching sections.
    pub occurrence: usize,
    /// One-based header line.
    pub line:       usize,
    /// Byte offset of the section header.
    pub byte_start: usize,
    /// Byte offset at which this section ends (the next header or EOF).
    pub byte_end:   usize,
    /// All assignments in authored order, including duplicates.
    pub entries:    Vec<SetSourceEntry>,
}

/// An unknown section or extension field projected from a typed SET model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetUnknownSection {
    /// Original section-name spelling.
    pub name:    String,
    /// Authored entries in source order, including duplicates.
    pub entries: Vec<(String, String)>,
}

/// Declared catalog counts from `[... TYPES]`, `[... RULES]`, `[TILES]`, and
/// `[GROUPS]` sections. Counts are kept separate from actual collection lengths
/// so disagreements remain diagnosable and editable.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SetCounts {
    /// Declared terrain catalog count.
    pub terrain_types:   Option<u32>,
    /// Declared crosser catalog count.
    pub crosser_types:   Option<u32>,
    /// Declared primary-rule count.
    pub primary_rules:   Option<u32>,
    /// Declared secondary-rule count.
    pub secondary_rules: Option<u32>,
    /// Declared tile count.
    pub tiles:           Option<u32>,
    /// Declared group count.
    pub groups:          Option<u32>,
    /// Counts from extension sections not recognized by the typed schema.
    pub extensions:      BTreeMap<String, u32>,
}

/// A single source range replacement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetSourcePatch {
    /// Byte offset (inclusive) in the current decoded source.
    pub start:       usize,
    /// Byte offset (exclusive) in the current decoded source.
    pub end:         usize,
    /// Replacement text. It may contain line endings and comments.
    pub replacement: String,
}

impl SetSourcePatch {
    /// Creates a source range replacement.
    #[must_use]
    pub fn new(start: usize, end: usize, replacement: impl Into<String>) -> Self {
        Self {
            start,
            end,
            replacement: replacement.into(),
        }
    }
}

/// Compatibility alias used by editor integrations.
pub type SetPatch = SetSourcePatch;

/// The inverse source operation returned by a semantic edit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SetEditResult {
    /// Human-readable edit label.
    pub label:   String,
    /// Patches that restore the source before this edit. They are ordered for
    /// application against the post-edit source.
    pub inverse: Vec<SetSourcePatch>,
}

/// Source-preserving semantic edit operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetEdit {
    /// Replace or insert one value in a named section.
    SetValue {
        /// Section name, matched case-insensitively.
        section: String,
        /// Key name, matched case-insensitively.
        key:     String,
        /// Authored replacement value (without assignment whitespace).
        value:   String,
    },
    /// Remove one key assignment while leaving all other source text intact.
    RemoveValue {
        /// Section name, matched case-insensitively.
        section: String,
        /// Key name, matched case-insensitively.
        key:     String,
    },
    /// Add a section at EOF with the authored entries.
    AddSection {
        /// New section name.
        name:    String,
        /// Key/value pairs in insertion order.
        entries: Vec<(String, String)>,
    },
    /// Remove one section and its authored body.
    RemoveSection {
        /// Section name, matched case-insensitively.
        name: String,
    },
    /// Reindex tile sections and references in group/tile-door source.
    ReindexTiles {
        /// Mapping from authored tile id to replacement tile id.
        mapping: BTreeMap<u32, u32>,
    },
    /// Reindex terrain section identifiers.
    ReindexTerrains {
        /// Mapping from authored terrain id to replacement terrain id.
        mapping: BTreeMap<u32, u32>,
    },
    /// Reindex crosser section identifiers.
    ReindexCrossers {
        /// Mapping from authored crosser id to replacement crosser id.
        mapping: BTreeMap<u32, u32>,
    },
    /// Rename an explicitly selected resource reference throughout the SET
    /// source. The operation replaces only value spans, so comments,
    /// indentation, duplicate keys, and unknown sections remain intact.
    RenameAsset {
        /// Existing resource/reference spelling to match case-insensitively.
        from: String,
        /// Replacement resource/reference spelling.
        to:   String,
    },
    /// Apply one or more explicit source patches in one transaction.
    SourcePatches(Vec<SetSourcePatch>),
}

/// Parsed tileset payload.
///
/// The representation preserves the authored section structure explicitly:
/// top-level metadata, terrain and crosser catalogs, primary rules, tiles,
/// tile-door metadata, and groups remain distinct keyed collections rather than
/// being flattened into one generic map.
///
/// # Examples
///
/// ```rust,no_run
/// let set_file = nwtypes::set::SetFile::default();
/// assert!(set_file.tiles.is_empty());
/// ```
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SetFile {
    /// Top-level `[GENERAL]` metadata.
    pub general:          SetGeneral,
    /// Optional `[GRASS]` block.
    pub grass:            Option<SetGrass>,
    /// `[TERRAINN]` entries keyed by terrain id.
    pub terrains:         BTreeMap<u32, SetNamedType>,
    /// `[CROSSERN]` entries keyed by crosser id.
    pub crossers:         BTreeMap<u32, SetNamedType>,
    /// `[PRIMARY RULEN]` entries keyed by rule id.
    pub primary_rules:    BTreeMap<u32, SetPrimaryRule>,
    /// `[SECONDARY RULEN]` entries keyed by rule id.
    pub secondary_rules:  BTreeMap<u32, SetSecondaryRule>,
    /// `[TILEN]` entries keyed by tile id.
    pub tiles:            BTreeMap<u32, SetTile>,
    /// `[TILENMDOORK]` entries keyed by `(tile_id, door_id)`.
    pub tile_doors:       BTreeMap<(u32, u32), SetTileDoor>,
    /// `[GROUPN]` entries keyed by group id.
    pub groups:           BTreeMap<u32, SetGroup>,
    /// Declared catalog counts. These are kept independently of collection
    /// lengths so malformed/disagreeing authored counts remain visible.
    pub counts:           SetCounts,
    /// Unknown sections and extension fields projected from the source. The
    /// source-preserving [`SetDocument`] remains authoritative for exact
    /// spelling, whitespace, and line placement.
    pub unknown_sections: Vec<SetUnknownSection>,
}

impl SetFile {
    /// Reads a `SET` file from disk.
    ///
    /// # Errors
    ///
    /// Returns [`SetError`] if the file cannot be opened or parsed.
    ///
    /// # Examples
    ///
    /// ```rust,no_run
    /// let _ = nwtypes::set::SetFile::from_file(
    ///     std::path::Path::new("tileset.set"),
    ///     nwtypes::encoding::NwnTextContext::english(),
    /// );
    /// ```
    pub fn from_file(path: impl AsRef<Path>, context: NwnTextContext) -> SetResult<Self> {
        let mut file = File::open(path.as_ref())?;
        read_set(&mut file, context)
    }

    /// Reads a `SET` file from a [`Res`].
    ///
    /// # Errors
    ///
    /// Returns [`SetError`] if the resource is not a SET type or the bytes
    /// cannot be parsed.
    pub fn from_res(
        res: &Res,
        cache_policy: CachePolicy,
        context: NwnTextContext,
    ) -> SetResult<Self> {
        if res.resref().res_type() != SET_RES_TYPE {
            return Err(SetError::msg(format!(
                "expected set resource, got {}",
                res.resref()
            )));
        }

        let bytes = res.read_all(cache_policy)?;
        let text = decode_legacy_preserving(context.encoding(), &bytes);
        parse_set(&text)
    }

    /// Reads a `SET` file from a [`ResMan`] by tileset name.
    pub fn from_resman(
        resman: &mut ResMan,
        set_name: &str,
        cache_policy: CachePolicy,
    ) -> SetResult<Self> {
        let resolved = ResolvedResRef::from_filename(&format!("{set_name}.set"))
            .map_err(|error| SetError::msg(format!("set resref: {error}")))?;
        let res = resman
            .get_resolved(&resolved)
            .ok_or_else(|| SetError::msg(format!("tileset not found in ResMan: {resolved}")))?;
        Self::from_res(&res, cache_policy, resman.text_context())
    }
}

/// Parsed `[GENERAL]` section.
///
/// # Examples
///
/// ```rust,no_run
/// let general = nwtypes::set::SetGeneral::default();
/// assert!(general.name.is_none());
/// ```
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SetGeneral {
    /// Internal tileset name.
    pub name:                  Option<String>,
    /// Declared resource type, usually `SET`.
    pub file_type:             Option<String>,
    /// Declared version string.
    pub version:               Option<String>,
    /// Whether the tileset is interior.
    pub interior:              Option<bool>,
    /// Whether height transitions are enabled.
    pub has_height_transition: Option<bool>,
    /// Environment map name.
    pub env_map:               Option<String>,
    /// Transition type id.
    pub transition:            Option<i32>,
    /// Selector height hint.
    pub selector_height:       Option<i32>,
    /// Dialog.tlk string reference for the localized display name.
    pub display_name:          Option<i32>,
    /// Fallback unlocalized display name.
    pub unlocalized_name:      Option<String>,
    /// Default border terrain tag.
    pub border:                Option<String>,
    /// Default terrain tag.
    pub default_terrain:       Option<String>,
    /// Default floor terrain tag.
    pub floor:                 Option<String>,
}

/// Parsed `[GRASS]` section.
///
/// # Examples
///
/// ```rust,no_run
/// let grass = nwtypes::set::SetGrass::default();
/// assert!(grass.texture_name.is_none());
/// ```
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SetGrass {
    /// Whether grass rendering is enabled.
    pub grass:        Option<bool>,
    /// Grass texture resource name.
    pub texture_name: Option<String>,
    /// Grass density value.
    pub density:      Option<f32>,
    /// Grass height value.
    pub height:       Option<f32>,
    /// Ambient grass color.
    pub ambient:      Option<[f32; 3]>,
    /// Diffuse grass color.
    pub diffuse:      Option<[f32; 3]>,
}

/// Named tileset catalog entry such as `[TERRAIN0]` or `[CROSSER0]`.
///
/// # Examples
///
/// ```rust,no_run
/// let named = nwtypes::set::SetNamedType::default();
/// assert_eq!(named.id, 0);
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SetNamedType {
    /// Entry id from the section suffix.
    pub id:      u32,
    /// Display or symbolic name.
    pub name:    Option<String>,
    /// Optional dialog.tlk string reference.
    pub str_ref: Option<i32>,
}

/// Terrain corner annotation on a tile.
///
/// # Examples
///
/// ```rust,no_run
/// let corner = nwtypes::set::SetTileCorner::default();
/// assert!(corner.terrain.is_none());
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SetTileCorner {
    /// Terrain tag for this corner.
    pub terrain: Option<String>,
    /// Height step at this corner.
    pub height:  Option<i32>,
}

/// Set of edge crosser tags on a tile.
///
/// # Examples
///
/// ```rust,no_run
/// let edges = nwtypes::set::SetTileEdges::default();
/// assert!(edges.top.is_none());
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SetTileEdges {
    /// Crosser tag on the top edge.
    pub top:    Option<String>,
    /// Crosser tag on the right edge.
    pub right:  Option<String>,
    /// Crosser tag on the bottom edge.
    pub bottom: Option<String>,
    /// Crosser tag on the left edge.
    pub left:   Option<String>,
}

/// Parsed `[TILEN]` section.
///
/// # Examples
///
/// ```rust,no_run
/// let tile = nwtypes::set::SetTile::default();
/// assert_eq!(tile.id, 0);
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SetTile {
    /// Tile id from the section suffix.
    pub id: u32,
    /// MDL resource name.
    pub model: Option<String>,
    /// Walkmesh identifier.
    pub walkmesh: Option<String>,
    /// Top-left terrain annotation.
    pub top_left: SetTileCorner,
    /// Top-right terrain annotation.
    pub top_right: SetTileCorner,
    /// Bottom-left terrain annotation.
    pub bottom_left: SetTileCorner,
    /// Bottom-right terrain annotation.
    pub bottom_right: SetTileCorner,
    /// Edge crosser tags.
    pub edge_crossers: SetTileEdges,
    /// First main-light flag.
    pub main_light_1: Option<bool>,
    /// Second main-light flag.
    pub main_light_2: Option<bool>,
    /// First source-light flag.
    pub source_light_1: Option<bool>,
    /// Second source-light flag.
    pub source_light_2: Option<bool>,
    /// First animation-loop flag.
    pub anim_loop_1: Option<bool>,
    /// Second animation-loop flag.
    pub anim_loop_2: Option<bool>,
    /// Third animation-loop flag.
    pub anim_loop_3: Option<bool>,
    /// Door count declared on the tile.
    pub doors: Option<u32>,
    /// Sound count declared on the tile.
    pub sounds: Option<u32>,
    /// Path node marker.
    pub path_node: Option<String>,
    /// Path node orientation.
    pub orientation: Option<i32>,
    /// Visibility node marker.
    pub visibility_node: Option<String>,
    /// Visibility node orientation.
    pub visibility_orientation: Option<i32>,
    /// Optional door visibility node marker.
    pub door_visibility_node: Option<String>,
    /// Optional door visibility node orientation.
    pub door_visibility_orientation: Option<i32>,
    /// 2D selector image name.
    pub image_map_2d: Option<String>,
}

/// Parsed `[TILENDOORK]` section.
///
/// # Examples
///
/// ```rust,no_run
/// let door = nwtypes::set::SetTileDoor::default();
/// assert_eq!(door.tile_id, 0);
/// ```
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SetTileDoor {
    /// Tile id from the section prefix.
    pub tile_id:     u32,
    /// Door id from the section suffix.
    pub door_id:     u32,
    /// Door type identifier.
    pub door_type:   Option<i32>,
    /// Door marker X coordinate.
    pub x:           Option<f32>,
    /// Door marker Y coordinate.
    pub y:           Option<f32>,
    /// Door marker Z coordinate.
    pub z:           Option<f32>,
    /// Door marker orientation.
    pub orientation: Option<i32>,
}

/// Parsed `[GROUPN]` section.
///
/// # Examples
///
/// ```rust,no_run
/// let group = nwtypes::set::SetGroup::default();
/// assert!(group.tiles.is_empty());
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SetGroup {
    /// Group id from the section suffix.
    pub id:      u32,
    /// Group display name.
    pub name:    Option<String>,
    /// Optional dialog.tlk string reference.
    pub str_ref: Option<i32>,
    /// Group row count.
    pub rows:    Option<u32>,
    /// Group column count.
    pub columns: Option<u32>,
    /// Group tile layout keyed by zero-based cell index.
    pub tiles:   BTreeMap<u32, Option<u32>>,
}

/// Parsed `[PRIMARY RULEN]` section.
///
/// # Examples
///
/// ```rust,no_run
/// let rule = nwtypes::set::SetPrimaryRule::default();
/// assert_eq!(rule.id, 0);
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SetPrimaryRule {
    /// Rule id from the section suffix.
    pub id:              u32,
    /// Terrain tag for the placed tile.
    pub placed:          Option<String>,
    /// Height for the placed terrain.
    pub placed_height:   Option<i32>,
    /// Terrain tag for the adjacent tile.
    pub adjacent:        Option<String>,
    /// Height for the adjacent terrain.
    pub adjacent_height: Option<i32>,
    /// Terrain tag after applying the rule.
    pub changed:         Option<String>,
    /// Height after applying the rule.
    pub changed_height:  Option<i32>,
}

/// Parsed `[SECONDARY RULEN]` section.
///
/// Secondary rules use the same placed/adjacent/changed compatibility shape as
/// primary rules in shipped SET files. A few third-party tilesets additionally
/// name the two participating rule sides; those fields are projected when
/// present and their original spelling remains available through
/// [`SetDocument::sections`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SetSecondaryRule {
    /// Rule id from the section suffix.
    pub id:              u32,
    /// Terrain tag for the placed tile.
    pub placed:          Option<String>,
    /// Height for the placed terrain.
    pub placed_height:   Option<i32>,
    /// Terrain tag for the adjacent tile.
    pub adjacent:        Option<String>,
    /// Height for the adjacent terrain.
    pub adjacent_height: Option<i32>,
    /// Terrain tag after applying the rule.
    pub changed:         Option<String>,
    /// Height after applying the rule.
    pub changed_height:  Option<i32>,
    /// Optional primary-rule reference used by extended dialects.
    pub primary:         Option<String>,
    /// Optional secondary-rule reference used by extended dialects.
    pub secondary:       Option<String>,
}

/// Reads a `SET` file from `reader`.
///
/// # Errors
///
/// Returns [`SetError`] if the data cannot be read or does not conform to the
/// SET format.
///
/// # Examples
///
/// ```rust,no_run
/// let mut reader = std::io::Cursor::new(Vec::<u8>::new());
/// let _ = nwtypes::set::read_set(
///     &mut reader,
///     nwtypes::encoding::NwnTextContext::english(),
/// );
/// ```
#[instrument(level = "debug", skip_all, err)]
pub fn read_set<R: Read>(reader: &mut R, context: NwnTextContext) -> SetResult<SetFile> {
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes)?;
    let text = decode_legacy_preserving(context.encoding(), &bytes);
    parse_set(&text)
}

/// Reads a lossless source-preserving SET document from `reader`.
pub fn read_set_document<R: Read>(
    reader: &mut R,
    context: NwnTextContext,
) -> SetResult<SetDocument> {
    SetDocument::from_reader(reader, context)
}

/// A SET document that keeps the original text alongside [`SetFile`]. Edits
/// replace only the selected range. Comments, whitespace, duplicate
/// assignments, unknown sections and malformed values elsewhere stay intact.
#[derive(Debug, Clone)]
pub struct SetDocument {
    source_text:  String,
    source_bytes: Vec<u8>,
    encoding:     LegacyEncoding,
    lines:        Vec<SetSourceLine>,
    sections:     Vec<SetSourceSection>,
    model:        SetFile,
    diagnostics:  Vec<SetDiagnostic>,
}

impl SetDocument {
    /// Parses a source-preserving document from text. This is an alias for
    /// [`Self::from_text`] useful when the caller is not distinguishing bytes
    /// from decoded source.
    pub fn parse(text: &str, context: NwnTextContext) -> SetResult<Self> {
        Self::from_text(text, context)
    }

    /// Compatibility alias for [`Self::from_text`].
    pub fn from_source(text: &str, context: NwnTextContext) -> SetResult<Self> {
        Self::from_text(text, context)
    }

    /// Parses a SET source from native bytes while retaining the exact input
    /// bytes for a no-op round trip. Unlike [`parse_set`], an empty or
    /// malformed source is accepted so the editor can repair it in place.
    pub fn from_bytes(bytes: &[u8], context: NwnTextContext) -> SetResult<Self> {
        let text = decode_legacy_preserving(context.encoding(), bytes);
        let mut document = Self::from_decoded_text(text, context.encoding())?;
        document.source_bytes = bytes.to_vec();
        Ok(document)
    }

    /// Parses reversible SET text using the selected native text context.
    pub fn from_text(text: &str, context: NwnTextContext) -> SetResult<Self> {
        let bytes = encode_legacy_preserving(context.encoding(), text)?;
        let mut document = Self::from_decoded_text(text.to_string(), context.encoding())?;
        document.source_bytes = bytes;
        Ok(document)
    }

    /// Reads a source-preserving document from a reader.
    pub fn from_reader<R: Read>(reader: &mut R, context: NwnTextContext) -> SetResult<Self> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes)?;
        Self::from_bytes(&bytes, context)
    }

    /// Reads a source-preserving document from disk.
    pub fn from_file(path: impl AsRef<Path>, context: NwnTextContext) -> SetResult<Self> {
        let mut file = File::open(path.as_ref())?;
        Self::from_reader(&mut file, context)
    }

    /// Reads a source-preserving document from a resource-manager resource.
    pub fn from_res(
        res: &Res,
        cache_policy: CachePolicy,
        context: NwnTextContext,
    ) -> SetResult<Self> {
        if res.resref().res_type() != SET_RES_TYPE {
            return Err(SetError::msg(format!(
                "expected set resource, got {}",
                res.resref()
            )));
        }
        let bytes = res.read_all(cache_policy)?;
        Self::from_bytes(&bytes, context)
    }

    /// Returns the source-preserving document for a named tileset in a
    /// resource manager.
    pub fn from_resman(
        resman: &mut ResMan,
        set_name: &str,
        cache_policy: CachePolicy,
    ) -> SetResult<Self> {
        let resolved = ResolvedResRef::from_filename(&format!("{set_name}.set"))
            .map_err(|error| SetError::msg(format!("set resref: {error}")))?;
        let res = resman
            .get_resolved(&resolved)
            .ok_or_else(|| SetError::msg(format!("tileset not found in ResMan: {resolved}")))?;
        Self::from_res(&res, cache_policy, resman.text_context())
    }

    fn from_decoded_text(source_text: String, encoding: LegacyEncoding) -> SetResult<Self> {
        let parsed = parse_source(&source_text);
        let model = typed_from_source(&parsed);
        let diagnostics = diagnose_source(&parsed, &model);
        Ok(Self {
            source_text,
            source_bytes: Vec::new(),
            encoding,
            lines: parsed.lines,
            sections: parsed.sections,
            model,
            diagnostics,
        })
    }

    /// Returns the reversible decoded source text.
    #[must_use]
    pub fn source_text(&self) -> &str {
        &self.source_text
    }

    /// Compatibility alias for [`Self::source_text`].
    #[must_use]
    pub fn text(&self) -> &str {
        self.source_text()
    }

    /// Returns the exact native bytes currently represented by this document.
    #[must_use]
    pub fn source_bytes(&self) -> &[u8] {
        &self.source_bytes
    }

    /// Compatibility alias for [`Self::source_bytes`].
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        self.source_bytes()
    }

    /// Returns the retained source encoding.
    #[must_use]
    pub fn source_encoding(&self) -> SetSourceEncoding {
        self.encoding.into()
    }

    /// Returns the underlying native legacy encoding.
    #[must_use]
    pub const fn encoding(&self) -> LegacyEncoding {
        self.encoding
    }

    /// Returns all physical lines in source order.
    #[must_use]
    pub fn lines(&self) -> &[SetSourceLine] {
        &self.lines
    }

    /// Returns all parsed sections in authored order, including duplicate
    /// sections and every assignment in each section.
    #[must_use]
    pub fn sections(&self) -> &[SetSourceSection] {
        &self.sections
    }

    /// Returns the dominant line-ending style used for structural insertions.
    #[must_use]
    pub fn line_ending(&self) -> SetLineEnding {
        detect_line_ending(&self.lines)
    }

    /// Returns the typed SET projection.
    #[must_use]
    pub fn set_file(&self) -> &SetFile {
        &self.model
    }

    /// Compatibility alias for [`Self::set_file`].
    #[must_use]
    pub fn model(&self) -> &SetFile {
        self.set_file()
    }

    /// Compatibility alias for typed-model consumers.
    #[must_use]
    pub fn typed(&self) -> &SetFile {
        self.set_file()
    }

    /// Returns source-located diagnostics without rejecting malformed source.
    #[must_use]
    pub fn diagnostics(&self) -> &[SetDiagnostic] {
        &self.diagnostics
    }

    /// Writes the exact current native bytes.
    pub fn write<W: Write>(&self, writer: &mut W) -> SetResult<()> {
        writer.write_all(&self.source_bytes)?;
        Ok(())
    }

    /// Returns a copy of the exact current native bytes.
    pub fn to_bytes(&self) -> SetResult<Vec<u8>> {
        Ok(self.source_bytes.clone())
    }

    /// Replaces the complete decoded source as one transactional edit and
    /// returns an exact inverse. This is separate from the semantic
    /// operations so callers can recover malformed text verbatim.
    pub fn replace_source(&mut self, source: &str) -> SetResult<SetEditResult> {
        let before = self.source_text.clone();
        let mut candidate = self.clone();
        candidate.source_text = source.to_string();
        candidate.refresh_from_text()?;
        let inverse = SetSourcePatch::new(0, candidate.source_text.len(), before);
        *self = candidate;
        Ok(SetEditResult {
            label:   "Replace SET source".to_string(),
            inverse: vec![inverse],
        })
    }

    /// Applies one source range replacement transactionally and returns its
    /// inverse patch. Ranges are byte offsets into [`Self::source_text`].
    pub fn apply_source_patch(&mut self, patch: &SetSourcePatch) -> SetResult<SetSourcePatch> {
        validate_patch(&self.source_text, patch)?;
        let old = self.source_text[patch.start..patch.end].to_string();
        let mut candidate = self.clone();
        candidate
            .source_text
            .replace_range(patch.start..patch.end, &patch.replacement);
        candidate.refresh_from_text()?;
        let inverse_end = patch.start + patch.replacement.len();
        *self = candidate;
        Ok(SetSourcePatch::new(patch.start, inverse_end, old))
    }

    /// Applies several non-overlapping source patches transactionally. Patches
    /// may be supplied in any order and are interpreted against the same
    /// pre-edit source. The returned inverse is a single exact-source
    /// patch, which makes undo insensitive to shifts caused by earlier
    /// replacements.
    pub fn apply_source_patches(&mut self, patches: &[SetSourcePatch]) -> SetResult<SetEditResult> {
        let before = self.source_text.clone();
        let mut ordered = patches.to_vec();
        ordered.sort_by_key(|patch| std::cmp::Reverse(patch.start));
        validate_patches(&self.source_text, &ordered)?;
        let mut candidate = self.clone();
        for patch in &ordered {
            candidate
                .source_text
                .replace_range(patch.start..patch.end, &patch.replacement);
        }
        candidate.refresh_from_text()?;
        let inverse = SetSourcePatch::new(0, candidate.source_text.len(), before);
        *self = candidate;
        Ok(SetEditResult {
            label:   "Apply SET source patches".to_string(),
            inverse: vec![inverse],
        })
    }

    /// Compatibility alias for [`Self::apply_source_patch`].
    pub fn apply_patch(&mut self, patch: &SetSourcePatch) -> SetResult<SetSourcePatch> {
        self.apply_source_patch(patch)
    }

    /// Compatibility alias for text-oriented editor integrations.
    pub fn apply_text_patch(&mut self, patch: &SetSourcePatch) -> SetResult<SetSourcePatch> {
        self.apply_source_patch(patch)
    }

    /// Applies a typed semantic operation while preserving unrelated source.
    pub fn apply_edit(&mut self, edit: SetEdit) -> SetResult<SetEditResult> {
        let before = self.source_text.clone();
        let patches = self.patches_for_edit(&edit)?;
        let mut result = self.apply_source_patches(&patches)?;
        result.label = edit.label().to_string();
        result.inverse = vec![SetSourcePatch::new(0, self.source_text.len(), before)];
        Ok(result)
    }

    /// Replaces or appends a key/value while retaining the authored line's
    /// indentation, spacing, and line ending.
    pub fn set_value(
        &mut self,
        section: &str,
        key: &str,
        value: impl Into<String>,
    ) -> SetResult<SetEditResult> {
        self.apply_edit(SetEdit::SetValue {
            section: section.to_string(),
            key:     key.to_string(),
            value:   value.into(),
        })
    }

    /// Removes the last assignment for a key in a section.
    pub fn remove_value(&mut self, section: &str, key: &str) -> SetResult<SetEditResult> {
        self.apply_edit(SetEdit::RemoveValue {
            section: section.to_string(),
            key:     key.to_string(),
        })
    }

    /// Appends a source-preserving section with deterministic entry order.
    pub fn add_section(
        &mut self,
        name: impl Into<String>,
        entries: Vec<(String, String)>,
    ) -> SetResult<SetEditResult> {
        self.apply_edit(SetEdit::AddSection {
            name: name.into(),
            entries,
        })
    }

    /// Removes the first matching section and its body.
    pub fn remove_section(&mut self, name: impl Into<String>) -> SetResult<SetEditResult> {
        self.apply_edit(SetEdit::RemoveSection {
            name: name.into()
        })
    }

    /// Reindexes tile section identifiers, tile-door identifiers, and group
    /// tile references in one source transaction.
    pub fn reindex_tiles(&mut self, mapping: BTreeMap<u32, u32>) -> SetResult<SetEditResult> {
        self.apply_edit(SetEdit::ReindexTiles {
            mapping,
        })
    }

    /// Reindexes terrain section identifiers in one source transaction.
    pub fn reindex_terrains(&mut self, mapping: BTreeMap<u32, u32>) -> SetResult<SetEditResult> {
        self.apply_edit(SetEdit::ReindexTerrains {
            mapping,
        })
    }

    /// Reindexes crosser section identifiers in one source transaction.
    pub fn reindex_crossers(&mut self, mapping: BTreeMap<u32, u32>) -> SetResult<SetEditResult> {
        self.apply_edit(SetEdit::ReindexCrossers {
            mapping,
        })
    }

    /// Renames all exact value references matching `from`, without
    /// reconstructing the SET source. This is the native source-preserving
    /// primitive used by package-wide asset rename transactions.
    pub fn rename_asset(
        &mut self,
        from: impl Into<String>,
        to: impl Into<String>,
    ) -> SetResult<SetEditResult> {
        self.apply_edit(SetEdit::RenameAsset {
            from: from.into(),
            to:   to.into(),
        })
    }

    /// Renames the authored SET resource name in `[GENERAL]` while retaining
    /// the source line's original formatting and all unrelated data.
    pub fn rename_set(&mut self, new_name: impl Into<String>) -> SetResult<SetEditResult> {
        let new_name = new_name.into();
        if new_name.trim().is_empty() {
            return Err(SetError::msg("SET destination resref is required"));
        }
        self.set_value("GENERAL", "Name", new_name)
    }

    /// Applies a previously returned inverse operation.
    pub fn undo(&mut self, result: &SetEditResult) -> SetResult<SetEditResult> {
        self.apply_source_patches(&result.inverse)
    }

    fn refresh_from_text(&mut self) -> SetResult<()> {
        let parsed = parse_source(&self.source_text);
        let model = typed_from_source(&parsed);
        let diagnostics = diagnose_source(&parsed, &model);
        let bytes = encode_legacy_preserving(self.encoding, &self.source_text)?;
        self.source_bytes = bytes;
        self.lines = parsed.lines;
        self.sections = parsed.sections;
        self.model = model;
        self.diagnostics = diagnostics;
        Ok(())
    }

    fn patches_for_edit(&self, edit: &SetEdit) -> SetResult<Vec<SetSourcePatch>> {
        match edit {
            SetEdit::SetValue {
                section,
                key,
                value,
            } => self.set_value_patches(section, key, value),
            SetEdit::RemoveValue {
                section,
                key,
            } => self.remove_value_patches(section, key),
            SetEdit::AddSection {
                name,
                entries,
            } => self.add_section_patches(name, entries),
            SetEdit::RemoveSection {
                name,
            } => self.remove_section_patches(name),
            SetEdit::ReindexTiles {
                mapping,
            } => self.reindex_patches(mapping, ReindexKind::Tile),
            SetEdit::ReindexTerrains {
                mapping,
            } => self.reindex_patches(mapping, ReindexKind::Terrain),
            SetEdit::ReindexCrossers {
                mapping,
            } => self.reindex_patches(mapping, ReindexKind::Crosser),
            SetEdit::RenameAsset {
                from,
                to,
            } => self.rename_asset_patches(from, to),
            SetEdit::SourcePatches(patches) => Ok(patches.clone()),
        }
    }

    fn rename_asset_patches(&self, from: &str, to: &str) -> SetResult<Vec<SetSourcePatch>> {
        let from = from.trim();
        let to = to.trim();
        if from.is_empty() {
            return Err(SetError::msg("SET asset rename source is required"));
        }
        if to.is_empty() {
            return Err(SetError::msg("SET asset rename destination is required"));
        }
        let from_stem = Path::new(from)
            .extension()
            .and_then(|_| Path::new(from).file_stem())
            .and_then(|value| value.to_str())
            .filter(|value| !value.is_empty());
        let to_stem = Path::new(to)
            .extension()
            .and_then(|_| Path::new(to).file_stem())
            .and_then(|value| value.to_str())
            .unwrap_or(to);
        let patches = self
            .sections
            .iter()
            .flat_map(|section| {
                section.entries.iter().filter_map(|entry| {
                    let authored = value_without_inline_comment(&entry.value).trim();
                    if authored.eq_ignore_ascii_case(from) {
                        Some(SetSourcePatch::new(entry.value_start, entry.value_end, to))
                    } else if from_stem.is_some_and(|stem| authored.eq_ignore_ascii_case(stem)) {
                        // SET model/walkmesh fields conventionally omit the
                        // extension even when the reviewed asset identity
                        // includes it. Preserve that authored convention.
                        Some(SetSourcePatch::new(
                            entry.value_start,
                            entry.value_end,
                            to_stem,
                        ))
                    } else {
                        None
                    }
                })
            })
            .collect::<Vec<_>>();
        if patches.is_empty() {
            return Err(SetError::msg(format!(
                "SET asset reference not found: {from}"
            )));
        }
        Ok(patches)
    }

    fn set_value_patches(
        &self,
        section_name: &str,
        key_name: &str,
        value: &str,
    ) -> SetResult<Vec<SetSourcePatch>> {
        let section = self
            .find_section(section_name)
            .ok_or_else(|| SetError::msg(format!("SET section not found: {section_name}")))?;
        let normalized_key = normalize_key(key_name);
        if let Some(entry) = section
            .entries
            .iter()
            .rev()
            .find(|entry| normalize_key(&entry.key) == normalized_key)
        {
            return Ok(vec![SetSourcePatch::new(
                entry.value_start,
                entry.value_end,
                value,
            )]);
        }

        let ending = self.line_ending().as_str();
        let prefix = if section.byte_end > 0
            && !self.source_text[..section.byte_end].ends_with(['\n', '\r'])
        {
            ending
        } else {
            ""
        };
        let replacement = format!("{prefix}{key_name}={value}{ending}");
        Ok(vec![SetSourcePatch::new(
            section.byte_end,
            section.byte_end,
            replacement,
        )])
    }

    fn remove_value_patches(
        &self,
        section_name: &str,
        key_name: &str,
    ) -> SetResult<Vec<SetSourcePatch>> {
        let section = self
            .find_section(section_name)
            .ok_or_else(|| SetError::msg(format!("SET section not found: {section_name}")))?;
        let normalized_key = normalize_key(key_name);
        let entry = section
            .entries
            .iter()
            .rev()
            .find(|entry| normalize_key(&entry.key) == normalized_key)
            .ok_or_else(|| {
                SetError::msg(format!("SET key not found: {section_name}.{key_name}"))
            })?;
        Ok(vec![SetSourcePatch::new(
            entry.byte_start,
            entry.byte_end,
            "",
        )])
    }

    fn add_section_patches(
        &self,
        name: &str,
        entries: &[(String, String)],
    ) -> SetResult<Vec<SetSourcePatch>> {
        if name.trim().is_empty() || name.contains(['[', ']']) {
            return Err(SetError::msg(
                "SET section name is empty or contains brackets",
            ));
        }
        let ending = self.line_ending().as_str();
        let mut replacement = String::new();
        if !self.source_text.is_empty() && !self.source_text.ends_with(['\n', '\r']) {
            replacement.push_str(ending);
        }
        replacement.push('[');
        replacement.push_str(name);
        replacement.push(']');
        replacement.push_str(ending);
        for (key, value) in entries {
            replacement.push_str(key);
            replacement.push('=');
            replacement.push_str(value);
            replacement.push_str(ending);
        }
        Ok(vec![SetSourcePatch::new(
            self.source_text.len(),
            self.source_text.len(),
            replacement,
        )])
    }

    fn remove_section_patches(&self, name: &str) -> SetResult<Vec<SetSourcePatch>> {
        let section = self
            .find_section(name)
            .ok_or_else(|| SetError::msg(format!("SET section not found: {name}")))?;
        Ok(vec![SetSourcePatch::new(
            section.byte_start,
            section.byte_end,
            "",
        )])
    }

    fn reindex_patches(
        &self,
        mapping: &BTreeMap<u32, u32>,
        kind: ReindexKind,
    ) -> SetResult<Vec<SetSourcePatch>> {
        if mapping.is_empty() {
            return Ok(Vec::new());
        }
        validate_reindex_mapping(self, mapping, kind)?;
        let mut patches = Vec::new();
        for section in &self.sections {
            let upper = section.name.to_ascii_uppercase();
            let prefix = match kind {
                ReindexKind::Tile => "TILE",
                ReindexKind::Terrain => "TERRAIN",
                ReindexKind::Crosser => "CROSSER",
            };
            if let Some((id_start, id_end, replacement_id)) =
                reindexed_id_range(&upper, prefix, mapping)
            {
                let open = self.source_text[section.byte_start..section.byte_end]
                    .find('[')
                    .map(|offset| section.byte_start + offset + 1)
                    .unwrap_or(section.byte_start);
                patches.push(SetSourcePatch::new(
                    open + id_start,
                    open + id_end,
                    replacement_id,
                ));
            }

            if kind == ReindexKind::Tile && is_group_section(&upper) {
                for entry in &section.entries {
                    if !normalize_key(&entry.key).starts_with("tile") {
                        continue;
                    }
                    let Ok(old_id) = entry.value.parse::<u32>() else {
                        continue;
                    };
                    if let Some(new_id) = mapping.get(&old_id) {
                        patches.push(SetSourcePatch::new(
                            entry.value_start,
                            entry.value_end,
                            new_id.to_string(),
                        ));
                    }
                }
            }

            // Terrain and crosser references are usually authored by name,
            // but several toolsets and EE extensions store the catalog index
            // directly.  Rewrite only documented reference keys when their
            // value is an integer.  This keeps unrelated numeric metadata
            // (counts, heights, flags, and coordinates) untouched while
            // preserving the exact source span and authored formatting.
            if matches!(kind, ReindexKind::Terrain | ReindexKind::Crosser) {
                for entry in &section.entries {
                    if !is_index_reference_key(kind, &entry.key) {
                        continue;
                    }
                    let authored = value_without_inline_comment(&entry.value).trim();
                    let Ok(old_id) = authored.parse::<u32>() else {
                        continue;
                    };
                    if let Some(new_id) = mapping.get(&old_id) {
                        patches.push(SetSourcePatch::new(
                            entry.value_start,
                            entry.value_end,
                            new_id.to_string(),
                        ));
                    }
                }
            }
        }
        Ok(patches)
    }

    fn find_section(&self, name: &str) -> Option<&SetSourceSection> {
        let normalized = normalize_section(name);
        self.sections
            .iter()
            .find(|section| normalize_section(&section.name) == normalized)
    }
}

/// Constructor for a minimal, source-valid tileset definition.
///
/// Frontends provide authored choices only; field names, sections, counts,
/// and defaults remain owned by the format crate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetConstructor {
    /// Display identity stored in `[GENERAL]`.
    pub display_name:      String,
    /// Whether the tileset is interior.
    pub interior:          bool,
    /// Whether height transitions are enabled.
    pub height_transition: bool,
    /// Initial terrain name.
    pub terrain:           String,
    /// Initial crosser name.
    pub crosser:           String,
    /// First tile model ResRef.
    pub model:             String,
    /// Explicit first tile walkmesh ResRef.
    pub walkmesh:          String,
}

impl SetConstructor {
    /// Builds the canonical initial SET as a source-aware document.
    pub fn build(self, context: NwnTextContext) -> SetResult<SetDocument> {
        for (label, value) in [
            ("display name", self.display_name.as_str()),
            ("terrain", self.terrain.as_str()),
            ("crosser", self.crosser.as_str()),
            ("model", self.model.as_str()),
            ("walkmesh", self.walkmesh.as_str()),
        ] {
            if value
                .chars()
                .any(|character| matches!(character, '\r' | '\n'))
            {
                return Err(SetError::msg(format!(
                    "initial tileset {label} must not contain a line break"
                )));
            }
        }
        let source = format!(
            concat!(
                "; Created by nwnrs\n",
                "[GENERAL]\nUnlocalizedName={}\nInterior={}\nHasHeightTransition={}\n\n",
                "[GRASS]\nGrass=0\n\n",
                "[TERRAIN TYPES]\nCount=1\n\n[TERRAIN0]\nName={}\n\n",
                "[CROSSER TYPES]\nCount=1\n\n[CROSSER0]\nName={}\n\n",
                "[PRIMARY RULES]\nCount=0\n\n[SECONDARY RULES]\nCount=0\n\n",
                "[TILES]\nCount=1\n\n[TILE0]\nModel={}\nWalkMesh={}\n",
                "TopLeft=0\nTopRight=0\nBottomLeft=0\nBottomRight=0\n\n",
                "[GROUPS]\nCount=0\n"
            ),
            self.display_name,
            u8::from(self.interior),
            u8::from(self.height_transition),
            self.terrain,
            self.crosser,
            self.model,
            self.walkmesh,
        );
        SetDocument::from_text(&source, context)
    }
}

impl SetEdit {
    fn label(&self) -> &'static str {
        match self {
            Self::SetValue {
                ..
            } => "Set SET value",
            Self::RemoveValue {
                ..
            } => "Remove SET value",
            Self::AddSection {
                ..
            } => "Add SET section",
            Self::RemoveSection {
                ..
            } => "Remove SET section",
            Self::ReindexTiles {
                ..
            } => "Reindex SET tiles",
            Self::ReindexTerrains {
                ..
            } => "Reindex SET terrains",
            Self::ReindexCrossers {
                ..
            } => "Reindex SET crossers",
            Self::RenameAsset {
                ..
            } => "Rename SET asset reference",
            Self::SourcePatches(_) => "Apply SET source patches",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReindexKind {
    Tile,
    Terrain,
    Crosser,
}

#[derive(Debug, Clone)]
struct ParsedSource {
    lines:    Vec<SetSourceLine>,
    sections: Vec<SetSourceSection>,
}

fn parse_source(text: &str) -> ParsedSource {
    let lines = split_source_lines(text);
    let mut sections = Vec::<SetSourceSection>::new();
    let mut active: Option<usize> = None;

    for line in &lines {
        if line.kind != SetSourceLineKind::Section {
            continue;
        }
        let section_name = line
            .text
            .trim()
            .strip_prefix('[')
            .and_then(|value| value.strip_suffix(']'))
            .map(str::trim)
            .unwrap_or_default();
        if section_name.is_empty() {
            continue;
        }
        if let Some(section) = active.and_then(|index| sections.get_mut(index)) {
            section.byte_end = line.byte_start;
        }
        let occurrence = sections
            .iter()
            .filter(|section| normalize_section(&section.name) == normalize_section(section_name))
            .count();
        sections.push(SetSourceSection {
            name: section_name.to_string(),
            occurrence,
            line: line.line,
            byte_start: line.byte_start,
            byte_end: text.len(),
            entries: Vec::new(),
        });
        active = Some(sections.len() - 1);
    }

    for line in &lines {
        let Some(section_index) = sections.iter().position(|section| {
            line.byte_start >= section.byte_start && line.byte_start < section.byte_end
        }) else {
            continue;
        };
        if line.kind != SetSourceLineKind::Entry {
            continue;
        }
        let Some(equal_offset) = line.text.find('=') else {
            continue;
        };
        let key_part = &line.text[..equal_offset];
        let value_part = &line.text[equal_offset + 1..];
        let semantic_value_part = value_without_inline_comment(value_part);
        let key = key_part.trim();
        if key.is_empty() {
            continue;
        }
        let key_start_in_line = key_part
            .find(|character: char| !character.is_whitespace())
            .unwrap_or(0);
        let value_start_in_line = equal_offset
            + 1
            + semantic_value_part
                .find(|character: char| !character.is_whitespace())
                .unwrap_or(semantic_value_part.len());
        let value_end_in_line = equal_offset
            + 1
            + semantic_value_part
                .trim_end_matches(char::is_whitespace)
                .len();
        let normalized_key = normalize_key(key);
        let Some(section) = sections.get_mut(section_index) else {
            continue;
        };
        let duplicate = section
            .entries
            .iter()
            .any(|entry| normalize_key(&entry.key) == normalized_key);
        let unknown = !known_key(&section.name, &normalized_key);
        section.entries.push(SetSourceEntry {
            key: key.to_string(),
            value: value_part.trim().to_string(),
            line: line.line,
            byte_start: line.byte_start,
            byte_end: line.byte_end,
            value_start: line.byte_start + value_start_in_line,
            value_end: line.byte_start + value_end_in_line,
            duplicate,
            unknown,
        });
        // `key_start_in_line` intentionally remains available for a future
        // key-spelling patch API.  Keep the calculation here so the source
        // range math documents that key whitespace is never rewritten.
        let _ = key_start_in_line;
    }

    ParsedSource {
        lines,
        sections,
    }
}

fn split_source_lines(text: &str) -> Vec<SetSourceLine> {
    let mut lines = Vec::new();
    let mut offset = 0_usize;
    let mut line_number = 1_usize;
    while offset < text.len() {
        let remaining = &text[offset..];
        let mut content_len = remaining.len();
        let mut ending_len = 0_usize;
        for (index, character) in remaining.char_indices() {
            if character == '\n' {
                content_len = index;
                ending_len = 1;
                break;
            }
            if character == '\r' {
                content_len = index;
                ending_len = if remaining.as_bytes().get(index + 1) == Some(&b'\n') {
                    2
                } else {
                    1
                };
                break;
            }
        }
        let line_end = offset + content_len + ending_len;
        let content = &text[offset..offset + content_len];
        let line_ending = &text[offset + content_len..line_end];
        let trimmed = content.trim();
        let kind = if trimmed.is_empty() {
            SetSourceLineKind::Blank
        } else if trimmed.starts_with(';') || trimmed.starts_with("//") {
            SetSourceLineKind::Comment
        } else if trimmed.starts_with('[') && trimmed.ends_with(']') {
            SetSourceLineKind::Section
        } else if content.find('=').is_some() {
            SetSourceLineKind::Entry
        } else {
            SetSourceLineKind::Malformed
        };
        lines.push(SetSourceLine {
            line: line_number,
            text: content.to_string(),
            line_ending: line_ending.to_string(),
            byte_start: offset,
            byte_end: line_end,
            kind,
        });
        if ending_len == 0 {
            break;
        }
        offset = line_end;
        line_number += 1;
    }
    if text.is_empty() {
        return lines;
    }
    // A trailing newline terminates the final physical line.  It is not an
    // additional empty source line, matching the behavior of `str::lines`.
    lines
}

fn typed_from_source(source: &ParsedSource) -> SetFile {
    let mut set_file = SetFile::default();
    for section in &source.sections {
        let entries = section
            .entries
            .iter()
            .map(|entry| {
                (
                    normalize_key(&entry.key),
                    value_without_inline_comment(&entry.value)
                        .trim()
                        .to_string(),
                )
            })
            .collect::<BTreeMap<_, _>>();
        apply_section(&mut set_file, &section.name, &entries);

        let unknown = section
            .entries
            .iter()
            .filter(|entry| entry.unknown)
            .map(|entry| (entry.key.clone(), entry.value.clone()))
            .collect::<Vec<_>>();
        if !unknown.is_empty() {
            if let Some(count) = entries
                .get("count")
                .and_then(|value| value.parse::<u32>().ok())
            {
                set_file
                    .counts
                    .extensions
                    .insert(section.name.clone(), count);
            }
            set_file.unknown_sections.push(SetUnknownSection {
                name:    section.name.clone(),
                entries: unknown,
            });
        }
    }
    set_file
}

fn detect_line_ending(lines: &[SetSourceLine]) -> SetLineEnding {
    let mut lf = false;
    let mut crlf = false;
    let mut cr = false;
    for line in lines {
        match line.line_ending.as_str() {
            "\n" => lf = true,
            "\r\n" => crlf = true,
            "\r" => cr = true,
            _ => {}
        }
    }
    match (lf, crlf, cr) {
        (false, false, false) => SetLineEnding::None,
        (true, false, false) => SetLineEnding::Lf,
        (false, true, false) => SetLineEnding::CrLf,
        (false, false, true) => SetLineEnding::Cr,
        _ => SetLineEnding::Mixed,
    }
}

fn normalize_key(value: &str) -> String {
    value
        .chars()
        .filter(|character| {
            !character.is_ascii_whitespace() && *character != '_' && *character != '-'
        })
        .flat_map(char::to_lowercase)
        .collect()
}

fn normalize_section(value: &str) -> String {
    value
        .chars()
        .filter(|character| {
            !character.is_ascii_whitespace() && *character != '_' && *character != '-'
        })
        .flat_map(char::to_lowercase)
        .collect()
}

fn value_without_inline_comment(value: &str) -> &str {
    let mut quoted = false;
    let mut previous_whitespace = true;
    for (index, character) in value.char_indices() {
        match character {
            '"' => quoted = !quoted,
            ';' if !quoted && previous_whitespace => return &value[..index],
            '/' if !quoted
                && previous_whitespace
                && value.as_bytes().get(index + 1) == Some(&b'/') =>
            {
                return &value[..index];
            }
            _ => {}
        }
        previous_whitespace = character.is_whitespace();
    }
    value
}

fn is_group_section(section_name: &str) -> bool {
    normalize_section(section_name).starts_with("group")
        && normalize_section(section_name) != "groups"
}

fn is_index_reference_key(kind: ReindexKind, key: &str) -> bool {
    let key = normalize_key(key);
    match kind {
        ReindexKind::Terrain => matches!(
            key.as_str(),
            "topleft"
                | "topright"
                | "bottomleft"
                | "bottomright"
                | "placed"
                | "adjacent"
                | "changed"
                | "terrain"
                | "default"
                | "border"
                | "floor"
        ),
        ReindexKind::Crosser => matches!(
            key.as_str(),
            "top" | "right" | "bottom" | "left" | "placed" | "adjacent" | "changed" | "crosser"
        ),
        ReindexKind::Tile => false,
    }
}

fn known_key(section_name: &str, key: &str) -> bool {
    let section = normalize_section(section_name);
    let known = match section.as_str() {
        "general" => &[
            "name",
            "type",
            "version",
            "interior",
            "hasheighttransition",
            "envmap",
            "transition",
            "selectorheight",
            "displayname",
            "unlocalizedname",
            "border",
            "default",
            "floor",
        ][..],
        "grass" => &[
            "grass",
            "grasstexturename",
            "density",
            "height",
            "ambientred",
            "ambientgreen",
            "ambientblue",
            "diffusered",
            "diffusegreen",
            "diffuseblue",
        ][..],
        "terraintypes" | "crossertypes" | "primaryrules" | "secondaryrules" | "tiles"
        | "groups" => &["count"][..],
        _ if section.starts_with("terrain") || section.starts_with("crosser") => {
            &["name", "strref"][..]
        }
        _ if section.starts_with("primaryrule") || section.starts_with("secondaryrule") => &[
            "placed",
            "placedheight",
            "adjacent",
            "adjacentheight",
            "changed",
            "changedheight",
            "primary",
            "secondary",
            "result",
            "resultheight",
        ][..],
        _ if section.starts_with("tile") && section.contains("door") => {
            &["type", "x", "y", "z", "orientation"][..]
        }
        _ if section.starts_with("tile") => &[
            "model",
            "walkmesh",
            "topleft",
            "topleftheight",
            "topright",
            "toprightheight",
            "bottomleft",
            "bottomleftheight",
            "bottomright",
            "bottomrightheight",
            "top",
            "right",
            "bottom",
            "left",
            "mainlight1",
            "mainlight2",
            "sourcelight1",
            "sourcelight2",
            "animloop1",
            "animloop2",
            "animloop3",
            "doors",
            "sounds",
            "pathnode",
            "orientation",
            "visibilitynode",
            "visibilityorientation",
            "doorvisibilitynode",
            "doorvisibilityorientation",
            "imagemap2d",
        ][..],
        _ if section.starts_with("group") => &["name", "strref", "rows", "columns"][..],
        _ => &[][..],
    };
    known.contains(&key)
        || (section.starts_with("group")
            && key.strip_prefix("tile").is_some_and(|suffix| {
                !suffix.is_empty() && suffix.chars().all(|character| character.is_ascii_digit())
            }))
}

fn validate_patch(text: &str, patch: &SetSourcePatch) -> SetResult<()> {
    if patch.start > patch.end || patch.end > text.len() {
        return Err(SetError::msg(format!(
            "SET source patch range {}..{} is outside source length {}",
            patch.start,
            patch.end,
            text.len()
        )));
    }
    if !text.is_char_boundary(patch.start) || !text.is_char_boundary(patch.end) {
        return Err(SetError::msg(
            "SET source patch range is not on UTF-8 boundaries",
        ));
    }
    Ok(())
}

fn validate_patches(text: &str, patches: &[SetSourcePatch]) -> SetResult<()> {
    for patch in patches {
        validate_patch(text, patch)?;
    }
    for pair in patches.windows(2) {
        if let [left, right] = pair
            && left.start < right.end
        {
            return Err(SetError::msg("overlapping SET source patches"));
        }
    }
    Ok(())
}

fn reindexed_id_range(
    section_name: &str,
    prefix: &str,
    mapping: &BTreeMap<u32, u32>,
) -> Option<(usize, usize, String)> {
    let suffix = section_name.strip_prefix(prefix)?;
    let (id_text, _tail) = suffix
        .split_once("DOOR")
        .map_or((suffix, ""), |(id, tail)| (id, tail));
    let old_id = id_text.parse::<u32>().ok()?;
    let new_id = mapping.get(&old_id)?;
    Some((
        prefix.len(),
        prefix.len() + id_text.len(),
        new_id.to_string(),
    ))
}

fn validate_reindex_mapping(
    document: &SetDocument,
    mapping: &BTreeMap<u32, u32>,
    kind: ReindexKind,
) -> SetResult<()> {
    let mut existing = Vec::new();
    for section in &document.sections {
        let name = normalize_section(&section.name);
        let prefix = match kind {
            ReindexKind::Tile => "tile",
            ReindexKind::Terrain => "terrain",
            ReindexKind::Crosser => "crosser",
        };
        if kind == ReindexKind::Tile && name.contains("door") {
            continue;
        }
        if let Some(id) = name
            .strip_prefix(prefix)
            .and_then(|value| value.parse::<u32>().ok())
        {
            existing.push(id);
        }
    }
    let existing_ids = existing
        .iter()
        .copied()
        .collect::<std::collections::BTreeSet<_>>();
    for old_id in mapping.keys() {
        if !existing_ids.contains(old_id) {
            return Err(SetError::msg(format!(
                "SET reindex source id does not exist: {old_id}"
            )));
        }
    }
    let mut targets = std::collections::BTreeSet::new();
    for target in mapping.values() {
        if !targets.insert(*target) {
            return Err(SetError::msg(format!(
                "SET reindex target id is duplicated: {target}"
            )));
        }
        if existing_ids.contains(target) && !mapping.contains_key(target) {
            return Err(SetError::msg(format!(
                "SET reindex target id collides with an unmapped id: {target}"
            )));
        }
    }
    Ok(())
}

fn diagnose_source(source: &ParsedSource, model: &SetFile) -> Vec<SetDiagnostic> {
    let mut diagnostics = Vec::new();
    for line in &source.lines {
        if line.kind == SetSourceLineKind::Malformed {
            diagnostics.push(SetDiagnostic::warning(
                "SET_MALFORMED_LINE",
                "line is neither a section header nor a key/value assignment",
                None,
                None,
                Some(line.line),
            ));
        }
    }
    for section in &source.sections {
        for entry in &section.entries {
            if entry.duplicate {
                diagnostics.push(SetDiagnostic::warning(
                    "SET_DUPLICATE_KEY",
                    format!(
                        "duplicate key '{}' is preserved; last value projects semantically",
                        entry.key
                    ),
                    Some(section.name.clone()),
                    Some(entry.key.clone()),
                    Some(entry.line),
                ));
            }
            if entry.unknown {
                continue;
            }
            if !known_value(
                &section.name,
                &entry.key,
                value_without_inline_comment(&entry.value).trim(),
            ) {
                diagnostics.push(SetDiagnostic::warning(
                    "SET_MALFORMED_VALUE",
                    format!("value for '{}' is not valid for its typed field", entry.key),
                    Some(section.name.clone()),
                    Some(entry.key.clone()),
                    Some(entry.line),
                ));
            }
        }
    }
    diagnose_counts(source, model, &mut diagnostics);
    diagnose_references(model, &mut diagnostics);
    diagnose_structure(source, model, &mut diagnostics);
    diagnostics
}

fn known_value(section_name: &str, key_name: &str, value: &str) -> bool {
    let section = normalize_section(section_name);
    let key = normalize_key(key_name);
    if key == "name"
        || key == "type"
        || key == "version"
        || key == "envmap"
        || key == "unlocalizedname"
        || key == "border"
        || key == "default"
        || key == "floor"
        || key == "model"
        || key == "walkmesh"
        || key.ends_with("node")
        || key == "imagemap2d"
        || key == "top"
        || key == "right"
        || key == "bottom"
        || key == "left"
        || key == "topleft"
        || key == "topright"
        || key == "bottomleft"
        || key == "bottomright"
        || key == "primary"
        || key == "secondary"
        || key == "placed"
        || key == "adjacent"
        || key == "changed"
        || (section.starts_with("group") && key.starts_with("tile"))
    {
        return true;
    }
    if key == "count"
        || key == "strref"
        || key.ends_with("height")
        || key.ends_with("orientation")
        || key == "transition"
        || key == "selectorheight"
        || key == "displayname"
        || key == "doors"
        || key == "sounds"
        || key == "type"
        || key == "x"
        || key == "y"
        || key == "z"
        || key == "density"
        || key == "ambientred"
        || key == "ambientgreen"
        || key == "ambientblue"
        || key == "diffusered"
        || key == "diffusegreen"
        || key == "diffuseblue"
        || key == "rows"
        || key == "columns"
    {
        return value.parse::<f32>().is_ok() || value.parse::<i32>().is_ok();
    }
    if key == "interior"
        || key == "hasheighttransition"
        || key == "grass"
        || key.starts_with("mainlight")
        || key.starts_with("sourcelight")
        || key.starts_with("animloop")
    {
        return matches!(value, "0" | "1")
            || value.eq_ignore_ascii_case("true")
            || value.eq_ignore_ascii_case("false");
    }
    true
}

fn diagnose_counts(source: &ParsedSource, model: &SetFile, diagnostics: &mut Vec<SetDiagnostic>) {
    let actual = [
        (
            "TERRAIN TYPES",
            model.counts.terrain_types,
            model.terrains.len(),
        ),
        (
            "CROSSER TYPES",
            model.counts.crosser_types,
            model.crossers.len(),
        ),
        (
            "PRIMARY RULES",
            model.counts.primary_rules,
            model.primary_rules.len(),
        ),
        (
            "SECONDARY RULES",
            model.counts.secondary_rules,
            model.secondary_rules.len(),
        ),
        ("TILES", model.counts.tiles, model.tiles.len()),
        ("GROUPS", model.counts.groups, model.groups.len()),
    ];
    for (section_name, declared, actual_count) in actual {
        if let Some(declared) = declared
            && usize::try_from(declared).ok() != Some(actual_count)
        {
            let line = source
                .sections
                .iter()
                .find(|section| normalize_section(&section.name) == normalize_section(section_name))
                .map(|section| section.line);
            diagnostics.push(SetDiagnostic::warning(
                "SET_COUNT_MISMATCH",
                format!("declared count {declared} does not match {actual_count} authored entries"),
                Some(section_name.to_string()),
                Some("Count".to_string()),
                line,
            ));
        }
    }
}

fn diagnose_references(model: &SetFile, diagnostics: &mut Vec<SetDiagnostic>) {
    let terrain_names = model
        .terrains
        .values()
        .filter_map(|terrain| terrain.name.as_deref())
        .map(str::to_ascii_lowercase)
        .collect::<std::collections::BTreeSet<_>>();
    let crosser_names = model
        .crossers
        .values()
        .filter_map(|crosser| crosser.name.as_deref())
        .map(str::to_ascii_lowercase)
        .collect::<std::collections::BTreeSet<_>>();
    for tile in model.tiles.values() {
        for (label, value) in [
            ("TopLeft", tile.top_left.terrain.as_deref()),
            ("TopRight", tile.top_right.terrain.as_deref()),
            ("BottomLeft", tile.bottom_left.terrain.as_deref()),
            ("BottomRight", tile.bottom_right.terrain.as_deref()),
        ] {
            if let Some(value) = value {
                let lower = value.to_ascii_lowercase();
                if !terrain_names.is_empty() && !terrain_names.contains(&lower) {
                    diagnostics.push(SetDiagnostic::warning(
                        "SET_INVALID_TERRAIN_REFERENCE",
                        format!("tile {} references unknown terrain '{value}'", tile.id),
                        Some(format!("TILE{}", tile.id)),
                        Some(label.to_string()),
                        None,
                    ));
                }
            }
        }
        for (label, value) in [
            ("Top", tile.edge_crossers.top.as_deref()),
            ("Right", tile.edge_crossers.right.as_deref()),
            ("Bottom", tile.edge_crossers.bottom.as_deref()),
            ("Left", tile.edge_crossers.left.as_deref()),
        ] {
            if let Some(value) = value {
                let lower = value.to_ascii_lowercase();
                if !crosser_names.is_empty() && !crosser_names.contains(&lower) {
                    diagnostics.push(SetDiagnostic::warning(
                        "SET_INVALID_CROSSER_REFERENCE",
                        format!("tile {} references unknown crosser '{value}'", tile.id),
                        Some(format!("TILE{}", tile.id)),
                        Some(label.to_string()),
                        None,
                    ));
                }
            }
        }
    }

    let mut check_rule = |section_name: &str,
                          rule_id: u32,
                          placed: Option<&str>,
                          adjacent: Option<&str>,
                          changed: Option<&str>| {
        for (label, value) in [
            ("Placed", placed),
            ("Adjacent", adjacent),
            ("Changed", changed),
        ] {
            if let Some(value) = value {
                let lower = value.to_ascii_lowercase();
                if !terrain_names.is_empty()
                    && !terrain_names.contains(&lower)
                    && !crosser_names.contains(&lower)
                {
                    diagnostics.push(SetDiagnostic::warning(
                        "SET_INVALID_RULE_REFERENCE",
                        format!("rule {rule_id} references unknown terrain/crosser '{value}'"),
                        Some(format!("{section_name}{rule_id}")),
                        Some(label.to_string()),
                        None,
                    ));
                }
            }
        }
    };
    for rule in model.primary_rules.values() {
        check_rule(
            "PRIMARY RULE",
            rule.id,
            rule.placed.as_deref(),
            rule.adjacent.as_deref(),
            rule.changed.as_deref(),
        );
    }
    for rule in model.secondary_rules.values() {
        check_rule(
            "SECONDARY RULE",
            rule.id,
            rule.placed.as_deref(),
            rule.adjacent.as_deref(),
            rule.changed.as_deref(),
        );
    }
}

fn diagnose_structure(
    source: &ParsedSource,
    model: &SetFile,
    diagnostics: &mut Vec<SetDiagnostic>,
) {
    let mut section_counts = BTreeMap::<String, usize>::new();
    for section in &source.sections {
        *section_counts
            .entry(normalize_section(&section.name))
            .or_default() += 1;
    }
    for (name, count) in section_counts {
        if count > 1 && is_indexed_schema_section(&name) {
            diagnostics.push(SetDiagnostic::warning(
                "SET_DUPLICATE_SECTION",
                format!("section '{name}' occurs {count} times; the last typed value wins"),
                Some(name),
                None,
                None,
            ));
        }
    }

    for (label, declared, ids) in [
        (
            "TERRAIN",
            model.counts.terrain_types,
            model.terrains.keys().copied().collect::<Vec<_>>(),
        ),
        (
            "CROSSER",
            model.counts.crosser_types,
            model.crossers.keys().copied().collect::<Vec<_>>(),
        ),
        (
            "PRIMARY RULE",
            model.counts.primary_rules,
            model.primary_rules.keys().copied().collect::<Vec<_>>(),
        ),
        (
            "SECONDARY RULE",
            model.counts.secondary_rules,
            model.secondary_rules.keys().copied().collect::<Vec<_>>(),
        ),
        (
            "TILE",
            model.counts.tiles,
            model.tiles.keys().copied().collect::<Vec<_>>(),
        ),
        (
            "GROUP",
            model.counts.groups,
            model.groups.keys().copied().collect::<Vec<_>>(),
        ),
    ] {
        let Some(declared) = declared else {
            continue;
        };
        for expected in 0..declared {
            if !ids.contains(&expected) {
                diagnostics.push(SetDiagnostic::warning(
                    "SET_MISSING_INDEX",
                    format!("declared {label} index {expected} is missing"),
                    Some(format!("{label}S")),
                    None,
                    None,
                ));
            }
        }
    }

    for tile in model.tiles.values() {
        let door_count = model
            .tile_doors
            .keys()
            .filter(|(tile_id, _)| *tile_id == tile.id)
            .count();
        if let Some(declared) = tile.doors
            && usize::try_from(declared).ok() != Some(door_count)
        {
            diagnostics.push(SetDiagnostic::warning(
                "SET_TILE_DOOR_COUNT_MISMATCH",
                format!(
                    "tile {} declares {declared} doors but has {door_count} door sections",
                    tile.id
                ),
                Some(format!("TILE{}", tile.id)),
                Some("Doors".to_string()),
                None,
            ));
        }
    }

    for group in model.groups.values() {
        if let (Some(rows), Some(columns)) = (group.rows, group.columns) {
            let expected = rows.checked_mul(columns);
            if expected != Some(u32::try_from(group.tiles.len()).unwrap_or(u32::MAX)) {
                diagnostics.push(SetDiagnostic::warning(
                    "SET_GROUP_DIMENSIONS_MISMATCH",
                    format!(
                        "group {} declares {rows}x{columns} cells but has {} tile entries",
                        group.id,
                        group.tiles.len()
                    ),
                    Some(format!("GROUP{}", group.id)),
                    None,
                    None,
                ));
            }
        }
        for (cell, tile_id) in &group.tiles {
            if let Some(tile_id) = tile_id
                && !model.tiles.contains_key(tile_id)
            {
                diagnostics.push(SetDiagnostic::warning(
                    "SET_INVALID_GROUP_TILE",
                    format!(
                        "group {} cell {cell} references missing tile {tile_id}",
                        group.id
                    ),
                    Some(format!("GROUP{}", group.id)),
                    Some(format!("Tile{cell}")),
                    None,
                ));
            }
        }
    }
}

fn is_indexed_schema_section(section: &str) -> bool {
    [
        "terrain",
        "crosser",
        "group",
        "primaryrule",
        "secondaryrule",
        "tile",
    ]
    .iter()
    .any(|prefix| {
        section
            .strip_prefix(prefix)
            .is_some_and(|suffix| !suffix.is_empty() && suffix.chars().all(|c| c.is_ascii_digit()))
    })
}

/// Parses a `SET` file from text.
///
/// # Errors
///
/// Returns [`SetError`] if the text contains no tile definitions.
pub fn parse_set(text: &str) -> SetResult<SetFile> {
    let source = parse_source(text);
    let mut builder = typed_from_source(&source);
    // The original canonical parser did not expose zero-valued count
    // sections.  Keep that legacy projection so reparsing `build_set_text`
    // remains equal to older `SetFile` values; `SetDocument` retains all
    // declared counts, including zero, for diagnostics and editing.
    suppress_zero_counts(&mut builder);

    if builder.tiles.is_empty() {
        return Err(SetError::msg(
            "tileset file contained no tile definitions".to_string(),
        ));
    }

    Ok(builder)
}

fn suppress_zero_counts(set_file: &mut SetFile) {
    let counts = &mut set_file.counts;
    for count in [
        &mut counts.terrain_types,
        &mut counts.crosser_types,
        &mut counts.primary_rules,
        &mut counts.secondary_rules,
        &mut counts.tiles,
        &mut counts.groups,
    ] {
        if *count == Some(0) {
            *count = None;
        }
    }
}

/// Builds deterministic `SET` text from a typed [`SetFile`].
///
/// The serializer emits the modeled section structure explicitly: general and
/// grass blocks first, followed by synthesized catalog count sections and then
/// the indexed terrain, crosser, rule, tile, tile-door, and group sections in
/// ascending key order.
///
/// # Errors
///
/// Returns [`SetError`] if the file contains no tile definitions.
pub fn build_set_text(set_file: &SetFile) -> SetResult<String> {
    if set_file.tiles.is_empty() {
        return Err(SetError::msg(
            "cannot build SET payload without at least one tile definition",
        ));
    }

    let mut text = String::new();
    write_general(&mut text, &set_file.general);
    if let Some(grass) = &set_file.grass {
        push_blank_line(&mut text);
        write_grass(&mut text, grass);
    }

    push_blank_line(&mut text);
    write_count_section(&mut text, "TERRAIN TYPES", set_file.terrains.len());
    for (id, terrain) in &set_file.terrains {
        push_blank_line(&mut text);
        write_named_type_section(&mut text, &format!("TERRAIN{id}"), terrain);
    }

    push_blank_line(&mut text);
    write_count_section(&mut text, "CROSSER TYPES", set_file.crossers.len());
    for (id, crosser) in &set_file.crossers {
        push_blank_line(&mut text);
        write_named_type_section(&mut text, &format!("CROSSER{id}"), crosser);
    }

    push_blank_line(&mut text);
    write_count_section(&mut text, "PRIMARY RULES", set_file.primary_rules.len());
    for (id, rule) in &set_file.primary_rules {
        push_blank_line(&mut text);
        write_primary_rule_section(&mut text, &format!("PRIMARY RULE{id}"), rule);
    }

    if !set_file.secondary_rules.is_empty() || set_file.counts.secondary_rules.is_some() {
        push_blank_line(&mut text);
        write_count_section(&mut text, "SECONDARY RULES", set_file.secondary_rules.len());
        for (id, rule) in &set_file.secondary_rules {
            push_blank_line(&mut text);
            write_secondary_rule_section(&mut text, &format!("SECONDARY RULE{id}"), rule);
        }
    }

    push_blank_line(&mut text);
    write_count_section(&mut text, "TILES", set_file.tiles.len());
    for (id, tile) in &set_file.tiles {
        push_blank_line(&mut text);
        write_tile_section(&mut text, &format!("TILE{id}"), tile);
    }

    for ((tile_id, door_id), door) in &set_file.tile_doors {
        push_blank_line(&mut text);
        write_tile_door_section(&mut text, &format!("TILE{tile_id}DOOR{door_id}"), door);
    }

    push_blank_line(&mut text);
    write_count_section(&mut text, "GROUPS", set_file.groups.len());
    for (id, group) in &set_file.groups {
        push_blank_line(&mut text);
        write_group_section(&mut text, &format!("GROUP{id}"), group);
    }

    Ok(text)
}

/// Writes deterministic `SET` text to `writer`.
///
/// # Errors
///
/// Returns [`SetError`] if the file contains no tile definitions or the write
/// fails.
///
/// # Examples
///
/// ```rust,no_run
/// let set_file = nwtypes::set::SetFile::default();
/// let mut writer = Vec::new();
/// nwtypes::set::write_set(
///     &mut writer,
///     &set_file,
///     nwtypes::encoding::NwnTextContext::english(),
/// )?;
/// # Ok::<(), nwtypes::set::SetError>(())
/// ```
pub fn write_set<W: Write>(
    writer: &mut W,
    set_file: &SetFile,
    context: NwnTextContext,
) -> SetResult<()> {
    let text = build_set_text(set_file)?;
    writer.write_all(&encode_legacy_preserving(context.encoding(), &text)?)?;
    Ok(())
}

/// Writes the exact current bytes of a source-preserving SET document.
pub fn write_set_document<W: Write>(writer: &mut W, document: &SetDocument) -> SetResult<()> {
    document.write(writer)
}

fn apply_section(set_file: &mut SetFile, section_name: &str, entries: &BTreeMap<String, String>) {
    let section_upper = section_name.to_ascii_uppercase();

    match section_upper.as_str() {
        "GENERAL" => set_file.general = parse_general(entries),
        "GRASS" => set_file.grass = Some(parse_grass(entries)),
        "TERRAIN TYPES" => set_file.counts.terrain_types = read_u32(entries, "count"),
        "CROSSER TYPES" => set_file.counts.crosser_types = read_u32(entries, "count"),
        "PRIMARY RULES" => set_file.counts.primary_rules = read_u32(entries, "count"),
        "SECONDARY RULES" => set_file.counts.secondary_rules = read_u32(entries, "count"),
        "TILES" => set_file.counts.tiles = read_u32(entries, "count"),
        "GROUPS" => set_file.counts.groups = read_u32(entries, "count"),
        _ => {
            if let Some(index) = parse_indexed_section(&section_upper, "TERRAIN") {
                set_file
                    .terrains
                    .insert(index, parse_named_type(index, entries));
            } else if let Some(index) = parse_indexed_section(&section_upper, "CROSSER") {
                set_file
                    .crossers
                    .insert(index, parse_named_type(index, entries));
            } else if let Some(index) = parse_indexed_section(&section_upper, "GROUP") {
                set_file.groups.insert(index, parse_group(index, entries));
            } else if let Some(index) = parse_indexed_section(&section_upper, "PRIMARY RULE") {
                set_file
                    .primary_rules
                    .insert(index, parse_primary_rule(index, entries));
            } else if let Some(index) = parse_indexed_section(&section_upper, "SECONDARY RULE") {
                set_file
                    .secondary_rules
                    .insert(index, parse_secondary_rule(index, entries));
            } else if let Some((tile_id, door_id)) = parse_tile_door_section(&section_upper) {
                set_file.tile_doors.insert(
                    (tile_id, door_id),
                    parse_tile_door(tile_id, door_id, entries),
                );
            } else if let Some(index) = parse_indexed_section(&section_upper, "TILE") {
                set_file.tiles.insert(index, parse_tile(index, entries));
            }
        }
    }
}

fn parse_general(entries: &BTreeMap<String, String>) -> SetGeneral {
    SetGeneral {
        name:                  read_text(entries, "name"),
        file_type:             read_text(entries, "type"),
        version:               read_text(entries, "version"),
        interior:              read_bool(entries, "interior"),
        has_height_transition: read_bool(entries, "hasheighttransition"),
        env_map:               read_text(entries, "envmap"),
        transition:            read_i32(entries, "transition"),
        selector_height:       read_i32(entries, "selectorheight"),
        display_name:          read_i32(entries, "displayname"),
        unlocalized_name:      read_text(entries, "unlocalizedname"),
        border:                read_text(entries, "border"),
        default_terrain:       read_text(entries, "default"),
        floor:                 read_text(entries, "floor"),
    }
}

fn parse_grass(entries: &BTreeMap<String, String>) -> SetGrass {
    SetGrass {
        grass:        read_bool(entries, "grass"),
        texture_name: read_text(entries, "grasstexturename"),
        density:      read_f32(entries, "density"),
        height:       read_f32(entries, "height"),
        ambient:      parse_rgb(entries, "ambientred", "ambientgreen", "ambientblue"),
        diffuse:      parse_rgb(entries, "diffusered", "diffusegreen", "diffuseblue"),
    }
}

fn parse_named_type(id: u32, entries: &BTreeMap<String, String>) -> SetNamedType {
    SetNamedType {
        id,
        name: read_text(entries, "name"),
        str_ref: read_i32(entries, "strref"),
    }
}

fn parse_group(id: u32, entries: &BTreeMap<String, String>) -> SetGroup {
    let mut tiles = BTreeMap::new();
    for (key, value) in entries {
        if let Some(index) = key
            .strip_prefix("tile")
            .and_then(|suffix| suffix.parse::<u32>().ok())
        {
            tiles.insert(
                index,
                value
                    .parse::<i32>()
                    .ok()
                    .and_then(|raw| u32::try_from(raw).ok()),
            );
        }
    }

    SetGroup {
        id,
        name: read_text(entries, "name"),
        str_ref: read_i32(entries, "strref"),
        rows: read_u32(entries, "rows"),
        columns: read_u32(entries, "columns"),
        tiles,
    }
}

fn parse_primary_rule(id: u32, entries: &BTreeMap<String, String>) -> SetPrimaryRule {
    SetPrimaryRule {
        id,
        placed: read_text(entries, "placed"),
        placed_height: read_i32(entries, "placedheight"),
        adjacent: read_text(entries, "adjacent"),
        adjacent_height: read_i32(entries, "adjacentheight"),
        changed: read_text(entries, "changed"),
        changed_height: read_i32(entries, "changedheight"),
    }
}

fn parse_secondary_rule(id: u32, entries: &BTreeMap<String, String>) -> SetSecondaryRule {
    SetSecondaryRule {
        id,
        placed: read_text(entries, "placed"),
        placed_height: read_i32(entries, "placedheight"),
        adjacent: read_text(entries, "adjacent"),
        adjacent_height: read_i32(entries, "adjacentheight"),
        changed: read_text(entries, "changed").or_else(|| read_text(entries, "result")),
        changed_height: read_i32(entries, "changedheight")
            .or_else(|| read_i32(entries, "resultheight")),
        primary: read_text(entries, "primary"),
        secondary: read_text(entries, "secondary"),
    }
}

fn parse_tile(id: u32, entries: &BTreeMap<String, String>) -> SetTile {
    SetTile {
        id,
        model: read_text(entries, "model"),
        walkmesh: read_text(entries, "walkmesh"),
        top_left: parse_tile_corner(entries, "topleft", "topleftheight"),
        top_right: parse_tile_corner(entries, "topright", "toprightheight"),
        bottom_left: parse_tile_corner(entries, "bottomleft", "bottomleftheight"),
        bottom_right: parse_tile_corner(entries, "bottomright", "bottomrightheight"),
        edge_crossers: SetTileEdges {
            top:    read_text(entries, "top"),
            right:  read_text(entries, "right"),
            bottom: read_text(entries, "bottom"),
            left:   read_text(entries, "left"),
        },
        main_light_1: read_bool(entries, "mainlight1"),
        main_light_2: read_bool(entries, "mainlight2"),
        source_light_1: read_bool(entries, "sourcelight1"),
        source_light_2: read_bool(entries, "sourcelight2"),
        anim_loop_1: read_bool(entries, "animloop1"),
        anim_loop_2: read_bool(entries, "animloop2"),
        anim_loop_3: read_bool(entries, "animloop3"),
        doors: read_u32(entries, "doors"),
        sounds: read_u32(entries, "sounds"),
        path_node: read_text(entries, "pathnode"),
        orientation: read_i32(entries, "orientation"),
        visibility_node: read_text(entries, "visibilitynode"),
        visibility_orientation: read_i32(entries, "visibilityorientation"),
        door_visibility_node: read_text(entries, "doorvisibilitynode"),
        door_visibility_orientation: read_i32(entries, "doorvisibilityorientation"),
        image_map_2d: read_text(entries, "imagemap2d"),
    }
}

fn parse_tile_door(tile_id: u32, door_id: u32, entries: &BTreeMap<String, String>) -> SetTileDoor {
    SetTileDoor {
        tile_id,
        door_id,
        door_type: read_i32(entries, "type"),
        x: read_f32(entries, "x"),
        y: read_f32(entries, "y"),
        z: read_f32(entries, "z"),
        orientation: read_i32(entries, "orientation"),
    }
}

fn parse_tile_corner(
    entries: &BTreeMap<String, String>,
    terrain_key: &str,
    height_key: &str,
) -> SetTileCorner {
    SetTileCorner {
        terrain: read_text(entries, terrain_key)
            .filter(|value| !value.eq_ignore_ascii_case("invalid")),
        height:  read_i32(entries, height_key),
    }
}

fn parse_rgb(
    entries: &BTreeMap<String, String>,
    red_key: &str,
    green_key: &str,
    blue_key: &str,
) -> Option<[f32; 3]> {
    Some([
        read_f32(entries, red_key)?,
        read_f32(entries, green_key)?,
        read_f32(entries, blue_key)?,
    ])
}

fn parse_indexed_section(section_name: &str, prefix: &str) -> Option<u32> {
    let suffix = section_name.strip_prefix(prefix)?;
    if suffix.is_empty() {
        return None;
    }
    suffix.parse::<u32>().ok()
}

fn parse_tile_door_section(section_name: &str) -> Option<(u32, u32)> {
    let (tile_part, door_part) = section_name.split_once("DOOR")?;
    let tile_id = tile_part.strip_prefix("TILE")?.parse::<u32>().ok()?;
    let door_id = door_part.parse::<u32>().ok()?;
    Some((tile_id, door_id))
}

fn read_text(entries: &BTreeMap<String, String>, key: &str) -> Option<String> {
    let value = entries.get(key)?.trim().trim_matches('"');
    if value.is_empty() || value == "****" {
        return None;
    }
    Some(value.to_string())
}

fn read_bool(entries: &BTreeMap<String, String>, key: &str) -> Option<bool> {
    let value = entries.get(key)?.trim();
    match value {
        "1" => Some(true),
        "0" => Some(false),
        _ if value.eq_ignore_ascii_case("true") => Some(true),
        _ if value.eq_ignore_ascii_case("false") => Some(false),
        _ => None,
    }
}

fn read_u32(entries: &BTreeMap<String, String>, key: &str) -> Option<u32> {
    entries.get(key)?.trim().parse::<u32>().ok()
}

fn read_i32(entries: &BTreeMap<String, String>, key: &str) -> Option<i32> {
    entries.get(key)?.trim().parse::<i32>().ok()
}

fn read_f32(entries: &BTreeMap<String, String>, key: &str) -> Option<f32> {
    entries.get(key)?.trim().parse::<f32>().ok()
}

fn push_blank_line(text: &mut String) {
    if !text.is_empty() && !text.ends_with("\n\n") {
        text.push('\n');
    }
}

fn write_section_header(text: &mut String, name: &str) {
    text.push('[');
    text.push_str(name);
    text.push_str("]\n");
}

fn write_string_value(text: &mut String, key: &str, value: Option<&String>) {
    if let Some(value) = value {
        text.push_str(key);
        text.push('=');
        text.push_str(value);
        text.push('\n');
    }
}

fn write_bool_value(text: &mut String, key: &str, value: Option<bool>) {
    if let Some(value) = value {
        text.push_str(key);
        text.push('=');
        text.push_str(if value { "1" } else { "0" });
        text.push('\n');
    }
}

fn write_u32_value(text: &mut String, key: &str, value: Option<u32>) {
    if let Some(value) = value {
        text.push_str(key);
        text.push('=');
        text.push_str(&value.to_string());
        text.push('\n');
    }
}

fn write_i32_value(text: &mut String, key: &str, value: Option<i32>) {
    if let Some(value) = value {
        text.push_str(key);
        text.push('=');
        text.push_str(&value.to_string());
        text.push('\n');
    }
}

fn write_f32_value(text: &mut String, key: &str, value: Option<f32>) {
    if let Some(value) = value {
        text.push_str(key);
        text.push('=');
        text.push_str(&value.to_string());
        text.push('\n');
    }
}

fn write_count_section(text: &mut String, name: &str, count: usize) {
    write_section_header(text, name);
    text.push_str("Count=");
    text.push_str(&count.to_string());
    text.push('\n');
}

fn write_general(text: &mut String, general: &SetGeneral) {
    write_section_header(text, "GENERAL");
    write_string_value(text, "Name", general.name.as_ref());
    write_string_value(text, "Type", general.file_type.as_ref());
    write_string_value(text, "Version", general.version.as_ref());
    write_bool_value(text, "Interior", general.interior);
    write_bool_value(text, "HasHeightTransition", general.has_height_transition);
    write_string_value(text, "EnvMap", general.env_map.as_ref());
    write_i32_value(text, "Transition", general.transition);
    write_i32_value(text, "SelectorHeight", general.selector_height);
    write_i32_value(text, "DisplayName", general.display_name);
    write_string_value(text, "UnlocalizedName", general.unlocalized_name.as_ref());
    write_string_value(text, "Border", general.border.as_ref());
    write_string_value(text, "Default", general.default_terrain.as_ref());
    write_string_value(text, "Floor", general.floor.as_ref());
}

fn write_grass(text: &mut String, grass: &SetGrass) {
    write_section_header(text, "GRASS");
    write_bool_value(text, "Grass", grass.grass);
    write_string_value(text, "GrassTextureName", grass.texture_name.as_ref());
    write_f32_value(text, "Density", grass.density);
    write_f32_value(text, "Height", grass.height);
    if let Some([red, green, blue]) = grass.ambient {
        write_f32_value(text, "AmbientRed", Some(red));
        write_f32_value(text, "AmbientGreen", Some(green));
        write_f32_value(text, "AmbientBlue", Some(blue));
    }
    if let Some([red, green, blue]) = grass.diffuse {
        write_f32_value(text, "DiffuseRed", Some(red));
        write_f32_value(text, "DiffuseGreen", Some(green));
        write_f32_value(text, "DiffuseBlue", Some(blue));
    }
}

fn write_named_type_section(text: &mut String, section_name: &str, named_type: &SetNamedType) {
    write_section_header(text, section_name);
    write_string_value(text, "Name", named_type.name.as_ref());
    write_i32_value(text, "StrRef", named_type.str_ref);
}

fn write_primary_rule_section(
    text: &mut String,
    section_name: &str,
    primary_rule: &SetPrimaryRule,
) {
    write_section_header(text, section_name);
    write_string_value(text, "Placed", primary_rule.placed.as_ref());
    write_i32_value(text, "PlacedHeight", primary_rule.placed_height);
    write_string_value(text, "Adjacent", primary_rule.adjacent.as_ref());
    write_i32_value(text, "AdjacentHeight", primary_rule.adjacent_height);
    write_string_value(text, "Changed", primary_rule.changed.as_ref());
    write_i32_value(text, "ChangedHeight", primary_rule.changed_height);
}

fn write_secondary_rule_section(
    text: &mut String,
    section_name: &str,
    secondary_rule: &SetSecondaryRule,
) {
    write_section_header(text, section_name);
    write_string_value(text, "Placed", secondary_rule.placed.as_ref());
    write_i32_value(text, "PlacedHeight", secondary_rule.placed_height);
    write_string_value(text, "Adjacent", secondary_rule.adjacent.as_ref());
    write_i32_value(text, "AdjacentHeight", secondary_rule.adjacent_height);
    if let Some(changed) = secondary_rule.changed.as_ref() {
        write_string_value(text, "Changed", Some(changed));
    }
    write_i32_value(text, "ChangedHeight", secondary_rule.changed_height);
    write_string_value(text, "Primary", secondary_rule.primary.as_ref());
    write_string_value(text, "Secondary", secondary_rule.secondary.as_ref());
}

fn write_tile_section(text: &mut String, section_name: &str, tile: &SetTile) {
    write_section_header(text, section_name);
    write_string_value(text, "Model", tile.model.as_ref());
    write_string_value(text, "WalkMesh", tile.walkmesh.as_ref());
    write_string_value(text, "TopLeft", tile.top_left.terrain.as_ref());
    write_i32_value(text, "TopLeftHeight", tile.top_left.height);
    write_string_value(text, "TopRight", tile.top_right.terrain.as_ref());
    write_i32_value(text, "TopRightHeight", tile.top_right.height);
    write_string_value(text, "BottomLeft", tile.bottom_left.terrain.as_ref());
    write_i32_value(text, "BottomLeftHeight", tile.bottom_left.height);
    write_string_value(text, "BottomRight", tile.bottom_right.terrain.as_ref());
    write_i32_value(text, "BottomRightHeight", tile.bottom_right.height);
    write_string_value(text, "Top", tile.edge_crossers.top.as_ref());
    write_string_value(text, "Right", tile.edge_crossers.right.as_ref());
    write_string_value(text, "Bottom", tile.edge_crossers.bottom.as_ref());
    write_string_value(text, "Left", tile.edge_crossers.left.as_ref());
    write_bool_value(text, "MainLight1", tile.main_light_1);
    write_bool_value(text, "MainLight2", tile.main_light_2);
    write_bool_value(text, "SourceLight1", tile.source_light_1);
    write_bool_value(text, "SourceLight2", tile.source_light_2);
    write_bool_value(text, "AnimLoop1", tile.anim_loop_1);
    write_bool_value(text, "AnimLoop2", tile.anim_loop_2);
    write_bool_value(text, "AnimLoop3", tile.anim_loop_3);
    write_u32_value(text, "Doors", tile.doors);
    write_u32_value(text, "Sounds", tile.sounds);
    write_string_value(text, "PathNode", tile.path_node.as_ref());
    write_i32_value(text, "Orientation", tile.orientation);
    write_string_value(text, "VisibilityNode", tile.visibility_node.as_ref());
    write_i32_value(text, "VisibilityOrientation", tile.visibility_orientation);
    write_string_value(
        text,
        "DoorVisibilityNode",
        tile.door_visibility_node.as_ref(),
    );
    write_i32_value(
        text,
        "DoorVisibilityOrientation",
        tile.door_visibility_orientation,
    );
    write_string_value(text, "ImageMap2D", tile.image_map_2d.as_ref());
}

fn write_tile_door_section(text: &mut String, section_name: &str, tile_door: &SetTileDoor) {
    write_section_header(text, section_name);
    write_i32_value(text, "Type", tile_door.door_type);
    write_f32_value(text, "X", tile_door.x);
    write_f32_value(text, "Y", tile_door.y);
    write_f32_value(text, "Z", tile_door.z);
    write_i32_value(text, "Orientation", tile_door.orientation);
}

fn write_group_section(text: &mut String, section_name: &str, group: &SetGroup) {
    write_section_header(text, section_name);
    write_string_value(text, "Name", group.name.as_ref());
    write_i32_value(text, "StrRef", group.str_ref);
    write_u32_value(text, "Rows", group.rows);
    write_u32_value(text, "Columns", group.columns);
    for (index, tile_id) in &group.tiles {
        text.push_str("Tile");
        text.push_str(&index.to_string());
        text.push('=');
        match tile_id {
            Some(tile_id) => text.push_str(&tile_id.to_string()),
            None => text.push_str("-1"),
        }
        text.push('\n');
    }
}

/// Common imports for this module.
pub mod prelude {
    pub use crate::set::{
        SET_RES_TYPE, SetConstructor, SetCounts, SetDiagnostic, SetDiagnosticSeverity, SetDocument,
        SetEdit, SetEditResult, SetError, SetFile, SetGeneral, SetGrass, SetGroup, SetLineEnding,
        SetNamedType, SetPatch, SetPrimaryRule, SetResult, SetSecondaryRule, SetSourceEncoding,
        SetSourceEntry, SetSourceLine, SetSourceLineKind, SetSourcePatch, SetSourceSection,
        SetTile, SetTileCorner, SetTileDoor, SetTileEdges, SetUnknownSection, build_set_text,
        parse_set, read_set, read_set_document, write_set, write_set_document,
    };
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, fs, path::PathBuf};

    use super::{
        SetConstructor, SetDocument, SetFile, SetSourceLineKind, SetSourcePatch, build_set_text,
        parse_set, write_set,
    };
    use crate::encoding::{LegacyEncoding, NwnTextContext};

    #[test]
    fn parses_minimal_tileset() {
        let parsed = parse_set(
            r#"
                [GENERAL]
                Name=TST01
                Type=SET
                Version=V1.0
                Interior=0

                [TERRAIN TYPES]
                Count=1

                [TERRAIN0]
                Name=Grass
                StrRef=42

                [TILES]
                Count=1

                [TILE0]
                Model=tst01_a01_01
                WalkMesh=msb01
                TopLeft=Grass
                TopLeftHeight=0
                TopRight=Grass
                TopRightHeight=0
                BottomLeft=Grass
                BottomLeftHeight=0
                BottomRight=Grass
                BottomRightHeight=0
                PathNode=A
                Orientation=90
            "#,
        )
        .unwrap_or_else(|error| panic!("parse set: {error}"));

        assert_eq!(parsed.general.name.as_deref(), Some("TST01"));
        assert_eq!(
            parsed
                .terrains
                .get(&0)
                .and_then(|terrain| terrain.name.as_deref()),
            Some("Grass")
        );
        assert_eq!(
            parsed.tiles.get(&0).and_then(|tile| tile.model.as_deref()),
            Some("tst01_a01_01")
        );
        assert_eq!(
            parsed.tiles.get(&0).and_then(|tile| tile.orientation),
            Some(90)
        );
    }

    #[test]
    fn parses_workspace_set_samples() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../set");
        if !root.is_dir() {
            return;
        }
        let entries = fs::read_dir(&root).unwrap_or_else(|error| {
            panic!("read set sample dir {}: {error}", root.display());
        });

        let mut parsed_files = 0_usize;
        for entry in entries {
            let entry = entry.unwrap_or_else(|error| panic!("read dir entry: {error}"));
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("set") {
                continue;
            }

            let parsed =
                SetFile::from_file(&path, NwnTextContext::english()).unwrap_or_else(|error| {
                    panic!("parse {}: {error}", path.display());
                });
            assert!(
                !parsed.tiles.is_empty(),
                "expected at least one tile in {}",
                path.display()
            );
            parsed_files += 1;
        }

        assert!(parsed_files > 0, "expected at least one sample .set file");
    }

    #[test]
    fn builds_and_reparses_structured_tileset() {
        let original = parse_set(
            r#"
                [GENERAL]
                Name=TST01
                Type=SET
                Version=V1.0
                Interior=0
                HasHeightTransition=1

                [GRASS]
                Grass=1
                GrassTextureName=grass01
                Density=1.5
                Height=2
                AmbientRed=0.1
                AmbientGreen=0.2
                AmbientBlue=0.3
                DiffuseRed=0.4
                DiffuseGreen=0.5
                DiffuseBlue=0.6

                [TERRAIN TYPES]
                Count=1

                [TERRAIN0]
                Name=Grass
                StrRef=42

                [CROSSER TYPES]
                Count=1

                [CROSSER0]
                Name=Road

                [PRIMARY RULES]
                Count=1

                [PRIMARY RULE0]
                Placed=Grass
                PlacedHeight=0
                Adjacent=Road
                AdjacentHeight=1
                Changed=Road
                ChangedHeight=2

                [TILES]
                Count=1

                [TILE0]
                Model=tst01_a01_01
                WalkMesh=msb01
                TopLeft=Grass
                TopLeftHeight=0
                TopRight=Grass
                TopRightHeight=1
                BottomLeft=Grass
                BottomLeftHeight=2
                BottomRight=Grass
                BottomRightHeight=3
                Top=Road
                Right=Road
                Bottom=Road
                Left=Road
                MainLight1=1
                SourceLight2=0
                AnimLoop3=1
                Doors=1
                Sounds=2
                PathNode=A
                Orientation=90
                VisibilityNode=V
                VisibilityOrientation=180
                DoorVisibilityNode=D
                DoorVisibilityOrientation=270
                ImageMap2D=tile0

                [TILE0DOOR0]
                Type=3
                X=1
                Y=2
                Z=3
                Orientation=45

                [GROUPS]
                Count=1

                [GROUP0]
                Name=Corner
                StrRef=7
                Rows=1
                Columns=2
                Tile0=0
                Tile1=-1
            "#,
        )
        .unwrap_or_else(|error| panic!("parse set: {error}"));

        let built = build_set_text(&original).unwrap_or_else(|error| panic!("build set: {error}"));
        assert!(built.contains("[TERRAIN TYPES]\nCount=1"));
        assert!(built.contains("[GROUPS]\nCount=1"));

        let reparsed = parse_set(&built).unwrap_or_else(|error| panic!("reparse set: {error}"));
        assert_eq!(reparsed, original);
    }

    #[test]
    fn write_set_matches_build_text() {
        let original = parse_set(
            r#"
                [GENERAL]
                Name=TST01

                [TILES]
                Count=1

                [TILE0]
                Model=tst01_a01_01
            "#,
        )
        .unwrap_or_else(|error| panic!("parse set: {error}"));

        let built = build_set_text(&original).unwrap_or_else(|error| panic!("build set: {error}"));
        let mut bytes = Vec::new();
        write_set(&mut bytes, &original, NwnTextContext::english())
            .unwrap_or_else(|error| panic!("write set: {error}"));

        let written =
            String::from_utf8(bytes).unwrap_or_else(|error| panic!("utf8 write set: {error}"));
        assert_eq!(written, built);
        let reparsed = parse_set(&written).unwrap_or_else(|error| panic!("reparse set: {error}"));
        assert_eq!(reparsed, original);
    }

    #[test]
    fn rejects_building_tileset_without_tiles() {
        let error = build_set_text(&SetFile::default())
            .err()
            .unwrap_or_else(|| panic!("expected build error for empty tileset"));
        assert_eq!(
            error.to_string(),
            "cannot build SET payload without at least one tile definition"
        );
    }

    #[test]
    fn source_document_preserves_crlf_unknown_duplicates_and_malformed_values() {
        let source = concat!(
            "; keep this comment exactly\r\n",
            "[GENERAL]\r\n",
            "  Name = First  \r\n",
            "Name=Second\r\n",
            "Interior=not-a-bool\r\n",
            "UnknownGeneral = keep-me\r\n",
            "\r\n",
            "[SECONDARY RULES]\r\n",
            "Count=0\r\n",
            "\r\n",
            "[TILES]\r\n",
            "Count=1\r\n",
            "\r\n",
            "[TILE0]\r\n",
            "Model = tile0\r\n",
            "\r\n",
            "[THIRD_PARTY]\r\n",
            "Mystery = one\r\n",
            "Mystery = two\r\n",
            "broken line without equals\r\n",
        );
        let document = SetDocument::from_bytes(source.as_bytes(), NwnTextContext::english())
            .unwrap_or_else(|error| panic!("source document: {error}"));

        assert_eq!(document.source_bytes(), source.as_bytes());
        assert_eq!(document.line_ending(), super::SetLineEnding::CrLf);
        assert_eq!(document.sections().len(), 5);
        let entries = document
            .sections()
            .first()
            .map_or(&[][..], |section| section.entries.as_slice());
        assert_eq!(
            entries.first().map(|entry| entry.key.as_str()),
            Some("Name")
        );
        assert!(entries.first().is_some_and(|entry| !entry.duplicate));
        assert!(entries.get(1).is_some_and(|entry| entry.duplicate));
        assert_eq!(
            entries.first().map(|entry| entry.value.as_str()),
            Some("First")
        );
        assert!(entries.get(3).is_some_and(|entry| entry.unknown));
        assert!(
            document
                .lines()
                .iter()
                .any(|line| line.kind == SetSourceLineKind::Malformed)
        );
        assert!(
            document
                .diagnostics()
                .iter()
                .any(|diagnostic| diagnostic.code == "SET_DUPLICATE_KEY")
        );
        assert!(
            document
                .diagnostics()
                .iter()
                .any(|diagnostic| diagnostic.code == "SET_MALFORMED_VALUE")
        );
        assert!(
            document
                .set_file()
                .unknown_sections
                .iter()
                .any(|section| section.name == "THIRD_PARTY")
        );

        let mut written = Vec::new();
        document
            .write(&mut written)
            .unwrap_or_else(|error| panic!("write source document: {error}"));
        assert_eq!(written, source.as_bytes());
    }

    #[test]
    fn semantic_value_edit_preserves_line_format_and_has_exact_inverse() {
        let source = "[GENERAL]\r\n  Name = First  ; keep \
                      comment\r\n\r\n[TILES]\r\nCount=1\r\n[TILE0]\r\nModel=one\r\n";
        let mut document = SetDocument::from_text(source, NwnTextContext::english())
            .unwrap_or_else(|error| panic!("source document: {error}"));
        let result = document
            .set_value("GENERAL", "Name", "Changed")
            .unwrap_or_else(|error| panic!("set value: {error}"));
        assert_eq!(
            document.source_text(),
            "[GENERAL]\r\n  Name = Changed  ; keep \
             comment\r\n\r\n[TILES]\r\nCount=1\r\n[TILE0]\r\nModel=one\r\n"
        );
        assert_eq!(document.set_file().general.name.as_deref(), Some("Changed"));
        document
            .undo(&result)
            .unwrap_or_else(|error| panic!("undo set value: {error}"));
        assert_eq!(document.source_text(), source);
    }

    #[test]
    fn structural_edits_insert_delete_and_reindex_without_canonicalizing() {
        let source = concat!(
            "[TILES]\nCount=2\n\n[TILE0]\nModel=zero\n\n[TILE1]\nModel=one\n",
            "[TILE0DOOR0]\nType=2\n\n[GROUPS]\nCount=1\n\n[GROUP0]\n",
            "Rows=1\nColumns=2\nTile0=0\nTile1=1\n",
        );
        let mut document = SetDocument::from_text(source, NwnTextContext::english())
            .unwrap_or_else(|error| panic!("source document: {error}"));
        document
            .reindex_tiles(BTreeMap::from([(0, 1), (1, 0)]))
            .unwrap_or_else(|error| panic!("reindex tiles: {error}"));
        assert!(document.source_text().contains("[TILE1]\nModel=zero"));
        assert!(document.source_text().contains("[TILE0]\nModel=one"));
        assert!(document.source_text().contains("[TILE1DOOR0]"));
        assert!(document.source_text().contains("Tile0=1\nTile1=0"));
        assert_eq!(
            document
                .set_file()
                .tiles
                .get(&1)
                .and_then(|tile| tile.model.as_deref()),
            Some("zero")
        );

        document
            .add_section(
                "EXTENSION",
                vec![("Unknown".to_string(), "raw".to_string())],
            )
            .unwrap_or_else(|error| panic!("add section: {error}"));
        assert!(
            document
                .source_text()
                .contains("[EXTENSION]\nUnknown=raw\n")
        );
        document
            .remove_section("EXTENSION")
            .unwrap_or_else(|error| panic!("remove section: {error}"));
        assert!(!document.source_text().contains("[EXTENSION]"));
    }

    #[test]
    fn secondary_rules_and_declared_zero_counts_are_typed() {
        let source = concat!(
            "[SECONDARY RULES]\nCount=1\n\n[SECONDARY RULE0]\n",
            "Placed=Grass\nPlacedHeight=0\nAdjacent=Road\nChanged=Road\n",
            "Primary=primary0\n\n[TILES]\nCount=1\n\n[TILE0]\nModel=tile\n",
        );
        let document = SetDocument::from_text(source, NwnTextContext::english())
            .unwrap_or_else(|error| panic!("source document: {error}"));
        assert_eq!(document.set_file().counts.secondary_rules, Some(1));
        let rule = document
            .set_file()
            .secondary_rules
            .get(&0)
            .unwrap_or_else(|| panic!("secondary rule"));
        assert_eq!(rule.primary.as_deref(), Some("primary0"));
        assert_eq!(rule.changed.as_deref(), Some("Road"));
        let built = build_set_text(document.set_file())
            .unwrap_or_else(|error| panic!("build secondary rule: {error}"));
        assert!(built.contains("[SECONDARY RULES]\nCount=1"));
        assert!(built.contains("[SECONDARY RULE0]"));
    }

    #[test]
    fn source_patches_preserve_opaque_legacy_bytes() {
        let mut bytes = b"[TILES]\nCount=1\n[TILE0]\nModel=opaque".to_vec();
        bytes.extend_from_slice(&[0x81]);
        let mut document =
            SetDocument::from_bytes(&bytes, NwnTextContext::new(0, LegacyEncoding::Windows1252))
                .unwrap_or_else(|error| panic!("opaque source document: {error}"));
        assert_eq!(document.source_bytes(), bytes.as_slice());
        let start = document
            .source_text()
            .find("opaque")
            .unwrap_or_else(|| panic!("opaque value"));
        let inverse = document
            .apply_source_patch(&SetSourcePatch::new(start, start + 6, "changed"))
            .unwrap_or_else(|error| panic!("source patch: {error}"));
        assert!(document.source_text().contains("Model=changed"));
        assert_eq!(document.source_bytes().last(), Some(&0x81));
        document
            .apply_source_patch(&inverse)
            .unwrap_or_else(|error| panic!("inverse source patch: {error}"));
        assert_eq!(document.source_bytes(), bytes.as_slice());
    }

    #[test]
    fn terrain_and_crosser_reindex_updates_numeric_internal_references() {
        let source = concat!(
            "[TERRAIN TYPES]\nCount=2\n\n",
            "[TERRAIN1]\nName=Stone\n\n",
            "[TERRAIN4]\nName=Grass\n\n",
            "[CROSSER TYPES]\nCount=2\n\n",
            "[CROSSER2]\nName=Road\n\n",
            "[CROSSER7]\nName=Wall\n\n",
            "[PRIMARY RULES]\nCount=1\n\n",
            "[PRIMARY RULE0]\nPlaced=4\nAdjacent=1\nChanged=4\n\n",
            "[TILES]\nCount=1\n\n[TILE0]\nModel=tile\n",
            "TopLeft=4\nTopRight=1\nTop=7\nLeft=2\n",
        );
        let mut document = SetDocument::from_text(source, NwnTextContext::english())
            .unwrap_or_else(|error| panic!("parse SET: {error}"));
        document
            .reindex_terrains(BTreeMap::from([(1, 0), (4, 1)]))
            .unwrap_or_else(|error| panic!("reindex terrain: {error}"));
        assert!(document.source_text().contains("[TERRAIN0]"));
        assert!(document.source_text().contains("[TERRAIN1]"));
        assert!(document.source_text().contains("Placed=1"));
        assert!(document.source_text().contains("Adjacent=0"));
        assert!(document.source_text().contains("TopLeft=1"));
        assert!(document.source_text().contains("TopRight=0"));

        document
            .reindex_crossers(BTreeMap::from([(2, 0), (7, 1)]))
            .unwrap_or_else(|error| panic!("reindex crosser: {error}"));
        assert!(document.source_text().contains("[CROSSER0]"));
        assert!(document.source_text().contains("[CROSSER1]"));
        assert!(document.source_text().contains("Top=1"));
        assert!(document.source_text().contains("Left=0"));
    }

    #[test]
    fn asset_rename_is_source_preserving_and_inverse_exact() {
        let source = concat!(
            "; keep this comment\r\n",
            "[GENERAL]\r\nName=tileset\r\n",
            "[TILES]\r\nCount=1\r\n\r\n",
            "[TILE0]\r\nModel = old_model  ; preserve comment\r\n",
            "WalkMesh=old_model\r\n",
            "Unknown=old_model\r\n",
        );
        let mut document = SetDocument::from_bytes(source.as_bytes(), NwnTextContext::english())
            .unwrap_or_else(|error| panic!("parse SET: {error}"));
        let result = document
            .rename_asset("OLD_MODEL", "new_model")
            .unwrap_or_else(|error| panic!("rename SET asset: {error}"));
        assert!(
            document
                .source_text()
                .contains("Model = new_model  ; preserve comment")
        );
        assert!(document.source_text().contains("WalkMesh=new_model"));
        assert!(document.source_text().contains("Unknown=new_model"));
        document
            .undo(&result)
            .unwrap_or_else(|error| panic!("undo SET asset rename: {error}"));
        assert_eq!(document.source_bytes(), source.as_bytes());
    }

    #[test]
    fn typed_constructor_owns_initial_set_schema() {
        let document = SetConstructor {
            display_name:      "My Tileset".to_string(),
            interior:          true,
            height_transition: false,
            terrain:           "Stone".to_string(),
            crosser:           "Road".to_string(),
            model:             "tmy01_01".to_string(),
            walkmesh:          "tmy01_01".to_string(),
        }
        .build(NwnTextContext::english())
        .unwrap_or_else(|error| panic!("construct SET: {error}"));
        assert_eq!(
            document.set_file().general.unlocalized_name.as_deref(),
            Some("My Tileset")
        );
        assert_eq!(document.set_file().counts.tiles, Some(1));
        assert_eq!(
            document
                .set_file()
                .tiles
                .get(&0)
                .and_then(|tile| tile.walkmesh.as_deref()),
            Some("tmy01_01")
        );
    }
}

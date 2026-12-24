//! World blueprint views for UTD, UTP, UTE, UTM, UTS, UTT and UTW files.
//! Rebuild these views from [`GffDocument`] after edits. The document keeps
//! unknown fields, nesting, list order, struct IDs, localized strings and
//! original bytes.

use std::{cell::RefCell, collections::BTreeSet};

use crate::{
    encoding::NwnTextContext,
    gff::{
        GffDiagnostic, GffDocument, GffEdit, GffEditResult, GffFieldKind, GffInverse, GffPath,
        GffPathSegment, GffResourceResolver, GffRoot, GffSourceEncoding, GffStruct, GffValue,
        semantic::{
            LocalizedString, SemanticError, SemanticField, SemanticGffDocument,
            SemanticResourceReference, StableId, StableIdentityStore, field_at, first_integer,
            first_localized, first_text, gff_result, integer_value, path_from_segments,
            project_fields, resolve_resource_references, source_resref_diagnostics,
        },
    },
};

/// Canonical GFF file type for door blueprints.
pub const UTD_FILE_TYPE: &str = "UTD ";
/// NWN resource type id for door blueprints.
pub const UTD_RESOURCE_TYPE: u16 = 2042;
/// Canonical GFF file type for placeable blueprints.
pub const UTP_FILE_TYPE: &str = "UTP ";
/// NWN resource type id for placeable blueprints.
pub const UTP_RESOURCE_TYPE: u16 = 2044;
/// Canonical GFF file type for encounter blueprints.
pub const UTE_FILE_TYPE: &str = "UTE ";
/// NWN resource type id for encounter blueprints.
pub const UTE_RESOURCE_TYPE: u16 = 2040;
/// Canonical GFF file type for store blueprints.
pub const UTM_FILE_TYPE: &str = "UTM ";
/// NWN resource type id for store blueprints.
pub const UTM_RESOURCE_TYPE: u16 = 2051;
/// Canonical GFF file type for trigger blueprints.
pub const UTT_FILE_TYPE: &str = "UTT ";
/// NWN resource type id for trigger blueprints.
pub const UTT_RESOURCE_TYPE: u16 = 2032;
/// Canonical GFF file type for sound blueprints.
pub const UTS_FILE_TYPE: &str = "UTS ";
/// NWN resource type id for sound blueprints.
pub const UTS_RESOURCE_TYPE: u16 = 2035;
/// Canonical GFF file type for waypoint blueprints.
pub const UTW_FILE_TYPE: &str = "UTW ";
/// NWN resource type id for waypoint blueprints.
pub const UTW_RESOURCE_TYPE: u16 = 2058;

/// One of the seven world blueprint formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorldKind {
    /// Door blueprint (`UTD `).
    Utd,
    /// Placeable blueprint (`UTP `).
    Utp,
    /// Encounter blueprint (`UTE `).
    Ute,
    /// Store blueprint (`UTM `).
    Utm,
    /// Trigger blueprint (`UTT `).
    Utt,
    /// Sound blueprint (`UTS `).
    Uts,
    /// Waypoint blueprint (`UTW `).
    Utw,
}

impl WorldKind {
    /// Returns the canonical four-byte GFF type.
    #[must_use]
    pub const fn file_type(self) -> &'static str {
        match self {
            Self::Utd => UTD_FILE_TYPE,
            Self::Utp => UTP_FILE_TYPE,
            Self::Ute => UTE_FILE_TYPE,
            Self::Utm => UTM_FILE_TYPE,
            Self::Utt => UTT_FILE_TYPE,
            Self::Uts => UTS_FILE_TYPE,
            Self::Utw => UTW_FILE_TYPE,
        }
    }

    /// Returns the NWN numeric resource type.
    #[must_use]
    pub const fn resource_type(self) -> u16 {
        match self {
            Self::Utd => UTD_RESOURCE_TYPE,
            Self::Utp => UTP_RESOURCE_TYPE,
            Self::Ute => UTE_RESOURCE_TYPE,
            Self::Utm => UTM_RESOURCE_TYPE,
            Self::Utt => UTT_RESOURCE_TYPE,
            Self::Uts => UTS_RESOURCE_TYPE,
            Self::Utw => UTW_RESOURCE_TYPE,
        }
    }

    /// Returns the lower-case resource key used by editor integrations.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Utd => "utd",
            Self::Utp => "utp",
            Self::Ute => "ute",
            Self::Utm => "utm",
            Self::Utt => "utt",
            Self::Uts => "uts",
            Self::Utw => "utw",
        }
    }

    /// Returns a stable uppercase label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Utd => "UTD",
            Self::Utp => "UTP",
            Self::Ute => "UTE",
            Self::Utm => "UTM",
            Self::Utt => "UTT",
            Self::Uts => "UTS",
            Self::Utw => "UTW",
        }
    }

    /// Returns the broad editor/workbench mode.
    #[must_use]
    pub const fn mode(self) -> &'static str {
        match self {
            Self::Utd => "doorBlueprint",
            Self::Utp => "placeableBlueprint",
            Self::Ute => "encounterComposer",
            Self::Utm => "store",
            Self::Utt => "triggerLogic",
            Self::Uts => "soundscape",
            Self::Utw => "waypoint",
        }
    }

    /// Checks whether a field belongs to an Area Workbench placement rather
    /// than to the standalone blueprint record.
    ///
    /// Encounter and trigger geometry/transforms are authored by their GIT
    /// instances. Keeping this rule here prevents editor adapters from
    /// accidentally offering a second owner for the same data.
    #[must_use]
    pub fn is_area_owned_field(self, label: &str) -> bool {
        if !matches!(self, Self::Ute | Self::Utt) {
            return false;
        }
        matches_any_ignore_ascii_case(
            label,
            &[
                "geometry",
                "polygon",
                "points",
                "pointlist",
                "spawnpointlist",
                "spawnpoints",
                "spawnlist",
                "xposition",
                "yposition",
                "zposition",
                "bearing",
                "xorientation",
                "yorientation",
            ],
        )
    }

    /// Checks whether a root field has a documented first-class semantic
    /// control in the corresponding world workbench. Unknown/custom fields
    /// remain available through the generic projection and Advanced GFF.
    #[must_use]
    pub fn is_documented_root_field(self, label: &str) -> bool {
        let common = matches_any_ignore_ascii_case(
            label,
            &[
                "templateresref",
                "resref",
                "tag",
                "locname",
                "localizedname",
                "name",
                "appearance",
                "appearancetype",
                "faction",
            ],
        );
        if common {
            return true;
        }
        match self {
            Self::Utd => matches_any_ignore_ascii_case(label, &["doorlist"]),
            Self::Utp => matches_any_ignore_ascii_case(label, &["itemlist"]),
            Self::Ute => matches_any_ignore_ascii_case(
                label,
                &[
                    "mincreatures",
                    "maxcreatures",
                    "creaturelist",
                    "creatures",
                    "creature list",
                ],
            ),
            Self::Utm => {
                matches_any_ignore_ascii_case(label, &["storelist", "willnotbuy", "willonlybuy"])
            }
            Self::Utt => matches_any_ignore_ascii_case(
                label,
                &[
                    "triggertype",
                    "variables",
                    "variablelist",
                    "vartable",
                    "localvariables",
                ],
            ),
            Self::Uts => {
                matches_any_ignore_ascii_case(label, &["sounds", "soundlist", "soundlistentries"])
            }
            Self::Utw => false,
        }
    }

    /// Returns the canonical authored path for a common world list.
    #[must_use]
    pub fn list_path(self, list: WorldList) -> GffPath {
        match list {
            WorldList::Creature => GffPath::field("CreatureList"),
            WorldList::Sound => GffPath::field("Sounds"),
            WorldList::Item => GffPath::field("ItemList"),
            WorldList::StorePanel(index) => GffPath::field("StoreList")
                .push_list_index(index)
                .push_field("ItemList"),
            WorldList::Variables => GffPath::field("Variables"),
        }
    }
}

/// Common authored list roles understood by world blueprint editors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorldList {
    /// UTE creature roster.
    Creature,
    /// UTS ordered sound playlist.
    Sound,
    /// UTP inventory list.
    Item,
    /// One of the five UTM storefront panels.
    StorePanel(usize),
    /// UTT variable list.
    Variables,
}

fn matches_any_ignore_ascii_case(value: &str, labels: &[&str]) -> bool {
    labels.iter().any(|label| value.eq_ignore_ascii_case(label))
}

/// Common authored identity values shared by world blueprints.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WorldIdentity {
    /// `TemplateResRef`, when authored.
    pub template_res_ref: Option<String>,
    /// Legacy `ResRef`, when authored.
    pub res_ref:          Option<String>,
    /// Authored `Tag`, when authored.
    pub tag:              Option<String>,
    /// `LocName`/`LocalizedName`, retaining every inline entry.
    pub localized_name:   Option<LocalizedString>,
    /// Numeric `Appearance`/`AppearanceType`, when present.
    pub appearance:       Option<i64>,
    /// Numeric `Faction`, when present.
    pub faction:          Option<i64>,
    /// Numeric `TriggerType`, when present.
    pub trigger_type:     Option<i64>,
}

/// Input for creating a world blueprint. The constructor ignores fields that do
/// not apply to the chosen [`WorldKind`].
#[derive(Debug, Clone, PartialEq)]
pub struct WorldConstructorRequest {
    /// Preferred template resource reference.
    pub template_res_ref: Option<String>,
    /// Authored resource reference. For non-UTM kinds this is written as
    /// `TemplateResRef`, matching the historical editor constructor API.
    pub res_ref:          Option<String>,
    /// Authored tag.
    pub tag:              Option<String>,
    /// Complete localized name, including StrRef and all inline entries.
    pub localized_name:   Option<LocalizedString>,
    /// Native appearance value.
    pub appearance:       Option<u32>,
    /// Native faction value.
    pub faction:          Option<u32>,
    /// Native trigger type value.
    pub trigger_type:     Option<u8>,
    /// Encounter difficulty row.
    pub difficulty:       Option<i32>,
    /// Optional complete encounter rows to author as `CreatureList`.
    pub creatures:        Option<Vec<GffStruct>>,
    /// Optional complete sound rows to author as `Sounds`.
    pub sounds:           Option<Vec<GffStruct>>,
}

impl Default for WorldConstructorRequest {
    fn default() -> Self {
        Self::new()
    }
}

impl WorldConstructorRequest {
    /// Creates an empty request. The selected world kind supplies its neutral
    /// list and field layout when the request is built.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            template_res_ref: None,
            res_ref:          None,
            tag:              None,
            localized_name:   None,
            appearance:       None,
            faction:          None,
            trigger_type:     None,
            difficulty:       None,
            creatures:        None,
            sounds:           None,
        }
    }

    /// Sets `TemplateResRef` explicitly.
    #[must_use]
    pub fn with_template_res_ref(mut self, value: impl Into<String>) -> Self {
        self.template_res_ref = Some(value.into());
        self
    }

    /// Sets the authored resource reference.
    #[must_use]
    pub fn with_res_ref(mut self, value: impl Into<String>) -> Self {
        self.res_ref = Some(value.into());
        self
    }

    /// Sets `Tag`.
    #[must_use]
    pub fn with_tag(mut self, value: impl Into<String>) -> Self {
        self.tag = Some(value.into());
        self
    }

    /// Sets a complete localized name.
    #[must_use]
    pub fn with_localized_name(mut self, value: LocalizedString) -> Self {
        self.localized_name = Some(value);
        self
    }

    /// Sets an English/default inline name.
    #[must_use]
    pub fn with_name(mut self, value: impl Into<String>) -> Self {
        let mut localized = LocalizedString::empty();
        localized.set_text(0, value);
        self.localized_name = Some(localized);
        self
    }

    /// Sets the native appearance value.
    #[must_use]
    pub const fn with_appearance(mut self, value: u32) -> Self {
        self.appearance = Some(value);
        self
    }

    /// Sets the native faction value.
    #[must_use]
    pub const fn with_faction(mut self, value: u32) -> Self {
        self.faction = Some(value);
        self
    }

    /// Sets the native trigger type value.
    #[must_use]
    pub const fn with_trigger_type(mut self, value: u8) -> Self {
        self.trigger_type = Some(value);
        self
    }

    /// Sets the encounter difficulty index.
    #[must_use]
    pub const fn with_difficulty(mut self, value: i32) -> Self {
        self.difficulty = Some(value);
        self
    }

    /// Sets complete native encounter rows.
    #[must_use]
    pub fn with_creatures(mut self, entries: impl Into<Vec<GffStruct>>) -> Self {
        self.creatures = Some(entries.into());
        self
    }

    /// Sets complete native sound rows.
    #[must_use]
    pub fn with_sounds(mut self, entries: impl Into<Vec<GffStruct>>) -> Self {
        self.sounds = Some(entries.into());
        self
    }
}

/// Complete, recursively projected list row.
#[derive(Debug, Clone, PartialEq)]
pub struct WorldRecordView {
    /// Stable identity independent of list index and struct id.
    pub id:        StableId,
    /// Current authored list index.
    pub index:     usize,
    /// Native GFF structure id.
    pub struct_id: i32,
    /// Path to the containing list.
    pub list_path: GffPath,
    /// Path to this row's structure.
    pub path:      GffPath,
    /// Complete recursive field projection, including unknown fields.
    pub fields:    Vec<SemanticField>,
    /// Exact native row for extension-aware clients.
    pub raw:       GffStruct,
}

/// A recursively discovered list and its authored rows.
#[derive(Debug, Clone, PartialEq)]
pub struct WorldListView {
    /// Path to the list field.
    pub path:    GffPath,
    /// Authored list label.
    pub label:   String,
    /// Rows in authored order.
    pub records: Vec<WorldRecordView>,
}

/// Complete native projection of a world blueprint.
#[derive(Debug, Clone, PartialEq)]
pub struct WorldProjection {
    /// Format family.
    pub kind:            WorldKind,
    /// Requested output encoding.
    pub source_encoding: GffSourceEncoding,
    /// Root file type retained from the source.
    pub file_type:       String,
    /// Shared typed identity.
    pub identity:        WorldIdentity,
    /// Every field recursively projected from the root.
    pub fields:          Vec<SemanticField>,
    /// Every authored list recursively projected from the root.
    pub lists:           Vec<WorldListView>,
    /// Domain diagnostics that do not mutate authored data.
    pub diagnostics:     Vec<GffDiagnostic>,
    /// Exact current root snapshot.
    pub root:            GffRoot,
}

/// Typed, lossless edits shared by all world blueprint formats.
#[derive(Debug, Clone, PartialEq)]
pub enum WorldEdit {
    /// Set an existing field or create a missing field.
    SetField {
        /// Address of the field's parent structure.
        path:  GffPath,
        /// Field label.
        label: String,
        /// Replacement value.
        value: GffValue,
    },
    /// Remove a field.
    RemoveField {
        /// Address of the field's parent structure.
        path:  GffPath,
        /// Field label.
        label: String,
    },
    /// Replace a field using its complete path.
    SetFieldAt {
        /// Complete path ending in the field label.
        path:  GffPath,
        /// Replacement value.
        value: GffValue,
    },
    /// Update one localized override while retaining StrRef and all siblings.
    SetLocalizedField {
        /// Complete path ending in a localized field.
        path:            GffPath,
        /// Language/gender key.
        language_gender: i32,
        /// New inline text.
        text:            String,
    },
    /// Set one field on a row in a list.
    SetListEntryField {
        /// Path to the list field.
        list_path: GffPath,
        /// Row index.
        index:     usize,
        /// Field label.
        label:     String,
        /// Replacement value.
        value:     GffValue,
    },
    /// Compatibility spelling for a record field edit.
    SetRecordField {
        /// Path to the list field.
        list_path: GffPath,
        /// Row index.
        index:     usize,
        /// Field label.
        label:     String,
        /// Replacement value.
        value:     GffValue,
    },
    /// Insert a native structure into a list.
    InsertListEntry {
        /// Path to the list field.
        path:  GffPath,
        /// Insertion index.
        index: usize,
        /// Native row.
        entry: GffStruct,
    },
    /// Compatibility spelling for inserting a domain record.
    InsertRecord {
        /// Path to the list field.
        list_path: GffPath,
        /// Insertion index.
        index:     usize,
        /// Native row.
        record:    GffStruct,
    },
    /// Duplicate one list row, allocating a fresh native struct id.
    DuplicateListEntry {
        /// Path to the list field.
        path:        GffPath,
        /// Source row index.
        index:       usize,
        /// Optional destination index.
        destination: Option<usize>,
    },
    /// Remove one list row.
    RemoveListEntry {
        /// Path to the list field.
        path:  GffPath,
        /// Row index.
        index: usize,
    },
    /// Move one list row without changing its native struct id.
    MoveListEntry {
        /// Path to the list field.
        path: GffPath,
        /// Source index.
        from: usize,
        /// Destination index after removal.
        to:   usize,
    },
    /// Reorder a complete list from a permutation of its current indexes.
    ///
    /// This is kept as a native operation instead of making an editor sequence
    /// individual moves. The native document validates the permutation and
    /// returns one exhaustive inverse for the whole reorder.
    ReorderList {
        /// Path to the list field.
        path:  GffPath,
        /// New order expressed as old indexes.
        order: Vec<usize>,
    },
    /// Set the trigger type using the native byte representation.
    SetTriggerType {
        /// New trigger type.
        value: u8,
    },
    /// Refresh the authored cached metadata for one UTE creature row in one
    /// atomic edit. The encounter editor does not recalculate these values;
    /// this operation is the explicit user-reviewed refresh.
    SetEncounterMetadata {
        /// Path to the encounter creature list.
        list_path:        GffPath,
        /// Creature row index.
        index:            usize,
        /// Optional cached appearance row.
        appearance:       Option<u32>,
        /// Optional cached challenge rating.
        challenge_rating: Option<f32>,
    },
    /// Apply any generic GFF operation.
    Raw(GffEdit),
}

impl WorldEdit {
    fn into_gff(self, root: &GffRoot) -> Result<GffEdit, SemanticError> {
        match self {
            Self::SetField {
                path,
                label,
                value,
            } => Ok(GffEdit::SetField {
                path: path.push_field(label),
                value,
            }),
            Self::RemoveField {
                path,
                label,
            } => Ok(GffEdit::RemoveField {
                path: path.push_field(label),
            }),
            Self::SetFieldAt {
                path,
                value,
            } => Ok(GffEdit::SetField {
                path,
                value,
            }),
            Self::SetLocalizedField {
                path,
                language_gender,
                text,
            } => {
                let localized = match field_at(root, &path).map(|field| field.value()) {
                    Some(GffValue::CExoLocString(value)) => {
                        let mut value = LocalizedString::from_gff(value);
                        value.set_text(language_gender, text);
                        value.to_gff()
                    }
                    Some(value) => {
                        return Err(SemanticError::new(format!(
                            "localized edit requires CExoLocString, found {:?}",
                            value.kind()
                        )))
                    }
                    None => {
                        let mut value = LocalizedString::empty();
                        value.set_text(language_gender, text);
                        value.to_gff()
                    }
                };
                Ok(GffEdit::SetField {
                    path,
                    value: GffValue::CExoLocString(localized),
                })
            }
            Self::SetListEntryField {
                list_path,
                index,
                label,
                value,
            }
            | Self::SetRecordField {
                list_path,
                index,
                label,
                value,
            } => Ok(GffEdit::SetField {
                path: list_path.push_list_index(index).push_field(label),
                value,
            }),
            Self::InsertListEntry {
                path,
                index,
                entry,
            } => Ok(GffEdit::InsertListEntry {
                path,
                index,
                entry,
            }),
            Self::InsertRecord {
                list_path,
                index,
                record,
            } => Ok(GffEdit::InsertListEntry {
                path: list_path,
                index,
                entry: record,
            }),
            Self::DuplicateListEntry {
                path,
                index,
                destination,
            } => {
                let list = list_at(root, &path)
                    .ok_or_else(|| SemanticError::new(format!("list not found at {path}")))?;
                let source = list.get(index).ok_or_else(|| {
                    SemanticError::new(format!("list index {index} is out of range at {path}"))
                })?;
                let mut entry = source.clone();
                entry.id = next_struct_id(list);
                Ok(GffEdit::InsertListEntry {
                    path,
                    index: destination.unwrap_or(index.saturating_add(1)),
                    entry,
                })
            }
            Self::RemoveListEntry {
                path,
                index,
            } => Ok(GffEdit::RemoveListEntry {
                path,
                index,
            }),
            Self::MoveListEntry {
                path,
                from,
                to,
            } => Ok(GffEdit::MoveListEntry {
                path,
                from,
                to,
            }),
            Self::ReorderList {
                ..
            } => Err(SemanticError::new(
                "complete list reorders must be applied by the native document",
            )),
            Self::SetTriggerType {
                value,
            } => Ok(GffEdit::SetField {
                path:  GffPath::field("TriggerType"),
                value: GffValue::Byte(value),
            }),
            Self::SetEncounterMetadata {
                ..
            } => Err(SemanticError::new(
                "encounter metadata refresh must be applied as a native batch",
            )),
            Self::Raw(edit) => Ok(edit),
        }
    }
}

/// A source-aware native document for one world blueprint kind.
#[derive(Debug, Clone)]
pub struct WorldDocument {
    document:           GffDocument,
    kind:               WorldKind,
    requested_encoding: GffSourceEncoding,
    identities:         RefCell<StableIdentityStore>,
}

impl WorldDocument {
    /// Parses binary or canonical JSON bytes and retains the exact source.
    pub fn from_bytes(
        kind: WorldKind,
        bytes: impl AsRef<[u8]>,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        let document = gff_result(GffDocument::from_bytes(bytes, context))?;
        Self::from_document(kind, document)
    }

    /// Parses source bytes while asserting the encoding selected by the
    /// package/editor boundary. The underlying document still detects and
    /// retains the original bytes; this check only prevents a compound
    /// suffix from being paired with the wrong payload.
    pub fn from_bytes_with_context(
        kind: WorldKind,
        bytes: impl AsRef<[u8]>,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        let document = Self::from_bytes(kind, bytes, context)?;
        if document.encoding() != encoding {
            return Err(SemanticError::new(format!(
                "{} source encoding is {}, expected {}",
                kind.label(),
                document.encoding(),
                encoding
            )));
        }
        Ok(document)
    }

    /// Creates a source-aware document around a native root.
    pub fn from_root(
        kind: WorldKind,
        root: GffRoot,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        let document = gff_result(GffDocument::from_root(root, encoding, context))?;
        Self::from_document(kind, document)
    }

    /// Creates a structurally useful neutral document.
    pub fn new(
        kind: WorldKind,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        Self::from_root(kind, neutral_root(kind), encoding, context)
    }

    fn from_document(kind: WorldKind, document: GffDocument) -> Result<Self, SemanticError> {
        if !document
            .root()
            .file_type
            .eq_ignore_ascii_case(kind.file_type())
        {
            return Err(SemanticError::new(format!(
                "{} semantic document requires file type {:?}, found {:?}",
                kind.label(),
                kind.file_type(),
                document.root().file_type
            )));
        }
        let requested_encoding = document.source_encoding();
        Ok(Self {
            document,
            kind,
            requested_encoding,
            identities: RefCell::new(StableIdentityStore::default()),
        })
    }

    /// Returns the selected world kind.
    #[must_use]
    pub const fn kind(&self) -> WorldKind {
        self.kind
    }

    /// Returns the GFF document.
    #[must_use]
    pub fn document(&self) -> &GffDocument {
        &self.document
    }

    /// Mutably borrows the GFF document.
    pub fn document_mut(&mut self) -> &mut GffDocument {
        &mut self.document
    }

    /// Returns the current root.
    #[must_use]
    pub fn root(&self) -> &GffRoot {
        self.document.root()
    }

    /// Returns mutable root access for a generic Advanced GFF adapter.
    pub fn root_mut(&mut self) -> &mut GffRoot {
        self.document.root_mut()
    }

    /// Returns the authored length of a list at `path`.
    ///
    /// Keeping list traversal in the native semantic document prevents
    /// adapters from reimplementing GFF path semantics merely to validate a
    /// reorder request.
    #[must_use]
    pub fn list_len(&self, path: &GffPath) -> Option<usize> {
        list_at(self.root(), path).map(Vec::len)
    }

    /// Returns the requested output encoding.
    #[must_use]
    pub const fn encoding(&self) -> GffSourceEncoding {
        self.requested_encoding
    }

    /// Changes output encoding without changing authored values.
    pub fn set_encoding(&mut self, encoding: GffSourceEncoding) {
        self.requested_encoding = encoding;
    }

    /// Checks whether values or requested encoding differ from the source.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.document.is_dirty() || self.requested_encoding != self.document.source_encoding()
    }

    /// Serializes in the requested encoding, retaining exact clean bytes.
    pub fn to_bytes(&self) -> Result<Vec<u8>, SemanticError> {
        gff_result(self.document.to_bytes_as(self.requested_encoding))
    }

    /// Serializes in an explicit encoding.
    pub fn to_bytes_as(&self, encoding: GffSourceEncoding) -> Result<Vec<u8>, SemanticError> {
        gff_result(self.document.to_bytes_as(encoding))
    }

    /// Commits persisted bytes as the new clean source baseline.
    pub fn mark_saved(
        &mut self,
        bytes: impl AsRef<[u8]>,
        encoding: GffSourceEncoding,
    ) -> Result<(), SemanticError> {
        gff_result(self.document.mark_saved(bytes, encoding))?;
        self.requested_encoding = encoding;
        Ok(())
    }

    /// Reverts to the original bytes/root.
    pub fn revert(&mut self) -> Result<(), SemanticError> {
        gff_result(self.document.revert())?;
        self.requested_encoding = self.document.source_encoding();
        self.identities
            .borrow_mut()
            .clone_from(&StableIdentityStore::default());
        Ok(())
    }

    /// Replaces the root while enforcing this document's file type.
    pub fn replace_root(&mut self, root: GffRoot) -> Result<(), SemanticError> {
        if !root.file_type.eq_ignore_ascii_case(self.kind.file_type()) {
            return Err(SemanticError::new(format!(
                "semantic {} root must retain file type {:?}, found {:?}",
                self.kind.label(),
                self.kind.file_type(),
                root.file_type
            )));
        }
        *self.document.root_mut() = root;
        Ok(())
    }

    /// Applies one typed edit and returns the complete native inverse.
    pub fn apply_edit(&mut self, edit: WorldEdit) -> Result<GffEditResult, SemanticError> {
        if let WorldEdit::ReorderList {
            path,
            order,
        } = &edit
        {
            return self.reorder_list(path, order);
        }
        if let WorldEdit::SetEncounterMetadata {
            list_path,
            index,
            appearance,
            challenge_rating,
        } = &edit
        {
            if self.kind != WorldKind::Ute {
                return Err(SemanticError::new(
                    "encounter metadata refresh requires a UTE document",
                ));
            }
            let mut edits = Vec::new();
            if let Some(value) = appearance {
                edits.push(GffEdit::SetField {
                    path:  list_path
                        .clone()
                        .push_list_index(*index)
                        .push_field("Appearance"),
                    value: GffValue::Dword(*value),
                });
            }
            if let Some(value) = challenge_rating {
                edits.push(GffEdit::SetField {
                    path:  list_path.clone().push_list_index(*index).push_field("CR"),
                    value: GffValue::Float(*value),
                });
            }
            if edits.is_empty() {
                return Err(SemanticError::new(
                    "encounter metadata refresh requires appearance and/or challenge rating",
                ));
            }
            return gff_result(self.document.apply_edits(edits));
        }
        let gff_edit = edit.into_gff(self.root())?;
        gff_result(self.document.apply_edit(gff_edit))
    }

    fn reorder_list(
        &mut self,
        path: &GffPath,
        order: &[usize],
    ) -> Result<GffEditResult, SemanticError> {
        let length = self
            .list_len(path)
            .ok_or_else(|| SemanticError::new(format!("list not found at {path}")))?;
        let mut sorted = order.to_vec();
        sorted.sort_unstable();
        if sorted != (0..length).collect::<Vec<_>>() {
            return Err(SemanticError::new(
                "list reorder must contain each current index exactly once",
            ));
        }
        let mut current = (0..length).collect::<Vec<_>>();
        let mut edits = Vec::new();
        for (destination, wanted) in order.iter().copied().enumerate() {
            let source = current
                .iter()
                .position(|value| *value == wanted)
                .ok_or_else(|| SemanticError::new("list reorder identity disappeared"))?;
            if source != destination {
                edits.push(GffEdit::MoveListEntry {
                    path: path.clone(),
                    from: source,
                    to:   destination,
                });
                let item = current.remove(source);
                current.insert(destination, item);
            }
        }
        gff_result(self.document.apply_edits(edits))
    }

    /// Applies a native inverse and returns the inverse for redo.
    pub fn apply_inverse(&mut self, inverse: &GffInverse) -> Result<GffEditResult, SemanticError> {
        gff_result(self.document.apply_inverse(inverse))
    }

    /// Validates only the non-negotiable native file type.
    pub fn validate_for_save(&self) -> Result<(), SemanticError> {
        if self
            .root()
            .file_type
            .eq_ignore_ascii_case(self.kind.file_type())
        {
            Ok(())
        } else {
            Err(SemanticError::new(format!(
                "{} save requires file type {:?}, found {:?}",
                self.kind.label(),
                self.kind.file_type(),
                self.root().file_type
            )))
        }
    }

    /// Returns typed projection data while retaining all native fields.
    #[must_use]
    pub fn projection(&self) -> WorldProjection {
        WorldProjection {
            kind:            self.kind,
            source_encoding: self.requested_encoding,
            file_type:       self.root().file_type.clone(),
            identity:        identity_for(self.root()),
            fields:          project_fields(self.root()),
            lists:           collect_lists(&self.root().root, &[], self.kind, &self.identities),
            diagnostics:     self.diagnostics(),
            root:            self.root().clone(),
        }
    }

    /// Returns non-blocking schema/data diagnostics.
    #[must_use]
    pub fn diagnostics(&self) -> Vec<GffDiagnostic> {
        diagnostics_for(self.kind, self.root())
    }

    /// Returns structural diagnostics plus the source-name identity check
    /// used by package/editor callers. The source is only an identity hint;
    /// no filesystem or ownership lookup is performed here.
    #[must_use]
    pub fn diagnostics_for_source(&self, source: &str) -> Vec<GffDiagnostic> {
        let mut diagnostics = self.diagnostics();
        let labels: &[&str] = match self.kind {
            WorldKind::Utm => &["TemplateResRef", "ResRef"],
            WorldKind::Utd
            | WorldKind::Utp
            | WorldKind::Ute
            | WorldKind::Utt
            | WorldKind::Uts
            | WorldKind::Utw => &["TemplateResRef"],
        };
        diagnostics.extend(source_resref_diagnostics(
            self.root(),
            source,
            self.kind.key(),
            labels,
            &format!("{}.resRef.mismatch", self.kind.key()),
        ));
        diagnostics
    }

    /// Resolves every authored `ResRef` through a caller-supplied graph.
    pub fn resolve_references<R: GffResourceResolver>(
        &self,
        resolver: &R,
    ) -> Vec<SemanticResourceReference> {
        resolve_resource_references(self.root(), resolver)
    }

    /// Builds a neutral document from a typed native constructor request.
    ///
    /// Wire-facing callers should translate their DTOs into
    /// [`WorldConstructorRequest`] before calling this method. Keeping that
    /// conversion outside `nwtypes` prevents frontend serialization
    /// concerns from becoming part of the lossless native API.
    pub fn from_constructor_request(
        kind: WorldKind,
        encoding: GffSourceEncoding,
        request: WorldConstructorRequest,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        let mut document = Self::new(kind, encoding, context)?;
        let root = document.document.root_mut();
        if let Some(value) = request.res_ref {
            if kind == WorldKind::Utm {
                root.put_value("ResRef", GffValue::ResRef(value.clone()))
                    .map_err(SemanticError::from)?;
                root.put_value("TemplateResRef", GffValue::ResRef(value))
                    .map_err(SemanticError::from)?;
            } else {
                root.put_value("TemplateResRef", GffValue::ResRef(value))
                    .map_err(SemanticError::from)?;
            }
        }
        if let Some(value) = request.template_res_ref {
            root.put_value("TemplateResRef", GffValue::ResRef(value))
                .map_err(SemanticError::from)?;
        }
        if let Some(value) = request.tag {
            root.put_value("Tag", GffValue::CExoString(value))
                .map_err(SemanticError::from)?;
        }
        if let Some(value) = request.localized_name {
            root.put_value("LocName", GffValue::CExoLocString(value.to_gff()))
                .map_err(SemanticError::from)?;
        }
        if let Some(value) = request.appearance {
            root.put_value("Appearance", GffValue::Dword(value))
                .map_err(SemanticError::from)?;
        }
        if let Some(value) = request.faction {
            root.put_value("Faction", GffValue::Dword(value))
                .map_err(SemanticError::from)?;
        }
        if let Some(value) = request.trigger_type {
            root.put_value("TriggerType", GffValue::Byte(value))
                .map_err(SemanticError::from)?;
        }
        if let Some(value) = request.difficulty {
            if kind != WorldKind::Ute {
                return Err(SemanticError::new(
                    "difficulty is only valid for an encounter blueprint",
                ));
            }
            root.put_value("DifficultyIndex", GffValue::Int(value))
                .map_err(SemanticError::from)?;
        }
        if let Some(entries) = request.creatures {
            root.put_value("CreatureList", GffValue::List(entries))
                .map_err(SemanticError::from)?;
        }
        if let Some(entries) = request.sounds {
            root.put_value("Sounds", GffValue::List(entries))
                .map_err(SemanticError::from)?;
        }
        Ok(document)
    }
}

impl SemanticGffDocument for WorldDocument {
    fn gff_document(&self) -> &GffDocument {
        self.document()
    }

    fn gff_document_mut(&mut self) -> &mut GffDocument {
        self.document_mut()
    }
}

/// A typed constructor for any world blueprint kind.
#[derive(Debug, Clone)]
pub struct WorldConstructor {
    kind:             WorldKind,
    encoding:         GffSourceEncoding,
    context:          NwnTextContext,
    template_res_ref: Option<String>,
    res_ref:          Option<String>,
    tag:              Option<String>,
    localized_name:   Option<LocalizedString>,
    appearance:       Option<u32>,
    faction:          Option<u32>,
    trigger_type:     Option<u8>,
}

impl WorldConstructor {
    /// Creates a constructor for one world kind.
    #[must_use]
    pub fn new(kind: WorldKind, encoding: GffSourceEncoding) -> Self {
        Self {
            kind,
            encoding,
            context: NwnTextContext::english(),
            template_res_ref: None,
            res_ref: None,
            tag: None,
            localized_name: None,
            appearance: None,
            faction: None,
            trigger_type: None,
        }
    }

    /// Sets the source text context.
    #[must_use]
    pub const fn with_context(mut self, context: NwnTextContext) -> Self {
        self.context = context;
        self
    }

    /// Sets `TemplateResRef`.
    #[must_use]
    pub fn with_template_res_ref(mut self, value: impl Into<String>) -> Self {
        self.template_res_ref = Some(value.into());
        self
    }

    /// Sets legacy `ResRef`.
    #[must_use]
    pub fn with_res_ref(mut self, value: impl Into<String>) -> Self {
        self.res_ref = Some(value.into());
        self
    }

    /// Sets `Tag`.
    #[must_use]
    pub fn with_tag(mut self, value: impl Into<String>) -> Self {
        self.tag = Some(value.into());
        self
    }

    /// Sets a complete localized name.
    #[must_use]
    pub fn with_localized_name(mut self, value: LocalizedString) -> Self {
        self.localized_name = Some(value);
        self
    }

    /// Sets an English/default inline name.
    #[must_use]
    pub fn with_name(mut self, value: impl Into<String>) -> Self {
        let mut localized = LocalizedString::empty();
        localized.set_text(0, value);
        self.localized_name = Some(localized);
        self
    }

    /// Sets the typed appearance row.
    #[must_use]
    pub const fn with_appearance(mut self, value: u32) -> Self {
        self.appearance = Some(value);
        self
    }

    /// Sets the typed faction row.
    #[must_use]
    pub const fn with_faction(mut self, value: u32) -> Self {
        self.faction = Some(value);
        self
    }

    /// Sets the typed trigger row.
    #[must_use]
    pub const fn with_trigger_type(mut self, value: u8) -> Self {
        self.trigger_type = Some(value);
        self
    }

    /// Builds a source-aware native document.
    pub fn build(self) -> Result<WorldDocument, SemanticError> {
        let mut root = neutral_root(self.kind);
        if let Some(value) = self.template_res_ref {
            root.put_value("TemplateResRef", GffValue::ResRef(value))
                .map_err(SemanticError::from)?;
        }
        if let Some(value) = self.res_ref {
            root.put_value("ResRef", GffValue::ResRef(value))
                .map_err(SemanticError::from)?;
        }
        if let Some(value) = self.tag {
            root.put_value("Tag", GffValue::CExoString(value))
                .map_err(SemanticError::from)?;
        }
        if let Some(value) = self.localized_name {
            root.put_value("LocName", GffValue::CExoLocString(value.to_gff()))
                .map_err(SemanticError::from)?;
        }
        if let Some(value) = self.appearance {
            root.put_value("Appearance", GffValue::Dword(value))
                .map_err(SemanticError::from)?;
        }
        if let Some(value) = self.faction {
            root.put_value("Faction", GffValue::Dword(value))
                .map_err(SemanticError::from)?;
        }
        if let Some(value) = self.trigger_type {
            root.put_value("TriggerType", GffValue::Byte(value))
                .map_err(SemanticError::from)?;
        }
        WorldDocument::from_root(self.kind, root, self.encoding, self.context)
    }
}

/// Builder for UTD records.
#[derive(Debug, Clone)]
pub struct UtdConstructor(WorldConstructor);

impl UtdConstructor {
    /// Creates a UTD builder.
    #[must_use]
    pub fn new(encoding: GffSourceEncoding) -> Self {
        Self(WorldConstructor::new(WorldKind::Utd, encoding))
    }

    /// Sets a template ResRef.
    #[must_use]
    pub fn with_template_res_ref(self, value: impl Into<String>) -> Self {
        Self(self.0.with_template_res_ref(value))
    }

    /// Sets a tag.
    #[must_use]
    pub fn with_tag(self, value: impl Into<String>) -> Self {
        Self(self.0.with_tag(value))
    }

    /// Sets a localized name.
    #[must_use]
    pub fn with_localized_name(self, value: LocalizedString) -> Self {
        Self(self.0.with_localized_name(value))
    }

    /// Sets a simple name.
    #[must_use]
    pub fn with_name(self, value: impl Into<String>) -> Self {
        Self(self.0.with_name(value))
    }

    /// Sets appearance.
    #[must_use]
    pub fn with_appearance(self, value: u32) -> Self {
        Self(self.0.with_appearance(value))
    }

    /// Sets faction.
    #[must_use]
    pub fn with_faction(self, value: u32) -> Self {
        Self(self.0.with_faction(value))
    }

    /// Builds the UTD document.
    pub fn build(self) -> Result<UtdDocument, SemanticError> {
        WorldDocument::build_from(self.0).map(UtdDocument)
    }
}

/// Builder for UTP records.
#[derive(Debug, Clone)]
pub struct UtpConstructor(WorldConstructor);

impl UtpConstructor {
    /// Creates a UTP builder.
    #[must_use]
    pub fn new(encoding: GffSourceEncoding) -> Self {
        Self(WorldConstructor::new(WorldKind::Utp, encoding))
    }

    /// Sets a template ResRef.
    #[must_use]
    pub fn with_template_res_ref(self, value: impl Into<String>) -> Self {
        Self(self.0.with_template_res_ref(value))
    }

    /// Sets a tag.
    #[must_use]
    pub fn with_tag(self, value: impl Into<String>) -> Self {
        Self(self.0.with_tag(value))
    }

    /// Sets a localized name.
    #[must_use]
    pub fn with_localized_name(self, value: LocalizedString) -> Self {
        Self(self.0.with_localized_name(value))
    }

    /// Sets a simple name.
    #[must_use]
    pub fn with_name(self, value: impl Into<String>) -> Self {
        Self(self.0.with_name(value))
    }

    /// Sets appearance.
    #[must_use]
    pub fn with_appearance(self, value: u32) -> Self {
        Self(self.0.with_appearance(value))
    }

    /// Sets faction.
    #[must_use]
    pub fn with_faction(self, value: u32) -> Self {
        Self(self.0.with_faction(value))
    }

    /// Builds the UTP document.
    pub fn build(self) -> Result<UtpDocument, SemanticError> {
        WorldDocument::build_from(self.0).map(UtpDocument)
    }
}

impl WorldDocument {
    fn build_from(constructor: WorldConstructor) -> Result<Self, SemanticError> {
        constructor.build()
    }
}

macro_rules! world_wrapper {
    (
        $(#[$meta:meta])* $name:ident, $kind:expr, $constructor:ident
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone)]
        pub struct $name(WorldDocument);

        impl $name {
            /// Creates a neutral document.
            pub fn new(encoding: GffSourceEncoding) -> Result<Self, SemanticError> {
                WorldDocument::new($kind, encoding, NwnTextContext::english()).map(Self)
            }

            /// Parses source bytes and retains their exact clean representation.
            pub fn from_bytes(
                bytes: impl AsRef<[u8]>,
                context: NwnTextContext,
            ) -> Result<Self, SemanticError> {
                WorldDocument::from_bytes($kind, bytes, context).map(Self)
            }

            /// Parses source bytes while asserting their selected encoding.
            pub fn from_bytes_with_context(
                bytes: impl AsRef<[u8]>,
                encoding: GffSourceEncoding,
                context: NwnTextContext,
            ) -> Result<Self, SemanticError> {
                WorldDocument::from_bytes_with_context($kind, bytes, encoding, context).map(Self)
            }

            /// Creates a document around a native root.
            pub fn from_root(
                root: GffRoot,
                encoding: GffSourceEncoding,
                context: NwnTextContext,
            ) -> Result<Self, SemanticError> {
                WorldDocument::from_root($kind, root, encoding, context).map(Self)
            }

            /// Creates a document from a typed native constructor request.
            pub fn from_constructor_request(
                encoding: GffSourceEncoding,
                request: WorldConstructorRequest,
            ) -> Result<Self, SemanticError> {
                WorldDocument::from_constructor_request(
                    $kind,
                    encoding,
                    request,
                    NwnTextContext::english(),
                ).map(Self)
            }

            /// Creates a document from a typed request and explicit text
            /// context.
            pub fn from_constructor_request_with_context(
                encoding: GffSourceEncoding,
                request: WorldConstructorRequest,
                context: NwnTextContext,
            ) -> Result<Self, SemanticError> {
                WorldDocument::from_constructor_request($kind, encoding, request, context)
                    .map(Self)
            }

            /// Alias for [`Self::from_constructor_request`].
            pub fn new_from_request(
                encoding: GffSourceEncoding,
                request: WorldConstructorRequest,
            ) -> Result<Self, SemanticError> {
                Self::from_constructor_request(encoding, request)
            }

            /// Returns the shared native document.
            #[must_use]
            pub fn as_world(&self) -> &WorldDocument { &self.0 }

            /// Mutably borrows the shared native document.
            pub fn as_world_mut(&mut self) -> &mut WorldDocument { &mut self.0 }
        }

        impl std::ops::Deref for $name {
            type Target = WorldDocument;
            fn deref(&self) -> &Self::Target { &self.0 }
        }

        impl std::ops::DerefMut for $name {
            fn deref_mut(&mut self) -> &mut Self::Target { &mut self.0 }
        }

        impl SemanticGffDocument for $name {
            fn gff_document(&self) -> &GffDocument {
                self.0.gff_document()
            }

            fn gff_document_mut(&mut self) -> &mut GffDocument {
                self.0.gff_document_mut()
            }
        }
    };
}

world_wrapper!(
    /// Native UTD door blueprint document.
    UtdDocument,
    WorldKind::Utd,
    UtdConstructor
);
world_wrapper!(
    /// Native UTP placeable blueprint document.
    UtpDocument,
    WorldKind::Utp,
    UtpConstructor
);
world_wrapper!(
    /// Native UTE encounter blueprint document.
    UteDocument,
    WorldKind::Ute,
    UteConstructor
);
world_wrapper!(
    /// Native UTM store blueprint document.
    UtmDocument,
    WorldKind::Utm,
    WorldConstructor
);
world_wrapper!(
    /// Native UTT trigger blueprint document.
    UttDocument,
    WorldKind::Utt,
    WorldConstructor
);
world_wrapper!(
    /// Native UTS sound blueprint document.
    UtsDocument,
    WorldKind::Uts,
    WorldConstructor
);
world_wrapper!(
    /// Native UTW waypoint blueprint document.
    UtwDocument,
    WorldKind::Utw,
    WorldConstructor
);

impl UtdDocument {
    /// Creates the common UTD identity fields with their native GFF kinds.
    pub fn new_blueprint(
        encoding: GffSourceEncoding,
        res_ref: &str,
        localized_name: &str,
        appearance: u32,
        faction: u32,
    ) -> Result<Self, SemanticError> {
        let request = WorldConstructorRequest::new()
            .with_res_ref(res_ref)
            .with_name(localized_name)
            .with_appearance(appearance)
            .with_faction(faction);
        Self::from_constructor_request(encoding, request)
    }
}

impl UtpDocument {
    /// Creates the common UTP identity fields with their native GFF kinds.
    pub fn new_blueprint(
        encoding: GffSourceEncoding,
        res_ref: &str,
        localized_name: &str,
        appearance: u32,
        faction: u32,
    ) -> Result<Self, SemanticError> {
        let request = WorldConstructorRequest::new()
            .with_res_ref(res_ref)
            .with_name(localized_name)
            .with_appearance(appearance)
            .with_faction(faction);
        Self::from_constructor_request(encoding, request)
    }

    /// Builds one neutral placeable inventory row from typed authored values.
    pub fn new_inventory_entry(
        item_res_ref: Option<&str>,
        x: Option<i32>,
        y: Option<i32>,
        z: Option<i32>,
    ) -> Result<GffStruct, SemanticError> {
        let mut entry = GffStruct::new(-1);
        if let Some(value) = item_res_ref {
            entry
                .put_value("ItemResRef", GffValue::ResRef(value.to_string()))
                .map_err(SemanticError::from)?;
        }
        for (label, value) in [("X", x), ("Y", y), ("Z", z)] {
            if let Some(value) = value {
                entry
                    .put_value(label, GffValue::Int(value))
                    .map_err(SemanticError::from)?;
            }
        }
        Ok(entry)
    }
}

impl UteDocument {
    /// Creates a neutral UTE with common identity fields initialized.
    pub fn new_blueprint(
        encoding: GffSourceEncoding,
        res_ref: &str,
        localized_name: &str,
        faction: u32,
    ) -> Result<Self, SemanticError> {
        let request = WorldConstructorRequest::new()
            .with_res_ref(res_ref)
            .with_name(localized_name)
            .with_faction(faction);
        Self::from_constructor_request(encoding, request)
    }

    /// Builds one neutral encounter roster row from typed authored values.
    ///
    /// The editor may still provide a complete raw row for unusual/custom
    /// documents; this helper is used only when the user asks to add a row
    /// with the standard fields.
    pub fn new_creature_entry(
        res_ref: Option<&str>,
        appearance: Option<u32>,
        challenge_rating: Option<f32>,
    ) -> Result<GffStruct, SemanticError> {
        let mut entry = GffStruct::new(-1);
        if let Some(value) = res_ref {
            entry
                .put_value("ResRef", GffValue::ResRef(value.to_string()))
                .map_err(SemanticError::from)?;
        }
        if let Some(value) = appearance {
            entry
                .put_value("Appearance", GffValue::Dword(value))
                .map_err(SemanticError::from)?;
        }
        if let Some(value) = challenge_rating {
            entry
                .put_value("CR", GffValue::Float(value))
                .map_err(SemanticError::from)?;
        }
        Ok(entry)
    }
}

impl UtmDocument {
    /// Creates a neutral UTM with a legacy and preferred identity field.
    pub fn new_with_identity(
        encoding: GffSourceEncoding,
        res_ref: impl Into<String>,
        tag: impl Into<String>,
    ) -> Result<Self, SemanticError> {
        let mut document = Self::new(encoding)?;
        let mut root = document.root_mut().clone();
        root.put_value("ResRef", GffValue::ResRef(res_ref.into()))
            .map_err(SemanticError::from)?;
        root.put_value("Tag", GffValue::CExoString(tag.into()))
            .map_err(SemanticError::from)?;
        document.replace_root(root)?;
        Ok(document)
    }

    /// Creates the common UTM identity fields.
    pub fn new_blueprint(
        encoding: GffSourceEncoding,
        res_ref: &str,
        tag: &str,
    ) -> Result<Self, SemanticError> {
        Self::new_with_identity(encoding, res_ref, tag)
    }
}

impl UttDocument {
    /// Creates common UTT identity, appearance, faction, and trigger fields.
    pub fn new_blueprint(
        encoding: GffSourceEncoding,
        res_ref: &str,
        localized_name: &str,
        appearance: u32,
        faction: u32,
        trigger_type: u8,
    ) -> Result<Self, SemanticError> {
        let request = WorldConstructorRequest::new()
            .with_res_ref(res_ref)
            .with_name(localized_name)
            .with_appearance(appearance)
            .with_faction(faction)
            .with_trigger_type(trigger_type);
        Self::from_constructor_request(encoding, request)
    }
}

impl UtsDocument {
    /// Creates a neutral UTS sound blueprint.
    pub fn new_blueprint(
        encoding: GffSourceEncoding,
        res_ref: &str,
        localized_name: &str,
    ) -> Result<Self, SemanticError> {
        let request = WorldConstructorRequest::new()
            .with_res_ref(res_ref)
            .with_name(localized_name);
        Self::from_constructor_request(encoding, request)
    }

    /// Builds one neutral sound-playlist row from its authored resource
    /// reference.
    pub fn new_sound_entry(sound: Option<&str>) -> Result<GffStruct, SemanticError> {
        let mut entry = GffStruct::new(-1);
        if let Some(value) = sound {
            entry
                .put_value("Sound", GffValue::ResRef(value.to_string()))
                .map_err(SemanticError::from)?;
        }
        Ok(entry)
    }
}

impl UtwDocument {
    /// Creates a neutral UTW waypoint blueprint.
    pub fn new_blueprint(
        encoding: GffSourceEncoding,
        res_ref: &str,
        localized_name: &str,
    ) -> Result<Self, SemanticError> {
        let request = WorldConstructorRequest::new()
            .with_res_ref(res_ref)
            .with_name(localized_name);
        Self::from_constructor_request(encoding, request)
    }
}

/// Convenience aliases for the shared projection/edit vocabulary.
pub type SituatedProjection = WorldProjection;
/// Native source encoding alias for UTD adapters.
pub type UtdSourceEncoding = GffSourceEncoding;
/// Native source encoding alias for UTP adapters.
pub type UtpSourceEncoding = GffSourceEncoding;
/// Native source encoding alias for UTE adapters.
pub type UteSourceEncoding = GffSourceEncoding;
/// Native source encoding alias for UTM adapters.
pub type UtmSourceEncoding = GffSourceEncoding;
/// Native source encoding alias for UTT adapters.
pub type UttSourceEncoding = GffSourceEncoding;
/// Native source encoding alias for UTS adapters.
pub type UtsSourceEncoding = GffSourceEncoding;
/// Native source encoding alias for UTW adapters.
pub type UtwSourceEncoding = GffSourceEncoding;
/// Native source encoding alias for the UTS/UTW category.
pub type WorldBlueprintSourceEncoding = GffSourceEncoding;
/// Convenience alias for UTD projections.
pub type UtdProjection = WorldProjection;
/// Convenience alias for UTP projections.
pub type UtpProjection = WorldProjection;
/// Convenience alias for UTE projections.
pub type EncounterProjection = WorldProjection;
/// Convenience alias for UTE projections.
pub type UteProjection = WorldProjection;
/// Convenience alias for UTM projections.
pub type StoreProjection = WorldProjection;
/// Convenience alias for UTM projections.
pub type UtmProjection = WorldProjection;
/// Convenience alias for UTT projections.
pub type TriggerProjection = WorldProjection;
/// Convenience alias for UTT projections.
pub type UttProjection = WorldProjection;
/// Convenience alias for UTS/UTW projections.
pub type WorldBlueprintProjection = WorldProjection;
/// Convenience alias for UTS projections.
pub type UtsProjection = WorldProjection;
/// Convenience alias for UTW projections.
pub type UtwProjection = WorldProjection;
/// Convenience aliases for resource-specific edit names.
pub type SituatedEdit = WorldEdit;
/// Convenience alias for UTD edits.
pub type UtdEdit = WorldEdit;
/// Convenience alias for UTP edits.
pub type UtpEdit = WorldEdit;
/// Convenience alias for UTE edits.
pub type EncounterEdit = WorldEdit;
/// Convenience alias for UTE edits.
pub type UteEdit = WorldEdit;
/// Convenience alias for UTM edits.
pub type StoreEdit = WorldEdit;
/// Convenience alias for UTM edits.
pub type UtmEdit = WorldEdit;
/// Convenience alias for UTT edits.
pub type TriggerEdit = WorldEdit;
/// Convenience alias for UTT edits.
pub type UttEdit = WorldEdit;
/// Convenience alias for UTS/UTW edits.
pub type WorldBlueprintEdit = WorldEdit;
/// Convenience alias for UTS edits.
pub type UtsEdit = WorldEdit;
/// Convenience alias for UTW edits.
pub type UtwEdit = WorldEdit;

fn neutral_root(kind: WorldKind) -> GffRoot {
    let mut root = GffRoot::new(kind.file_type());
    match kind {
        WorldKind::Utd => {
            put_empty_list(&mut root, "DoorList");
        }
        WorldKind::Utp => {
            put_empty_list(&mut root, "ItemList");
        }
        WorldKind::Ute => {
            put_empty_list(&mut root, "CreatureList");
        }
        WorldKind::Utm => {
            let panels = (0..5)
                .map(|index| {
                    let mut panel = GffStruct::new(index);
                    let _ = panel.put_value("ItemList", GffValue::List(Vec::new()));
                    panel
                })
                .collect();
            let _ = root.put_value("StoreList", GffValue::List(panels));
            put_empty_list(&mut root, "WillNotBuy");
            put_empty_list(&mut root, "WillOnlyBuy");
        }
        WorldKind::Utt => {
            let _ = root.put_value("Tag", GffValue::CExoString(String::new()));
            let _ = root.put_value("TemplateResRef", GffValue::ResRef(String::new()));
            let _ = root.put_value("TriggerType", GffValue::Byte(0));
            put_empty_list(&mut root, "Variables");
        }
        WorldKind::Uts => {
            put_empty_list(&mut root, "Sounds");
        }
        WorldKind::Utw => {}
    }
    root
}

fn put_empty_list(root: &mut GffRoot, label: &str) {
    let _ = root.put_value(label, GffValue::List(Vec::new()));
}

fn identity_for(root: &GffRoot) -> WorldIdentity {
    WorldIdentity {
        template_res_ref: first_text(&root.root, &["TemplateResRef"]).map(ToOwned::to_owned),
        res_ref:          first_text(&root.root, &["ResRef"]).map(ToOwned::to_owned),
        tag:              first_text(&root.root, &["Tag"]).map(ToOwned::to_owned),
        localized_name:   first_localized(&root.root, &["LocName", "LocalizedName", "Name"]),
        appearance:       first_integer(&root.root, &["Appearance", "AppearanceType"]),
        faction:          first_integer(&root.root, &["Faction"]),
        trigger_type:     first_integer(&root.root, &["TriggerType"]),
    }
}

fn collect_lists(
    structure: &GffStruct,
    prefix: &[GffPathSegment],
    kind: WorldKind,
    identities: &RefCell<StableIdentityStore>,
) -> Vec<WorldListView> {
    let mut lists = Vec::new();
    for (label, field) in structure.fields() {
        let mut field_segments = prefix.to_vec();
        field_segments.push(GffPathSegment::Field(label.clone()));
        match field.value() {
            GffValue::List(entries) => {
                let list_path = path_from_segments(&field_segments);
                let ids = identities
                    .borrow_mut()
                    .ids_for(kind.label(), &list_path, entries);
                let records = entries
                    .iter()
                    .enumerate()
                    .map(|(index, entry)| {
                        let mut entry_segments = field_segments.clone();
                        entry_segments.push(GffPathSegment::ListIndex(index));
                        WorldRecordView {
                            id: ids
                                .get(index)
                                .cloned()
                                .unwrap_or_else(|| format!("{}:{index}", kind.label())),
                            index,
                            struct_id: entry.id,
                            list_path: list_path.clone(),
                            path: path_from_segments(&entry_segments),
                            fields: project_struct_fields(entry, &entry_segments),
                            raw: entry.clone(),
                        }
                    })
                    .collect();
                lists.push(WorldListView {
                    path: list_path,
                    label: label.clone(),
                    records,
                });
                for (index, entry) in entries.iter().enumerate() {
                    let mut entry_segments = field_segments.clone();
                    entry_segments.push(GffPathSegment::ListIndex(index));
                    lists.extend(collect_lists(entry, &entry_segments, kind, identities));
                }
            }
            GffValue::Struct(child) => {
                lists.extend(collect_lists(child, &field_segments, kind, identities));
            }
            _ => {}
        }
    }
    lists
}

fn project_struct_fields(structure: &GffStruct, prefix: &[GffPathSegment]) -> Vec<SemanticField> {
    let mut fields = Vec::new();
    for (label, field) in structure.fields() {
        let mut segments = prefix.to_vec();
        segments.push(GffPathSegment::Field(label.clone()));
        let path = path_from_segments(&segments);
        fields.push(SemanticField {
            path:  path.clone(),
            label: label.clone(),
            kind:  field.kind(),
            value: field.value().clone(),
        });
        match field.value() {
            GffValue::Struct(child) => fields.extend(project_struct_fields(child, &segments)),
            GffValue::List(entries) => {
                for (index, entry) in entries.iter().enumerate() {
                    let mut entry_segments = segments.clone();
                    entry_segments.push(GffPathSegment::ListIndex(index));
                    fields.extend(project_struct_fields(entry, &entry_segments));
                }
            }
            _ => {}
        }
    }
    fields
}

fn list_at<'a>(root: &'a GffRoot, path: &GffPath) -> Option<&'a Vec<GffStruct>> {
    let field = field_at(root, path)?;
    match field.value() {
        GffValue::List(values) => Some(values),
        _ => None,
    }
}

fn next_struct_id(entries: &[GffStruct]) -> i32 {
    entries
        .iter()
        .map(|entry| entry.id)
        .max()
        .unwrap_or(-1)
        .saturating_add(1)
}

fn diagnostics_for(kind: WorldKind, root: &GffRoot) -> Vec<GffDiagnostic> {
    let mut diagnostics = Vec::new();
    if !root.file_type.eq_ignore_ascii_case(kind.file_type()) {
        diagnostics.push(
            GffDiagnostic::error(
                format!("{}.fileType", kind.key()),
                format!(
                    "expected file type {:?}, found {:?}",
                    kind.file_type(),
                    root.file_type
                ),
            )
            .at_path(GffPath::root()),
        );
    }
    diagnostics.extend(duplicate_list_ids(root));
    match kind {
        WorldKind::Ute => diagnostics.extend(ute_diagnostics(root)),
        WorldKind::Utm => diagnostics.extend(utm_diagnostics(root)),
        WorldKind::Utt => diagnostics.extend(utt_diagnostics(root)),
        WorldKind::Uts => diagnostics.extend(uts_diagnostics(root)),
        WorldKind::Utd | WorldKind::Utp | WorldKind::Utw => {}
    }
    diagnostics
}

fn duplicate_list_ids(root: &GffRoot) -> Vec<GffDiagnostic> {
    let mut diagnostics = Vec::new();
    for list in collect_list_values(&root.root, &[]) {
        let (path, entries) = list;
        let mut ids = BTreeSet::new();
        for entry in entries {
            if !ids.insert(entry.id) {
                diagnostics.push(
                    GffDiagnostic::warning(
                        "gff.list.duplicateStructId",
                        format!(
                            "list contains duplicate struct id {}; authored rows were preserved",
                            entry.id
                        ),
                    )
                    .at_path(path.clone()),
                );
            }
        }
    }
    diagnostics
}

fn collect_list_values<'a>(
    structure: &'a GffStruct,
    prefix: &[GffPathSegment],
) -> Vec<(GffPath, &'a Vec<GffStruct>)> {
    let mut lists = Vec::new();
    for (label, field) in structure.fields() {
        let mut segments = prefix.to_vec();
        segments.push(GffPathSegment::Field(label.clone()));
        match field.value() {
            GffValue::List(entries) => {
                lists.push((path_from_segments(&segments), entries));
                for (index, entry) in entries.iter().enumerate() {
                    let mut child = segments.clone();
                    child.push(GffPathSegment::ListIndex(index));
                    lists.extend(collect_list_values(entry, &child));
                }
            }
            GffValue::Struct(child) => lists.extend(collect_list_values(child, &segments)),
            _ => {}
        }
    }
    lists
}

fn ute_diagnostics(root: &GffRoot) -> Vec<GffDiagnostic> {
    let mut diagnostics = Vec::new();
    let list_label = find_label(root, &["CreatureList", "Creature List", "Creatures"]);
    if let Some(label) = list_label
        && let Some(field) = root.root.get_field(&label)
    {
        if field.kind() != GffFieldKind::List {
            diagnostics.push(
                GffDiagnostic::error(
                    "ute.creatureListType",
                    format!("{label} must be a GFF list, found {:?}", field.kind()),
                )
                .at_path(GffPath::field(label.clone())),
            );
        } else if let GffValue::List(entries) = field.value() {
            for (index, entry) in entries.iter().enumerate() {
                if first_text(entry, &["ResRef", "TemplateResRef", "Creature"]).is_none() {
                    diagnostics.push(
                        GffDiagnostic::warning(
                            "ute.creature.resRefMissing",
                            format!("encounter creature row {index} has no UTC ResRef"),
                        )
                        .at_path(
                            GffPath::field(label.clone())
                                .push_list_index(index)
                                .push_field("ResRef"),
                        ),
                    );
                }
            }
        }
    }
    if let (Some(min), Some(max)) = (
        first_integer(&root.root, &["MinCreatures", "MinCreature"]),
        first_integer(&root.root, &["MaxCreatures", "MaxCreature"]),
    ) && min > max
    {
        diagnostics.push(
            GffDiagnostic::warning(
                "ute.creatureCount.invalidRange",
                format!("minimum creature count {min} exceeds maximum {max}"),
            )
            .at_path(GffPath::field("MinCreatures")),
        );
    }
    diagnostics
}

fn utm_diagnostics(root: &GffRoot) -> Vec<GffDiagnostic> {
    let mut diagnostics = Vec::new();
    if let Some(field) = root.root.get_field("StoreList")
        && field.kind() != GffFieldKind::List
    {
        diagnostics.push(
            GffDiagnostic::error(
                "utm.storeListType",
                format!("StoreList must be a GFF list, found {:?}", field.kind()),
            )
            .at_path(GffPath::field("StoreList")),
        );
    }
    diagnostics
}

fn utt_diagnostics(root: &GffRoot) -> Vec<GffDiagnostic> {
    let mut diagnostics = Vec::new();
    match root
        .root
        .get_field("TriggerType")
        .map(|field| field.value())
    {
        None => diagnostics.push(
            GffDiagnostic::warning(
                "utt.triggerType.missing",
                "TriggerType is missing; the trigger is treated as generic",
            )
            .at_path(GffPath::field("TriggerType")),
        ),
        Some(value) if integer_value(value).is_none() => diagnostics.push(
            GffDiagnostic::error(
                "utt.triggerType.type",
                format!("TriggerType must be numeric, found {:?}", value.kind()),
            )
            .at_path(GffPath::field("TriggerType")),
        ),
        Some(value) => {
            if let Some(value) = integer_value(value)
                && !(0..=2).contains(&value)
            {
                diagnostics.push(
                    GffDiagnostic::warning(
                        "utt.triggerType.unknown",
                        format!("trigger type {value} is outside generic/transition/trap"),
                    )
                    .at_path(GffPath::field("TriggerType")),
                );
            }
        }
    }
    diagnostics
}

fn uts_diagnostics(root: &GffRoot) -> Vec<GffDiagnostic> {
    let mut diagnostics = Vec::new();
    match find_label(root, &["Sounds", "SoundList", "SoundListEntries"]) {
        None => diagnostics.push(
            GffDiagnostic::warning(
                "uts.playlist.missing",
                "sound blueprint has no authored sound list",
            )
            .at_path(GffPath::field("Sounds")),
        ),
        Some(label) => match root.root.get_field(&label).map(|field| field.value()) {
            Some(GffValue::List(entries)) if entries.is_empty() => diagnostics.push(
                GffDiagnostic::warning(
                    "uts.playlist.empty",
                    "sound blueprint has no playable sound resources",
                )
                .at_path(GffPath::field(label)),
            ),
            Some(value) if value.kind() != GffFieldKind::List => diagnostics.push(
                GffDiagnostic::error(
                    "uts.playlist.type",
                    format!("{label} must be a GFF list, found {:?}", value.kind()),
                )
                .at_path(GffPath::field(label)),
            ),
            _ => {}
        },
    }
    if let (Some(min), Some(max)) = (
        first_integer(&root.root, &["MinDistance"]),
        first_integer(&root.root, &["MaxDistance"]),
    ) && min > max
    {
        diagnostics.push(
            GffDiagnostic::warning(
                "uts.distance.invalidRange",
                format!("minimum distance {min} exceeds maximum {max}"),
            )
            .at_path(GffPath::field("MinDistance")),
        );
    }
    diagnostics
}

fn find_label(root: &GffRoot, labels: &[&str]) -> Option<String> {
    root.root.fields().iter().find_map(|(label, _)| {
        labels
            .iter()
            .any(|wanted| label.eq_ignore_ascii_case(wanted))
            .then(|| label.clone())
    })
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use serde_json::Value;

    use super::*;
    use crate::gff::{GffCExoLocString, gff_root_to_json, gff_root_to_json_bytes, write_gff_root};

    fn fixture(kind: WorldKind) -> GffRoot {
        let mut root = GffRoot::new(kind.file_type());
        root.put_value("TemplateResRef", GffValue::ResRef("demo_blueprint".into()))
            .expect("template");
        root.put_value("Tag", GffValue::CExoString("demo_tag".into()))
            .expect("tag");
        root.put_value(
            "LocName",
            GffValue::CExoLocString(GffCExoLocString {
                str_ref: 123,
                entries: vec![(0, "Demo".into()), (2, "Deux".into())],
            }),
        )
        .expect("name");
        let mut nested = GffStruct::new(7);
        nested
            .put_value("UnknownValue", GffValue::Int64(-44))
            .expect("unknown");
        let mut list_entry = GffStruct::new(10);
        list_entry
            .put_value("ResRef", GffValue::ResRef("child".into()))
            .expect("child resref");
        list_entry
            .put_value("Nested", GffValue::Struct(nested))
            .expect("nested");
        root.put_value(
            "ExtensionList",
            GffValue::List(vec![list_entry, GffStruct::new(11)]),
        )
        .expect("list");
        root
    }

    fn binary(root: &GffRoot) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        write_gff_root(&mut bytes, root, NwnTextContext::english()).expect("binary");
        bytes.into_inner()
    }

    #[test]
    fn binary_and_json_sources_have_equivalent_native_roots_and_exact_noop_bytes() {
        let root = fixture(WorldKind::Utd);
        let binary = binary(&root);
        let json = gff_root_to_json_bytes(&root).expect("json");
        let json_with_prefix = (*b" \n").into_iter().chain(json).collect::<Vec<_>>();

        let binary_document =
            UtdDocument::from_bytes(&binary, NwnTextContext::english()).expect("parse binary");
        let json_document = UtdDocument::from_bytes(&json_with_prefix, NwnTextContext::english())
            .expect("parse json");
        let mut binary_json =
            gff_root_to_json(binary_document.root()).expect("binary semantic root");
        let mut json_json = gff_root_to_json(json_document.root()).expect("json semantic root");
        strip_native_text(&mut binary_json);
        strip_native_text(&mut json_json);
        assert_eq!(binary_json, json_json);
        assert_eq!(binary_document.to_bytes().expect("binary noop"), binary);
        assert_eq!(
            json_document.to_bytes().expect("json noop"),
            json_with_prefix
        );
    }

    fn strip_native_text(value: &mut Value) {
        match value {
            Value::Object(object) => {
                object.remove("nativeText");
                for value in object.values_mut() {
                    strip_native_text(value);
                }
            }
            Value::Array(values) => {
                for value in values {
                    strip_native_text(value);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn typed_edit_returns_inverse_and_restores_order_unknowns_and_bytes() {
        let root = fixture(WorldKind::Utp);
        let json = gff_root_to_json_bytes(&root).expect("json");
        let mut document = UtpDocument::from_bytes(&json, NwnTextContext::english()).expect("UTP");
        let original_root = document.root().clone();
        let original_bytes = document.to_bytes().expect("bytes");
        let result = document
            .apply_edit(WorldEdit::SetFieldAt {
                path:  GffPath::field("Tag"),
                value: GffValue::CExoString("edited".into()),
            })
            .expect("edit");
        assert!(document.is_dirty());
        document.apply_inverse(&result.inverse).expect("inverse");
        assert_eq!(document.root(), &original_root);
        assert_eq!(document.to_bytes().expect("restored bytes"), original_bytes);
        let fields = document.projection().fields;
        assert!(fields.iter().any(|field| field.label == "UnknownValue"));
        let projection = document.projection();
        let list = projection
            .lists
            .iter()
            .find(|list| list.label == "ExtensionList")
            .expect("extension list");
        assert_eq!(
            list.records.first().map(|record| record.struct_id),
            Some(10)
        );
        assert_eq!(list.records.get(1).map(|record| record.struct_id), Some(11));
    }

    #[test]
    fn list_edits_allocate_ids_and_are_undoable() {
        let mut root = GffRoot::new(UTS_FILE_TYPE);
        let mut first = GffStruct::new(20);
        first
            .put_value("Sound", GffValue::ResRef("first".into()))
            .expect("sound");
        root.put_value("Sounds", GffValue::List(vec![first]))
            .expect("sounds");
        let mut document =
            UtsDocument::from_root(root, GffSourceEncoding::Json, NwnTextContext::english())
                .expect("UTS");
        let result = document
            .apply_edit(WorldEdit::DuplicateListEntry {
                path:        GffPath::field("Sounds"),
                index:       0,
                destination: None,
            })
            .expect("duplicate");
        let entries = match document
            .root()
            .root
            .get_field("Sounds")
            .expect("sounds")
            .value()
        {
            GffValue::List(entries) => entries,
            _ => panic!("list"),
        };
        assert_eq!(entries.len(), 2);
        let (first, second) = entries
            .first()
            .zip(entries.get(1))
            .unwrap_or_else(|| panic!("duplicated entries should exist"));
        assert_ne!(first.id, second.id);
        document.apply_inverse(&result.inverse).expect("undo");
        assert_eq!(
            document
                .projection()
                .lists
                .first()
                .map(|list| list.records.len()),
            Some(1)
        );
    }

    #[test]
    fn complete_list_reorder_is_native_transactional_and_undoable() {
        let mut root = GffRoot::new(UTS_FILE_TYPE);
        let entries = ["first", "second", "third"]
            .into_iter()
            .enumerate()
            .map(|(id, sound)| {
                let struct_id = i32::try_from(id).expect("fixture struct ID fits i32");
                let mut entry = GffStruct::new(struct_id);
                entry
                    .put_value("Sound", GffValue::ResRef(sound.to_string()))
                    .expect("sound");
                entry
            })
            .collect();
        root.put_value("Sounds", GffValue::List(entries))
            .expect("sounds");
        let mut document =
            UtsDocument::from_root(root, GffSourceEncoding::Json, NwnTextContext::english())
                .expect("UTS");
        let original = document.root().clone();
        let result = document
            .apply_edit(WorldEdit::ReorderList {
                path:  GffPath::field("Sounds"),
                order: vec![2, 0, 1],
            })
            .expect("reorder");
        let reordered = match document
            .root()
            .root
            .get_field("Sounds")
            .expect("sounds")
            .value()
        {
            GffValue::List(entries) => entries
                .iter()
                .map(|entry| {
                    entry
                        .get_field("Sound")
                        .and_then(|field| match field.value() {
                            GffValue::ResRef(value) => Some(value.clone()),
                            _ => None,
                        })
                        .expect("sound field")
                })
                .collect::<Vec<_>>(),
            _ => panic!("sounds list"),
        };
        assert_eq!(reordered, ["third", "first", "second"]);
        document
            .apply_inverse(&result.inverse)
            .expect("undo reorder");
        assert_eq!(document.root(), &original);

        let invalid = document.apply_edit(WorldEdit::ReorderList {
            path:  GffPath::field("Sounds"),
            order: vec![0, 0, 1],
        });
        assert!(invalid.is_err());
        assert_eq!(document.root(), &original);
    }

    #[test]
    fn constructors_use_native_field_kinds_and_diagnostics_are_non_destructive() {
        let document =
            UtdDocument::new_blueprint(GffSourceEncoding::Json, "door_demo", "Door", 4, 2)
                .expect("UTD constructor");
        assert!(matches!(
            document
                .root()
                .root
                .get_field("Appearance")
                .expect("appearance")
                .value(),
            GffValue::Dword(4)
        ));
        assert!(matches!(
            document.root().root.get_field("TemplateResRef").expect("resref").value(),
            GffValue::ResRef(value) if value == "door_demo"
        ));

        let mut sound = UtsDocument::new_blueprint(GffSourceEncoding::Json, "sound_demo", "Sound")
            .expect("UTS constructor");
        let root_before = sound.root().clone();
        sound
            .root_mut()
            .put_value("MinDistance", GffValue::Dword(20))
            .expect("min");
        sound
            .root_mut()
            .put_value("MaxDistance", GffValue::Dword(10))
            .expect("max");
        assert!(
            sound
                .diagnostics()
                .iter()
                .any(|diagnostic| diagnostic.code == "uts.distance.invalidRange")
        );
        assert_ne!(sound.root(), &root_before);

        let trigger =
            UttDocument::new_blueprint(GffSourceEncoding::Json, "trigger_demo", "Trigger", 1, 2, 9)
                .expect("UTT constructor");
        assert!(
            trigger
                .diagnostics()
                .iter()
                .any(|diagnostic| diagnostic.code == "utt.triggerType.unknown")
        );
    }

    #[test]
    fn typed_constructor_request_authors_native_rows_without_wire_values() {
        let mut creature = GffStruct::new(42);
        creature
            .put_value("ResRef", GffValue::ResRef("orc".into()))
            .expect("creature resref");
        creature
            .put_value("CR", GffValue::Float(2.0))
            .expect("creature cr");
        let request = WorldConstructorRequest::new()
            .with_res_ref("encounter_demo")
            .with_name("Encounter")
            .with_faction(3)
            .with_creatures(vec![creature.clone()]);
        let document = UteDocument::from_constructor_request(GffSourceEncoding::Json, request)
            .expect("typed request");
        assert!(matches!(
            document
                .root()
                .root
                .get_field("TemplateResRef")
                .expect("template")
                .value(),
            GffValue::ResRef(value) if value == "encounter_demo"
        ));
        let entries = match document
            .root()
            .root
            .get_field("CreatureList")
            .expect("creatures")
            .value()
        {
            GffValue::List(entries) => entries,
            _ => panic!("creatures list"),
        };
        assert_eq!(entries, &[creature]);
    }
}

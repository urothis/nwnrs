//! Native semantics for legacy GUI (`GUI `) GFF resources.

use std::collections::BTreeSet;

use crate::{
    encoding::NwnTextContext,
    gff::{
        GffDiagnostic, GffDocument, GffEdit, GffEditResult, GffFieldKind, GffInverse, GffPath,
        GffResourceResolver, GffRoot, GffSourceEncoding, GffStruct, GffValue,
        semantic::{
            LocalizedString, SemanticError, SemanticField, SemanticGffDocument,
            SemanticResourceReference, StableId, StructuredConstructorRequest, StructuredDocument,
            StructuredEdit, StructuredKind, StructuredProjection, apply_field_values, field_at,
            first_integer, first_localized, first_text, gff_result, struct_at,
        },
    },
};

/// Canonical GUI GFF file type.
pub const GUI_FILE_TYPE: &str = "GUI ";
/// NWN resource-table id for GUI resources.
pub const GUI_RESOURCE_TYPE: u16 = 2047;

/// Stable identity assigned to the authored root control.
///
/// GUI files store the root control as the document root structure rather than
/// as a row in `Obj_ChildList`. A fixed identity lets callers address that
/// control with the same ID-based edit vocabulary used for descendants.
pub const GUI_ROOT_ID: &str = "gui-root";

/// A transformed, axis-aligned GUI control rectangle.
///
/// The coordinates are in the same center-relative layout units as the authored
/// `Obj_X`/`Obj_Y` fields. `width` and `height` are retained after rotation so
/// callers can draw a conservative selection rectangle without duplicating the
/// hierarchy transform calculation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GuiBounds {
    /// Left edge of the effective rectangle.
    pub left:   f64,
    /// Top edge of the effective rectangle.
    pub top:    f64,
    /// Right edge of the effective rectangle.
    pub right:  f64,
    /// Bottom edge of the effective rectangle.
    pub bottom: f64,
    /// Width of the effective rectangle.
    pub width:  f64,
    /// Height of the effective rectangle.
    pub height: f64,
}

impl GuiBounds {
    const ZERO: Self = Self {
        left:   0.0,
        top:    0.0,
        right:  0.0,
        bottom: 0.0,
        width:  0.0,
        height: 0.0,
    };
}

/// Root window-anchor metadata authored on the GUI root control.
///
/// The native GUI renderer does not add this anchor to model transforms. It is
/// metadata for the client window and is exposed separately so a frontend
/// cannot accidentally move the root panel off screen while still preserving
/// the authored values.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GuiRootAnchor {
    /// Authored root X anchor.
    pub x:      Option<f64>,
    /// Authored root Y anchor.
    pub y:      Option<f64>,
    /// Authored root width, when present.
    pub width:  Option<f64>,
    /// Authored root height, when present.
    pub height: Option<f64>,
}

/// State/animation row authored by a GUI control.
///
/// State rows are kept as native structures. The state dialect varies between
/// game versions; exposing their direct typed fields gives a frontend useful
/// names while retaining every extension field in `raw`.
#[derive(Debug, Clone, PartialEq)]
pub struct GuiStateView {
    /// Stable state identity.
    pub id:     StableId,
    /// Exact path to the state row.
    pub path:   GffPath,
    /// Authored row index.
    pub index:  usize,
    /// Best-effort state name.
    pub name:   Option<String>,
    /// Numeric state identifier, when authored.
    pub state:  Option<i64>,
    /// Direct state fields in authored order.
    pub fields: Vec<SemanticField>,
    /// Exact state structure, including unknown fields.
    pub raw:    GffStruct,
}

/// Alias for older editor clients.
pub type GuiSourceEncoding = GffSourceEncoding;

/// One GUI control projection.
#[derive(Debug, Clone, PartialEq)]
pub struct GuiControlView {
    /// Stable ID within this document.
    pub id:               StableId,
    /// Exact source path to this control structure.
    pub path:             GffPath,
    /// Authored list index.
    pub index:            usize,
    /// Path to the list which owns this control, or `None` for the root.
    pub list_path:        Option<GffPath>,
    /// Parent control identity, or `None` for the authored root.
    pub parent_id:        Option<StableId>,
    /// Hierarchy depth, with the root at zero.
    pub depth:            usize,
    /// Whether this view is the authored root control.
    pub is_root:          bool,
    /// GFF struct ID.
    pub struct_id:        i32,
    /// Control type, when authored.
    pub control_type:     Option<i64>,
    /// Authored tag.
    pub tag:              Option<String>,
    /// Localized caption.
    pub caption:          Option<LocalizedString>,
    /// Position/size fields.
    pub x:                Option<f64>,
    /// Y position.
    pub y:                Option<f64>,
    /// Width.
    pub width:            Option<f64>,
    /// Height.
    pub height:           Option<f64>,
    /// Z/render-order coordinate.
    pub z:                Option<f64>,
    /// Optional explicit render layer.
    pub layer:            Option<i64>,
    /// GUI model/resource reference.
    pub res_ref:          Option<String>,
    /// Parent model hook name.
    pub hook:             Option<String>,
    /// Whether edits to this control are locked by authored metadata.
    pub locked:           bool,
    /// Optional X scale.
    pub scale_x:          Option<f64>,
    /// Optional Y scale.
    pub scale_y:          Option<f64>,
    /// Optional clockwise rotation in authored radians.
    pub rotation:         Option<f64>,
    /// Caption font/resource name.
    pub font:             Option<String>,
    /// Caption/text color in its authored native shape.
    pub color:            Option<GffValue>,
    /// Caption/text alignment in its authored native shape.
    pub alignment:        Option<GffValue>,
    /// State/animation rows authored by this control.
    pub states:           Vec<GuiStateView>,
    /// Descendant control identities in authored order.
    pub children:         Vec<StableId>,
    /// Effective hierarchical, axis-aligned bounds.
    pub effective_bounds: GuiBounds,
    /// Complete fields.
    pub fields:           Vec<SemanticField>,
    /// Exact row.
    pub raw:              GffStruct,
}

/// Complete GUI projection.
#[derive(Debug, Clone, PartialEq)]
pub struct GuiProjection {
    /// Generic recursive projection.
    pub core:        StructuredProjection,
    /// Flattened controls.
    pub controls:    Vec<GuiControlView>,
    /// Identity of the authored root control.
    pub root_id:     StableId,
    /// Authored root window anchor, kept separate from model transforms.
    pub root_anchor: GuiRootAnchor,
    /// Top-level controls (normally exactly the authored root).
    pub roots:       Vec<StableId>,
    /// All fields.
    pub fields:      Vec<SemanticField>,
    /// Diagnostics.
    pub diagnostics: Vec<GffDiagnostic>,
    /// Exact root.
    pub root:        GffRoot,
}

/// GUI edit vocabulary.
#[derive(Debug, Clone, PartialEq)]
pub enum GuiEdit {
    /// Generic field/list edit.
    Generic(StructuredEdit),
    /// Set a control field.
    SetControlField {
        /// Controls list path.
        list_path: GffPath,
        /// Control index.
        index:     usize,
        /// Field label.
        label:     String,
        /// Native value.
        value:     GffValue,
    },
    /// Set one control field by stable control identity.
    ///
    /// The authored field label is resolved case-insensitively, but the
    /// original spelling and field kind are retained. A missing field is
    /// inserted with the label and value, just like a generic GFF field
    /// edit.
    SetControlFieldById {
        /// Stable control identity.
        control_id: String,
        /// Authored field label, or the label to insert when absent.
        label:      String,
        /// Replacement value.
        value:      GffValue,
    },
    /// Set both authored position coordinates in one transaction.
    SetControlPosition {
        /// Stable control identity.
        control_id: String,
        /// New center-relative X coordinate.
        x:          f64,
        /// New center-relative Y coordinate.
        y:          f64,
    },
    /// Translate one or more controls in one transaction.
    TranslateControls {
        /// Stable control identities.
        control_ids: Vec<String>,
        /// X delta in layout units.
        dx:          f64,
        /// Y delta in layout units.
        dy:          f64,
    },
    /// Move one control.
    MoveControl {
        /// List path.
        list_path: GffPath,
        /// Source index.
        from:      usize,
        /// Destination index after removal.
        to:        usize,
    },
    /// Add a control.
    AddControl {
        /// List path.
        list_path: GffPath,
        /// Insertion index.
        index:     Option<usize>,
        /// Native control row.
        control:   GffStruct,
    },
    /// Remove a control.
    RemoveControl {
        /// List path.
        list_path: GffPath,
        /// Control index.
        index:     usize,
    },
    /// Duplicate a control.
    DuplicateControl {
        /// List path.
        list_path:   GffPath,
        /// Source index.
        index:       usize,
        /// Destination index.
        destination: Option<usize>,
    },
    /// Add a complete control subtree under a parent control.
    AddControlById {
        /// Parent identity, or `None` for the authored root.
        parent_id: Option<String>,
        /// Optional child insertion position.
        index:     Option<usize>,
        /// Complete native control subtree. `None` requests the canonical
        /// native panel template.
        control:   Option<GffStruct>,
    },
    /// Remove a complete control subtree by stable identity.
    RemoveControlById {
        /// Stable control identity.
        control_id: String,
    },
    /// Duplicate a complete control subtree under a parent control.
    DuplicateControlById {
        /// Stable source control identity.
        control_id: String,
        /// Destination parent identity, or `None` for the root.
        parent_id:  Option<String>,
        /// Optional child insertion position.
        index:      Option<usize>,
    },
    /// Move a complete control subtree under a parent control.
    MoveControlById {
        /// Stable source control identity.
        control_id: String,
        /// Destination parent identity, or `None` for the root.
        parent_id:  Option<String>,
        /// Destination child position.
        index:      usize,
    },
    /// Low-level GFF edit.
    Raw(GffEdit),
}

/// Source-aware GUI document.
#[derive(Debug, Clone)]
pub struct GuiDocument(StructuredDocument);

impl GuiDocument {
    /// Parses binary or JSON GUI bytes.
    pub fn from_bytes(
        bytes: impl AsRef<[u8]>,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        StructuredDocument::from_bytes(StructuredKind::Gui, bytes, context).map(Self)
    }

    /// Parses GUI bytes while asserting the source encoding supplied by the
    /// package/editor boundary.
    pub fn from_bytes_with_context(
        bytes: impl AsRef<[u8]>,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        let document = Self::from_bytes(bytes, context)?;
        if document.encoding() != encoding {
            return Err(SemanticError::new(format!(
                "GUI source encoding is {}, expected {}",
                document.encoding(),
                encoding
            )));
        }
        Ok(document)
    }

    /// Creates a GUI around a native root.
    pub fn from_root(
        root: GffRoot,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        StructuredDocument::from_root(StructuredKind::Gui, root, encoding, context).map(Self)
    }

    /// Context-aware constructor retained for migrating adapters.
    pub fn from_root_with_context_and_root(
        root: GffRoot,
        encoding: GffSourceEncoding,
        context: NwnTextContext,
        _source_root: Option<&std::path::Path>,
    ) -> Result<Self, SemanticError> {
        Self::from_root(root, encoding, context)
    }

    /// Creates a neutral GUI.
    pub fn new(
        encoding: GffSourceEncoding,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        StructuredDocument::new(StructuredKind::Gui, encoding, context).map(Self)
    }

    /// Creates from a typed constructor request.
    pub fn from_constructor_request(
        encoding: GffSourceEncoding,
        request: StructuredConstructorRequest,
        context: NwnTextContext,
    ) -> Result<Self, SemanticError> {
        StructuredDocument::from_constructor_request(
            StructuredKind::Gui,
            encoding,
            request,
            context,
        )
        .map(Self)
    }

    /// Returns source-aware document.
    #[must_use]
    pub fn document(&self) -> &GffDocument {
        self.0.document()
    }

    /// Returns mutable source-aware document.
    pub fn document_mut(&mut self) -> &mut GffDocument {
        self.0.document_mut()
    }

    /// Returns root.
    #[must_use]
    pub fn root(&self) -> &GffRoot {
        self.0.root()
    }

    /// Returns mutable root.
    pub fn root_mut(&mut self) -> &mut GffRoot {
        self.0.root_mut()
    }

    /// Returns encoding.
    #[must_use]
    pub const fn encoding(&self) -> GffSourceEncoding {
        self.0.encoding()
    }

    /// Changes requested encoding.
    pub fn set_encoding(&mut self, encoding: GffSourceEncoding) {
        self.0.set_encoding(encoding);
    }

    /// Returns dirty state.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.0.is_dirty()
    }

    /// Validates only the non-negotiable GUI file type.
    pub fn validate_for_save(&self) -> Result<(), SemanticError> {
        self.0.validate_for_save()
    }

    /// Serializes in requested encoding.
    pub fn to_bytes(&self) -> Result<Vec<u8>, SemanticError> {
        self.0.to_bytes()
    }

    /// Serializes in explicit encoding.
    pub fn to_bytes_as(&self, encoding: GffSourceEncoding) -> Result<Vec<u8>, SemanticError> {
        self.0.to_bytes_as(encoding)
    }

    /// Marks persisted bytes clean.
    pub fn mark_saved(
        &mut self,
        bytes: impl AsRef<[u8]>,
        encoding: GffSourceEncoding,
    ) -> Result<(), SemanticError> {
        self.0.mark_saved(bytes, encoding)
    }

    /// Reverts source baseline.
    pub fn revert(&mut self) -> Result<(), SemanticError> {
        self.0.revert()
    }

    /// Replaces root.
    pub fn replace_root(&mut self, root: GffRoot) -> Result<(), SemanticError> {
        self.0.replace_root(root)
    }

    /// Applies typed GUI edit.
    pub fn apply_edit(&mut self, edit: GuiEdit) -> Result<GffEditResult, SemanticError> {
        match edit {
            GuiEdit::Generic(edit) => self.0.apply_edit(edit),
            GuiEdit::Raw(edit) => gff_result(self.0.document_mut().apply_edit(edit)),
            GuiEdit::SetControlField {
                list_path,
                index,
                label,
                value,
            } => self.0.apply_edit(StructuredEdit::SetListEntryField {
                list_path,
                index,
                label,
                value,
            }),
            GuiEdit::SetControlFieldById {
                control_id,
                label,
                value,
            } => self.apply_control_field_by_id(&control_id, &label, value),
            GuiEdit::SetControlPosition {
                control_id,
                x,
                y,
            } => self.set_control_position(&control_id, x, y),
            GuiEdit::TranslateControls {
                control_ids,
                dx,
                dy,
            } => self.translate_controls(&control_ids, dx, dy),
            GuiEdit::MoveControl {
                list_path,
                from,
                to,
            } => self.0.apply_edit(StructuredEdit::MoveListEntry {
                path: list_path,
                from,
                to,
            }),
            GuiEdit::AddControl {
                list_path,
                index,
                control,
            } => self.0.apply_edit(StructuredEdit::InsertListEntry {
                path:  list_path,
                index: index.unwrap_or(usize::MAX),
                entry: control,
            }),
            GuiEdit::RemoveControl {
                list_path,
                index,
            } => self.0.apply_edit(StructuredEdit::RemoveListEntry {
                path: list_path,
                index,
            }),
            GuiEdit::DuplicateControl {
                list_path,
                index,
                destination,
            } => self.0.apply_edit(StructuredEdit::DuplicateListEntry {
                path: list_path,
                index,
                destination,
            }),
            GuiEdit::AddControlById {
                parent_id,
                index,
                control,
            } => self.add_control(&parent_id, index, control),
            GuiEdit::RemoveControlById {
                control_id,
            } => self.remove_control(&control_id),
            GuiEdit::DuplicateControlById {
                control_id,
                parent_id,
                index,
            } => self.duplicate_control(&control_id, &parent_id, index),
            GuiEdit::MoveControlById {
                control_id,
                parent_id,
                index,
            } => self.move_control(&control_id, &parent_id, index),
        }
    }

    fn apply_control_field_by_id(
        &mut self,
        control_id: &str,
        label: &str,
        value: GffValue,
    ) -> Result<GffEditResult, SemanticError> {
        let control = self.control(control_id)?;
        if label.trim().is_empty() {
            return Err(SemanticError::new(
                "GUI control field label cannot be empty",
            ));
        }
        let authored_label =
            authored_label(&control.raw, label).unwrap_or_else(|| label.to_string());
        let value = control
            .raw
            .get_field(&authored_label)
            .map(|field| preserve_field_kind(field.kind(), value.clone()))
            .transpose()?
            .unwrap_or(value);
        let edit = GffEdit::SetField {
            path: control.path.push_field(authored_label),
            value,
        };
        self.apply_gff_edits(vec![edit], "Set GUI control field")
    }

    fn set_control_position(
        &mut self,
        control_id: &str,
        x: f64,
        y: f64,
    ) -> Result<GffEditResult, SemanticError> {
        ensure_finite_coordinate(x, "x")?;
        ensure_finite_coordinate(y, "y")?;
        let control = self.control(control_id)?;
        ensure_editable(&control)?;
        let x_edit = coordinate_edit(&control, "x", x)?;
        let y_edit = coordinate_edit(&control, "y", y)?;
        self.apply_gff_edits(vec![x_edit, y_edit], "Set GUI control position")
    }

    fn translate_controls(
        &mut self,
        control_ids: &[String],
        dx: f64,
        dy: f64,
    ) -> Result<GffEditResult, SemanticError> {
        ensure_finite_coordinate(dx, "dx")?;
        ensure_finite_coordinate(dy, "dy")?;
        if control_ids.is_empty() {
            return Err(SemanticError::new(
                "GUI translation requires at least one control",
            ));
        }
        let mut seen = BTreeSet::new();
        let mut edits = Vec::with_capacity(control_ids.len().saturating_mul(2));
        for control_id in control_ids {
            if !seen.insert(control_id) {
                return Err(SemanticError::new(format!(
                    "GUI translation contains duplicate control identity {control_id:?}"
                )));
            }
            let control = self.control(control_id)?;
            ensure_editable(&control)?;
            let x = control.x.ok_or_else(|| {
                SemanticError::new(format!("GUI control {control_id:?} has no X coordinate"))
            })? + dx;
            let y = control.y.ok_or_else(|| {
                SemanticError::new(format!("GUI control {control_id:?} has no Y coordinate"))
            })? + dy;
            edits.push(coordinate_edit(&control, "x", x)?);
            edits.push(coordinate_edit(&control, "y", y)?);
        }
        self.apply_gff_edits(edits, "Translate GUI controls")
    }

    fn add_control(
        &mut self,
        parent_id: &Option<String>,
        index: Option<usize>,
        control: Option<GffStruct>,
    ) -> Result<GffEditResult, SemanticError> {
        let parent = self.parent_control(parent_id.as_deref())?;
        let list_path = child_list_path(self.root(), &parent.path)?;
        let control = match control {
            Some(control) => control,
            None => canonical_gui_control()?,
        };
        let edit = match field_at(self.root(), &list_path).map(|field| field.value()) {
            Some(GffValue::List(_)) | None => {
                if field_at(self.root(), &list_path).is_some() {
                    GffEdit::InsertListEntry {
                        path:  list_path,
                        index: index.unwrap_or(usize::MAX),
                        entry: control,
                    }
                } else {
                    GffEdit::SetField {
                        path:  list_path,
                        value: GffValue::List(vec![control]),
                    }
                }
            }
            Some(value) => {
                return Err(SemanticError::new(format!(
                    "GUI child list at {list_path} has type {:?}, expected list",
                    value.kind()
                )))
            }
        };
        self.apply_gff_edits(vec![edit], "Add GUI control")
    }

    fn remove_control(&mut self, control_id: &str) -> Result<GffEditResult, SemanticError> {
        let control = self.control(control_id)?;
        ensure_not_root(&control, "remove")?;
        let list_path = control
            .list_path
            .clone()
            .ok_or_else(|| SemanticError::new("GUI control has no owning child list"))?;
        self.apply_gff_edits(
            vec![GffEdit::RemoveListEntry {
                path:  list_path,
                index: control.index,
            }],
            "Remove GUI control subtree",
        )
    }

    fn duplicate_control(
        &mut self,
        control_id: &str,
        parent_id: &Option<String>,
        index: Option<usize>,
    ) -> Result<GffEditResult, SemanticError> {
        let source = self.control(control_id)?;
        ensure_not_root(&source, "duplicate")?;
        let parent = self.parent_control(parent_id.as_deref())?;
        ensure_not_descendant_parent(&source, &parent)?;
        let list_path = child_list_path(self.root(), &parent.path)?;
        let mut duplicate = source.raw.clone();
        let mut ids = all_struct_ids(self.root());
        renumber_struct_tree(&mut duplicate, &mut ids)?;
        let edit = match field_at(self.root(), &list_path).map(|field| field.value()) {
            Some(GffValue::List(_)) => GffEdit::InsertListEntry {
                path:  list_path,
                index: index.unwrap_or(usize::MAX),
                entry: duplicate,
            },
            None => GffEdit::SetField {
                path:  list_path,
                value: GffValue::List(vec![duplicate]),
            },
            Some(value) => {
                return Err(SemanticError::new(format!(
                    "GUI child list at {list_path} has type {:?}, expected list",
                    value.kind()
                )))
            }
        };
        self.apply_gff_edits(vec![edit], "Duplicate GUI control subtree")
    }

    fn move_control(
        &mut self,
        control_id: &str,
        parent_id: &Option<String>,
        index: usize,
    ) -> Result<GffEditResult, SemanticError> {
        let source = self.control(control_id)?;
        ensure_not_root(&source, "move")?;
        let projection = self.projection();
        ensure_subtree_editable(&projection, &source)?;
        let parent = self.parent_control(parent_id.as_deref())?;
        ensure_not_descendant_parent(&source, &parent)?;
        let source_list = source
            .list_path
            .clone()
            .ok_or_else(|| SemanticError::new("GUI control has no owning child list"))?;
        let destination_list = child_list_path(self.root(), &parent.path)?;
        if source_list == destination_list {
            return self.apply_gff_edits(
                vec![GffEdit::MoveListEntry {
                    path: source_list,
                    from: source.index,
                    to:   index,
                }],
                "Move GUI control subtree",
            );
        }

        let remove = GffEdit::RemoveListEntry {
            path:  source_list,
            index: source.index,
        };
        let insert = match field_at(self.root(), &destination_list).map(|field| field.value()) {
            Some(GffValue::List(_)) => GffEdit::InsertListEntry {
                path: destination_list,
                index,
                entry: source.raw,
            },
            None => GffEdit::SetField {
                path:  destination_list,
                value: GffValue::List(vec![source.raw]),
            },
            Some(value) => {
                return Err(SemanticError::new(format!(
                    "GUI child list at {destination_list} has type {:?}, expected list",
                    value.kind()
                )))
            }
        };
        self.apply_gff_edits(vec![remove, insert], "Move GUI control subtree")
    }

    fn control(&self, control_id: &str) -> Result<GuiControlView, SemanticError> {
        self.projection()
            .controls
            .into_iter()
            .find(|control| control.id == control_id)
            .ok_or_else(|| SemanticError::new(format!("GUI control {control_id:?} was not found")))
    }

    fn parent_control(&self, parent_id: Option<&str>) -> Result<GuiControlView, SemanticError> {
        match parent_id {
            Some(parent_id) => self.control(parent_id),
            None => self.control(GUI_ROOT_ID),
        }
    }

    fn apply_gff_edits(
        &mut self,
        edits: Vec<GffEdit>,
        label: &str,
    ) -> Result<GffEditResult, SemanticError> {
        if edits.is_empty() {
            return Ok(GffEditResult {
                label:   label.to_string(),
                inverse: GffInverse::default(),
            });
        }
        let mut result = gff_result(self.0.document_mut().apply_edits(edits))?;
        result.label = label.to_string();
        Ok(result)
    }

    /// Applies native inverse.
    pub fn apply_inverse(&mut self, inverse: &GffInverse) -> Result<GffEditResult, SemanticError> {
        self.0.apply_inverse(inverse)
    }

    /// Projects controls and all authored data.
    #[must_use]
    pub fn projection(&self) -> GuiProjection {
        let core = self.0.projection();
        let root = self.root();
        let root_id = GUI_ROOT_ID.to_string();
        let root_anchor = GuiRootAnchor {
            x:      first_number(&root.root, &["Obj_X", "X", "x"]),
            y:      first_number(&root.root, &["Obj_Y", "Y", "y"]),
            width:  first_number(&root.root, &["Obj_Width", "Width", "width"]),
            height: first_number(&root.root, &["Obj_Height", "Height", "height"]),
        };
        let mut controls = Vec::new();
        collect_control_tree(
            &core,
            &root.root,
            &GffPath::root(),
            None,
            0,
            root_id.clone(),
            true,
            None,
            0,
            &mut controls,
        );
        apply_effective_bounds(&mut controls);
        let diagnostics = self.diagnostics();
        GuiProjection {
            root_id,
            root_anchor,
            roots: vec![GUI_ROOT_ID.to_string()],
            fields: core.fields.clone(),
            root: core.root.clone(),
            core,
            controls,
            diagnostics,
        }
    }

    /// Returns non-blocking GUI diagnostics.
    #[must_use]
    pub fn diagnostics(&self) -> Vec<GffDiagnostic> {
        let mut diagnostics = self.0.diagnostics();
        diagnostics.extend(gui_diagnostics(self.root()));
        diagnostics
    }

    /// Returns the authored or canonical kind of a semantic control field.
    pub fn control_field_kind(
        &self,
        control_id: &str,
        label: &str,
    ) -> Result<GffFieldKind, SemanticError> {
        let control = self.control(control_id)?;
        if let Some(field) = control
            .raw
            .fields()
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(label))
            .map(|(_, field)| field)
        {
            return Ok(field.kind());
        }
        canonical_control_field_kind(label).ok_or_else(|| {
            SemanticError::new(format!(
                "GUI field {label:?} is not a known semantic control field; create unknown fields \
                 in Advanced GFF"
            ))
        })
    }

    /// Resolves authored GUI resource references.
    pub fn resolve_references<R: GffResourceResolver>(
        &self,
        resolver: &R,
    ) -> Vec<SemanticResourceReference> {
        self.0.resolve_references(resolver)
    }
}

fn canonical_gui_control() -> Result<GffStruct, SemanticError> {
    let mut control = GffStruct::new(0);
    apply_field_values(
        &mut control,
        [
            ("Obj_Type".to_string(), GffValue::Dword(3)),
            ("Obj_Tag".to_string(), GffValue::CExoString(String::new())),
            ("Obj_X".to_string(), GffValue::Float(0.0)),
            ("Obj_Y".to_string(), GffValue::Float(0.0)),
            ("Obj_ChildList".to_string(), GffValue::List(Vec::new())),
        ],
    )?;
    Ok(control)
}

fn canonical_control_field_kind(label: &str) -> Option<GffFieldKind> {
    match label.to_ascii_lowercase().as_str() {
        "obj_x" | "obj_y" | "obj_z" | "obj_width" | "obj_height" | "obj_scalex" | "obj_scaley"
        | "obj_rotation" => Some(GffFieldKind::Float),
        "obj_type" | "obj_layer" => Some(GffFieldKind::Dword),
        "obj_locked" => Some(GffFieldKind::Byte),
        "obj_resref" | "obj_font" => Some(GffFieldKind::ResRef),
        "obj_tag" | "obj_hook" => Some(GffFieldKind::CExoString),
        "obj_caption" => Some(GffFieldKind::CExoLocString),
        _ => None,
    }
}

impl SemanticGffDocument for GuiDocument {
    fn gff_document(&self) -> &GffDocument {
        self.document()
    }

    fn gff_document_mut(&mut self) -> &mut GffDocument {
        self.document_mut()
    }
}

fn collect_control_tree(
    core: &StructuredProjection,
    structure: &GffStruct,
    path: &GffPath,
    list_path: Option<&GffPath>,
    index: usize,
    id: StableId,
    is_root: bool,
    parent_id: Option<StableId>,
    depth: usize,
    controls: &mut Vec<GuiControlView>,
) {
    let control_index = controls.len();
    controls.push(control_view(
        core,
        structure,
        path,
        list_path,
        index,
        id.clone(),
        is_root,
        parent_id,
        depth,
    ));

    let child_lists = structure
        .fields()
        .iter()
        .filter_map(|(label, field)| {
            if !is_child_list_label(label) {
                return None;
            }
            let GffValue::List(entries) = field.value() else {
                return None;
            };
            let child_list_path = path.clone().push_field(label.clone());
            Some((child_list_path, entries))
        })
        .collect::<Vec<_>>();

    for (child_list_path, entries) in child_lists {
        let mut child_ids = Vec::with_capacity(entries.len());
        for (child_index, child) in entries.iter().enumerate() {
            let child_path = child_list_path.clone().push_list_index(child_index);
            let child_id = control_id_for_path(core, &child_path);
            child_ids.push(child_id.clone());
            collect_control_tree(
                core,
                child,
                &child_path,
                Some(&child_list_path),
                child_index,
                child_id,
                false,
                Some(id.clone()),
                depth.saturating_add(1),
                controls,
            );
        }
        if let Some(control) = controls.get_mut(control_index) {
            control.children.extend(child_ids);
        }
    }
}

fn control_view(
    core: &StructuredProjection,
    structure: &GffStruct,
    path: &GffPath,
    list_path: Option<&GffPath>,
    index: usize,
    id: StableId,
    is_root: bool,
    parent_id: Option<StableId>,
    depth: usize,
) -> GuiControlView {
    GuiControlView {
        id,
        path: path.clone(),
        index,
        list_path: list_path.cloned(),
        parent_id,
        depth,
        is_root,
        struct_id: structure.id,
        control_type: first_integer(structure, &["Obj_Type", "ControlType", "Type"]),
        tag: first_text(structure, &["Obj_Tag", "Tag"]).map(ToOwned::to_owned),
        caption: first_localized(structure, &["Obj_Caption", "Caption", "Text", "Label"]),
        x: first_number(structure, &["Obj_X", "X", "x", "Left"]),
        y: first_number(structure, &["Obj_Y", "Y", "y", "Top"]),
        width: first_number(structure, &["Obj_Width", "Width", "width", "SizeX"]),
        height: first_number(structure, &["Obj_Height", "Height", "height", "SizeY"]),
        z: first_number(structure, &["Obj_Z", "Z", "z", "Depth"]),
        layer: first_integer(structure, &["Obj_Layer", "Layer"]),
        res_ref: first_text(
            structure,
            &["Obj_ResRef", "ResRef", "Model", "Resource", "ResourceRef"],
        )
        .map(ToOwned::to_owned),
        hook: first_text(
            structure,
            &["Obj_Parent_Hook", "ParentHook", "Parent_Hook", "Hook"],
        )
        .map(ToOwned::to_owned),
        locked: first_boolean(structure, &["Obj_Locked", "Locked", "IsLocked"]),
        scale_x: first_number(structure, &["Obj_ScaleX", "ScaleX", "Scale_X"]),
        scale_y: first_number(structure, &["Obj_ScaleY", "ScaleY", "Scale_Y"]),
        rotation: first_number(
            structure,
            &["Obj_Rotation", "Rotation", "Rotate", "Obj_Angle", "Angle"],
        ),
        font: first_text(
            structure,
            &["Obj_Font", "Font", "FontResRef", "AurString_Font"],
        )
        .map(ToOwned::to_owned),
        color: first_value(structure, &["Obj_Color", "Color", "Colour", "TextColor"]),
        alignment: first_value(structure, &["Obj_Alignment", "Alignment", "TextAlignment"]),
        states: state_views(core, structure, path),
        children: Vec::new(),
        effective_bounds: GuiBounds::ZERO,
        fields: direct_fields(structure, path),
        raw: structure.clone(),
    }
}

fn state_views(
    core: &StructuredProjection,
    structure: &GffStruct,
    path: &GffPath,
) -> Vec<GuiStateView> {
    let mut states = Vec::new();
    for (label, field) in structure.fields() {
        if !is_state_list_label(label) {
            continue;
        }
        let GffValue::List(entries) = field.value() else {
            continue;
        };
        let list_path = path.clone().push_field(label.clone());
        for (index, state) in entries.iter().enumerate() {
            let state_path = list_path.clone().push_list_index(index);
            states.push(GuiStateView {
                id: state_id_for_path(core, &state_path),
                path: state_path.clone(),
                index,
                name: first_text(state, &["Name", "Label", "State", "Animation"])
                    .map(ToOwned::to_owned),
                state: first_integer(state, &["State", "Type", "ID", "Index"]),
                fields: direct_fields(state, &state_path),
                raw: state.clone(),
            });
        }
    }
    states
}

fn direct_fields(structure: &GffStruct, path: &GffPath) -> Vec<SemanticField> {
    structure
        .fields()
        .iter()
        .map(|(label, field)| SemanticField {
            path:  path.clone().push_field(label.clone()),
            label: label.clone(),
            kind:  field.kind(),
            value: field.value().clone(),
        })
        .collect()
}

fn control_id_for_path(core: &StructuredProjection, path: &GffPath) -> StableId {
    core.lists
        .iter()
        .flat_map(|list| list.rows.iter())
        .find(|row| row.path == *path)
        .map(|row| row.id.clone())
        .unwrap_or_else(|| format!("gui:{path}"))
}

fn state_id_for_path(core: &StructuredProjection, path: &GffPath) -> StableId {
    core.lists
        .iter()
        .flat_map(|list| list.rows.iter())
        .find(|row| row.path == *path)
        .map(|row| row.id.clone())
        .unwrap_or_else(|| format!("gui:state:{path}"))
}

fn apply_effective_bounds(controls: &mut [GuiControlView]) {
    let by_id = controls
        .iter()
        .enumerate()
        .map(|(index, control)| (control.id.clone(), index))
        .collect::<std::collections::BTreeMap<_, _>>();
    let mut transforms = vec![None; controls.len()];
    let mut visiting = vec![false; controls.len()];
    let resolved = (0..controls.len())
        .map(|index| resolve_transform(index, controls, &by_id, &mut transforms, &mut visiting))
        .collect::<Vec<_>>();
    for (control, transform) in controls.iter_mut().zip(resolved) {
        control.effective_bounds = effective_bounds(control, transform);
    }
}

#[derive(Debug, Clone, Copy)]
struct GuiTransform {
    a:  f64,
    b:  f64,
    c:  f64,
    d:  f64,
    tx: f64,
    ty: f64,
}

impl GuiTransform {
    const IDENTITY: Self = Self {
        a:  1.0,
        b:  0.0,
        c:  0.0,
        d:  1.0,
        tx: 0.0,
        ty: 0.0,
    };

    fn then(self, rhs: Self) -> Self {
        Self {
            a:  self.a * rhs.a + self.c * rhs.b,
            b:  self.b * rhs.a + self.d * rhs.b,
            c:  self.a * rhs.c + self.c * rhs.d,
            d:  self.b * rhs.c + self.d * rhs.d,
            tx: self.a * rhs.tx + self.c * rhs.ty + self.tx,
            ty: self.b * rhs.tx + self.d * rhs.ty + self.ty,
        }
    }
}

fn resolve_transform(
    index: usize,
    controls: &[GuiControlView],
    by_id: &std::collections::BTreeMap<String, usize>,
    transforms: &mut [Option<GuiTransform>],
    visiting: &mut [bool],
) -> GuiTransform {
    let Some(cached_transform) = transforms.get(index) else {
        return GuiTransform::IDENTITY;
    };
    if let Some(transform) = *cached_transform {
        return transform;
    }
    let Some(is_visiting) = visiting.get_mut(index) else {
        return GuiTransform::IDENTITY;
    };
    if *is_visiting {
        return GuiTransform::IDENTITY;
    }
    *is_visiting = true;
    let Some(control) = controls.get(index) else {
        if let Some(is_visiting) = visiting.get_mut(index) {
            *is_visiting = false;
        }
        return GuiTransform::IDENTITY;
    };
    let local = GuiTransform::from_control(control);
    let transform = if control.is_root {
        // Obj_X/Obj_Y on the root are window-anchor metadata, not a model
        // translation.  Rotation and scale remain part of the root geometry.
        GuiTransform {
            tx: 0.0,
            ty: 0.0,
            ..local
        }
    } else if let Some(parent_id) = control.parent_id.as_deref() {
        by_id.get(parent_id).map_or(local, |parent| {
            resolve_transform(*parent, controls, by_id, transforms, visiting).then(local)
        })
    } else {
        local
    };
    if let Some(is_visiting) = visiting.get_mut(index) {
        *is_visiting = false;
    }
    if let Some(cached_transform) = transforms.get_mut(index) {
        *cached_transform = Some(transform);
    }
    transform
}

impl GuiTransform {
    fn from_control(control: &GuiControlView) -> Self {
        let angle = control.rotation.unwrap_or(0.0);
        let (sin, cos) = angle.sin_cos();
        let scale_x = control.scale_x.unwrap_or(1.0);
        let scale_y = control.scale_y.unwrap_or(1.0);
        Self {
            a:  cos * scale_x,
            b:  sin * scale_x,
            c:  -sin * scale_y,
            d:  cos * scale_y,
            tx: control.x.unwrap_or(0.0),
            ty: control.y.unwrap_or(0.0),
        }
    }
}

fn effective_bounds(control: &GuiControlView, transform: GuiTransform) -> GuiBounds {
    let width = control.width.unwrap_or(0.0).abs();
    let height = control.height.unwrap_or(0.0).abs();
    let corners = [
        (-width / 2.0, -height / 2.0),
        (width / 2.0, -height / 2.0),
        (width / 2.0, height / 2.0),
        (-width / 2.0, height / 2.0),
    ];
    let mut left = f64::INFINITY;
    let mut top = f64::INFINITY;
    let mut right = f64::NEG_INFINITY;
    let mut bottom = f64::NEG_INFINITY;
    for (local_x, local_y) in corners {
        let world_x = transform.a * local_x + transform.c * local_y + transform.tx;
        let world_y = transform.b * local_x + transform.d * local_y + transform.ty;
        left = left.min(world_x);
        top = top.min(world_y);
        right = right.max(world_x);
        bottom = bottom.max(world_y);
    }
    if !left.is_finite() {
        return GuiBounds::ZERO;
    }
    GuiBounds {
        left,
        top,
        right,
        bottom,
        width: right - left,
        height: bottom - top,
    }
}

fn gui_diagnostics(root: &GffRoot) -> Vec<GffDiagnostic> {
    let mut diagnostics = Vec::new();
    if first_integer(&root.root, &["Obj_Type", "ControlType", "Type"]).is_none() {
        diagnostics.push(
            GffDiagnostic::warning(
                "gui.root.missingType",
                "authored GUI root control has no Obj_Type/ControlType field",
            )
            .at_path(GffPath::root()),
        );
    }
    if first_text(&root.root, &["Obj_Parent", "Parent", "ParentId"])
        .is_some_and(|value| !value.trim().is_empty())
    {
        diagnostics.push(
            GffDiagnostic::error(
                "gui.root.parent",
                "authored GUI root control cannot have a parent",
            )
            .at_path(GffPath::root()),
        );
    }
    walk_gui_diagnostics(&root.root, &GffPath::root(), &mut diagnostics);
    diagnostics
}

fn walk_gui_diagnostics(
    structure: &GffStruct,
    path: &GffPath,
    diagnostics: &mut Vec<GffDiagnostic>,
) {
    for (label, field) in structure.fields() {
        if !is_child_list_label(label) {
            continue;
        }
        let list_path = path.clone().push_field(label.clone());
        let GffValue::List(entries) = field.value() else {
            diagnostics.push(
                GffDiagnostic::error(
                    "gui.childList.type",
                    format!("GUI child list {label:?} is not a GFF list"),
                )
                .at_path(list_path),
            );
            continue;
        };
        let mut ids = BTreeSet::new();
        for entry in entries {
            if !ids.insert(entry.id) {
                diagnostics.push(
                    GffDiagnostic::warning(
                        "gui.childList.duplicateStructId",
                        format!("GUI child list contains duplicate struct id {}", entry.id),
                    )
                    .at_path(list_path.clone()),
                );
            }
        }
        for (index, entry) in entries.iter().enumerate() {
            walk_gui_diagnostics(
                entry,
                &list_path.clone().push_list_index(index),
                diagnostics,
            );
        }
    }
}

fn is_child_list_label(label: &str) -> bool {
    matches!(
        label.to_ascii_lowercase().as_str(),
        "obj_childlist"
            | "childlist"
            | "children"
            | "controls"
            | "control"
            | "controllist"
            | "gui_controls"
    )
}

fn is_state_list_label(label: &str) -> bool {
    let lower = label.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "obj_statelist" | "statelist" | "states" | "obj_states" | "animations" | "obj_animations"
    ) || (lower.contains("state") && lower.ends_with("list"))
}

fn child_list_path(root: &GffRoot, parent_path: &GffPath) -> Result<GffPath, SemanticError> {
    let parent = struct_at(root, parent_path.segments()).ok_or_else(|| {
        SemanticError::new(format!("GUI parent structure not found at {parent_path}"))
    })?;
    for alias in [
        "Obj_ChildList",
        "ChildList",
        "Children",
        "CONTROLS",
        "Controls",
        "ControlList",
        "GUI_Controls",
    ] {
        if let Some((label, _)) = parent
            .fields()
            .iter()
            .find(|(label, _)| label.eq_ignore_ascii_case(alias))
        {
            return Ok(parent_path.clone().push_field(label.clone()));
        }
    }
    Ok(parent_path.clone().push_field("Obj_ChildList"))
}

fn authored_label(structure: &GffStruct, requested: &str) -> Option<String> {
    structure
        .fields()
        .iter()
        .find(|(label, _)| label.eq_ignore_ascii_case(requested))
        .map(|(label, _)| label.clone())
}

fn coordinate_edit(
    control: &GuiControlView,
    axis: &str,
    value: f64,
) -> Result<GffEdit, SemanticError> {
    let labels = if axis == "x" {
        ["Obj_X", "X", "x", "Left"]
    } else {
        ["Obj_Y", "Y", "y", "Top"]
    };
    let label = authored_label(&control.raw, labels[0])
        .or_else(|| {
            labels[1..]
                .iter()
                .find_map(|label| authored_label(&control.raw, label))
        })
        .unwrap_or_else(|| {
            if control
                .raw
                .fields()
                .iter()
                .any(|(label, _)| label.to_ascii_lowercase().starts_with("obj_"))
            {
                labels[0].to_string()
            } else {
                labels[1].to_string()
            }
        });
    let native_kind = control
        .raw
        .get_field(&label)
        .map(|field| field.kind())
        .unwrap_or(GffFieldKind::Float);
    let replacement = preserve_numeric_kind(native_kind, value)?;
    Ok(GffEdit::SetField {
        path:  control.path.clone().push_field(label),
        value: replacement,
    })
}

fn ensure_finite_coordinate(value: f64, axis: &str) -> Result<(), SemanticError> {
    if value.is_finite() {
        Ok(())
    } else {
        Err(SemanticError::new(format!(
            "GUI {axis} coordinate must be finite"
        )))
    }
}

fn ensure_editable(control: &GuiControlView) -> Result<(), SemanticError> {
    if control.locked {
        Err(SemanticError::new(format!(
            "GUI control {:?} is locked",
            control.id
        )))
    } else {
        Ok(())
    }
}

fn ensure_subtree_editable(
    projection: &GuiProjection,
    source: &GuiControlView,
) -> Result<(), SemanticError> {
    for control in &projection.controls {
        if path_is_same_or_descendant(&control.path, &source.path) {
            ensure_editable(control)?;
        }
    }
    Ok(())
}

fn ensure_not_root(control: &GuiControlView, operation: &str) -> Result<(), SemanticError> {
    if control.is_root {
        Err(SemanticError::new(format!(
            "cannot {operation} the authored GUI root control"
        )))
    } else {
        Ok(())
    }
}

fn ensure_not_descendant_parent(
    source: &GuiControlView,
    parent: &GuiControlView,
) -> Result<(), SemanticError> {
    if path_is_same_or_descendant(&parent.path, &source.path) {
        Err(SemanticError::new(format!(
            "GUI control {:?} cannot become its own descendant",
            source.id
        )))
    } else {
        Ok(())
    }
}

fn path_is_same_or_descendant(path: &GffPath, ancestor: &GffPath) -> bool {
    let path = path.segments();
    let ancestor = ancestor.segments();
    path.len() >= ancestor.len() && path.get(..ancestor.len()) == Some(ancestor)
}

fn first_number(structure: &GffStruct, labels: &[&str]) -> Option<f64> {
    labels.iter().find_map(|label| {
        structure
            .fields()
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(label))
            .and_then(|(_, field)| number_value(field.value()))
    })
}

fn first_value(structure: &GffStruct, labels: &[&str]) -> Option<GffValue> {
    labels.iter().find_map(|label| {
        structure
            .fields()
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(label))
            .map(|(_, field)| field.value().clone())
    })
}

fn first_boolean(structure: &GffStruct, labels: &[&str]) -> bool {
    labels
        .iter()
        .find_map(|label| {
            structure
                .fields()
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(label))
                .and_then(|(_, field)| match field.value() {
                    value if number_value(value).is_some() => {
                        number_value(value).map(|value| value != 0.0)
                    }
                    GffValue::CExoString(value) | GffValue::ResRef(value) => {
                        match value.trim().to_ascii_lowercase().as_str() {
                            "true" | "yes" | "on" | "1" => Some(true),
                            "false" | "no" | "off" | "0" => Some(false),
                            _ => None,
                        }
                    }
                    _ => None,
                })
        })
        .unwrap_or(false)
}

fn number_value(value: &GffValue) -> Option<f64> {
    match value {
        GffValue::Byte(value) => Some(f64::from(*value)),
        GffValue::Char(value) => Some(f64::from(*value)),
        GffValue::Word(value) => Some(f64::from(*value)),
        GffValue::Short(value) => Some(f64::from(*value)),
        GffValue::Dword(value) => Some(f64::from(*value)),
        GffValue::Int(value) => Some(f64::from(*value)),
        GffValue::Dword64(value) => Some(*value as f64),
        GffValue::Int64(value) => Some(*value as f64),
        GffValue::Float(value) => Some(f64::from(*value)),
        GffValue::Double(value) => Some(*value),
        _ => None,
    }
}

fn preserve_numeric_kind(kind: GffFieldKind, value: f64) -> Result<GffValue, SemanticError> {
    if !value.is_finite() {
        return Err(SemanticError::new("GUI numeric field must be finite"));
    }
    match kind {
        GffFieldKind::Byte => Ok(GffValue::Byte(
            u8::try_from(integer_for_kind(value, 0, i64::from(u8::MAX), "byte")?)
                .map_err(|_error| SemanticError::new("GUI value does not fit byte"))?,
        )),
        GffFieldKind::Char => Ok(GffValue::Char(
            i8::try_from(integer_for_kind(
                value,
                i64::from(i8::MIN),
                i64::from(i8::MAX),
                "char",
            )?)
            .map_err(|_error| SemanticError::new("GUI value does not fit char"))?,
        )),
        GffFieldKind::Word => Ok(GffValue::Word(
            u16::try_from(integer_for_kind(value, 0, i64::from(u16::MAX), "word")?)
                .map_err(|_error| SemanticError::new("GUI value does not fit word"))?,
        )),
        GffFieldKind::Short => Ok(GffValue::Short(
            i16::try_from(integer_for_kind(
                value,
                i64::from(i16::MIN),
                i64::from(i16::MAX),
                "short",
            )?)
            .map_err(|_error| SemanticError::new("GUI value does not fit short"))?,
        )),
        GffFieldKind::Dword => Ok(GffValue::Dword(
            u32::try_from(integer_for_kind(value, 0, i64::from(u32::MAX), "dword")?)
                .map_err(|_error| SemanticError::new("GUI value does not fit dword"))?,
        )),
        GffFieldKind::Int => Ok(GffValue::Int(
            i32::try_from(integer_for_kind(
                value,
                i64::from(i32::MIN),
                i64::from(i32::MAX),
                "int",
            )?)
            .map_err(|_error| SemanticError::new("GUI value does not fit int"))?,
        )),
        GffFieldKind::Dword64 => {
            Ok(GffValue::Dword64(integral_u64(value).ok_or_else(|| {
                SemanticError::new("GUI value does not fit Dword64")
            })?))
        }
        GffFieldKind::Int64 => {
            Ok(GffValue::Int64(integral_i64(value).ok_or_else(|| {
                SemanticError::new("GUI value does not fit Int64")
            })?))
        }
        GffFieldKind::Float => {
            let value = f64_to_f32(value);
            if value.is_finite() {
                Ok(GffValue::Float(value))
            } else {
                Err(SemanticError::new("GUI value does not fit Float"))
            }
        }
        GffFieldKind::Double => Ok(GffValue::Double(value)),
        _ => Err(SemanticError::new(format!(
            "GUI coordinate field has non-numeric kind {kind:?}"
        ))),
    }
}

fn integer_for_kind(value: f64, min: i64, max: i64, kind: &str) -> Result<i64, SemanticError> {
    let Some(integer) = integral_i64(value).filter(|integer| (min..=max).contains(integer)) else {
        return Err(SemanticError::new(format!("GUI value does not fit {kind}")));
    };
    Ok(integer)
}

fn integral_u64(value: f64) -> Option<u64> {
    if !value.is_finite() || value.fract() != 0.0 || value < 0.0 {
        return None;
    }
    if value == 0.0 {
        return Some(0);
    }

    let bits = value.to_bits();
    let exponent_bits = u16::try_from((bits >> 52) & 0x7ff).ok()?;
    let exponent = i32::from(exponent_bits) - 1023;
    if exponent < 0 {
        return None;
    }
    let significand = (1_u64 << 52) | (bits & ((1_u64 << 52) - 1));
    if exponent < 52 {
        let shift = u32::try_from(52 - exponent).ok()?;
        Some(significand >> shift)
    } else {
        let shift = u32::try_from(exponent - 52).ok()?;
        significand.checked_mul(1_u64.checked_shl(shift)?)
    }
}

fn integral_i64(value: f64) -> Option<i64> {
    if !value.is_finite() || value.fract() != 0.0 {
        return None;
    }
    let magnitude = integral_u64(value.abs())?;
    if value < 0.0 {
        if magnitude == (1_u64 << 63) {
            Some(i64::MIN)
        } else {
            i64::try_from(magnitude).ok()?.checked_neg()
        }
    } else {
        i64::try_from(magnitude).ok()
    }
}

// GFF Float fields intentionally round an authored f64 coordinate to f32.
#[allow(clippy::cast_possible_truncation)]
fn f64_to_f32(value: f64) -> f32 {
    value as f32
}

fn preserve_field_kind(kind: GffFieldKind, value: GffValue) -> Result<GffValue, SemanticError> {
    if value.kind() == kind {
        return Ok(value);
    }
    match kind {
        GffFieldKind::CExoString | GffFieldKind::ResRef => match value {
            GffValue::CExoString(value) | GffValue::ResRef(value) => {
                if kind == GffFieldKind::CExoString {
                    Ok(GffValue::CExoString(value))
                } else {
                    Ok(GffValue::ResRef(value))
                }
            }
            _ => Err(SemanticError::new(format!(
                "GUI field kind {kind:?} cannot accept {:?}",
                value.kind()
            ))),
        },
        _ => number_value(&value)
            .ok_or_else(|| {
                SemanticError::new(format!(
                    "GUI field kind {kind:?} cannot accept {:?}",
                    value.kind()
                ))
            })
            .and_then(|value| preserve_numeric_kind(kind, value)),
    }
}

fn all_struct_ids(root: &GffRoot) -> BTreeSet<i32> {
    let mut ids = BTreeSet::new();
    collect_struct_ids(&root.root, &mut ids);
    ids
}

fn collect_struct_ids(structure: &GffStruct, ids: &mut BTreeSet<i32>) {
    ids.insert(structure.id);
    for (_, field) in structure.fields() {
        match field.value() {
            GffValue::Struct(child) => collect_struct_ids(child, ids),
            GffValue::List(entries) => {
                for entry in entries {
                    collect_struct_ids(entry, ids);
                }
            }
            _ => {}
        }
    }
}

fn renumber_struct_tree(
    structure: &mut GffStruct,
    used: &mut BTreeSet<i32>,
) -> Result<(), SemanticError> {
    let next = used
        .iter()
        .next_back()
        .copied()
        .unwrap_or(-1)
        .checked_add(1)
        .ok_or_else(|| SemanticError::new("GUI struct id space is exhausted"))?;
    structure.id = next;
    used.insert(next);
    for (_, field) in structure.fields_mut() {
        match field.value_mut() {
            GffValue::Struct(child) => renumber_struct_tree(child, used)?,
            GffValue::List(entries) => {
                for entry in entries {
                    renumber_struct_tree(entry, used)?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Convenience constructor for an empty GUI.
pub fn new_gui(encoding: GffSourceEncoding) -> Result<GuiDocument, SemanticError> {
    GuiDocument::new(encoding, NwnTextContext::english())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gff::GffPathSegment;

    fn control(id: i32, tag: &str, x: f32, y: f32) -> GffStruct {
        let mut control = GffStruct::new(id);
        control
            .put_value("Obj_Type", GffValue::Dword(1))
            .expect("control type");
        control
            .put_value("Obj_Tag", GffValue::CExoString(tag.to_string()))
            .expect("control tag");
        control
            .put_value("Obj_X", GffValue::Float(x))
            .expect("control x");
        control
            .put_value("Obj_Y", GffValue::Float(y))
            .expect("control y");
        control
            .put_value("Obj_Width", GffValue::Float(2.0))
            .expect("control width");
        control
            .put_value("Obj_Height", GffValue::Float(1.0))
            .expect("control height");
        control
    }

    fn fixture() -> GuiDocument {
        let mut grandchild = control(3, "grandchild", 3.0, 4.0);
        grandchild
            .put_value("Obj_Rotation", GffValue::Float(std::f32::consts::FRAC_PI_2))
            .expect("grandchild rotation");
        let mut child = control(2, "child", 1.0, 2.0);
        child
            .put_value("Obj_ResRef", GffValue::ResRef("child_model".to_string()))
            .expect("child model");
        child
            .put_value("Obj_Layer", GffValue::Dword(7))
            .expect("child layer");
        child
            .put_value("Obj_Locked", GffValue::Byte(0))
            .expect("child lock");
        child
            .put_value("Obj_ChildList", GffValue::List(vec![grandchild]))
            .expect("nested child list");
        let mut root = GffRoot::new(GUI_FILE_TYPE);
        root.put_value("Obj_Type", GffValue::Dword(3))
            .expect("root type");
        root.put_value("Obj_Tag", GffValue::CExoString("root".to_string()))
            .expect("root tag");
        root.put_value("Obj_X", GffValue::Float(100.0))
            .expect("root anchor x");
        root.put_value("Obj_Y", GffValue::Float(-50.0))
            .expect("root anchor y");
        root.put_value("Obj_Width", GffValue::Float(10.0))
            .expect("root width");
        root.put_value("Obj_Height", GffValue::Float(8.0))
            .expect("root height");
        root.put_value("Obj_ChildList", GffValue::List(vec![child]))
            .expect("root child list");
        GuiDocument::from_root(root, GffSourceEncoding::Json, NwnTextContext::english())
            .expect("GUI document")
    }

    fn by_tag<'a>(projection: &'a GuiProjection, tag: &str) -> &'a GuiControlView {
        projection
            .controls
            .iter()
            .find(|control| control.tag.as_deref() == Some(tag))
            .expect("control by tag")
    }

    #[test]
    fn projection_includes_authored_root_and_recursive_typed_metadata() {
        let document = fixture();
        let projection = document.projection();
        assert_eq!(projection.root_id, GUI_ROOT_ID);
        assert_eq!(projection.roots, vec![GUI_ROOT_ID.to_string()]);
        assert_eq!(projection.controls.len(), 3);
        assert_eq!(projection.root_anchor.x, Some(100.0));
        assert_eq!(projection.root_anchor.y, Some(-50.0));
        assert_eq!(projection.root_anchor.width, Some(10.0));
        assert_eq!(projection.root_anchor.height, Some(8.0));

        let root = by_tag(&projection, "root");
        let child = by_tag(&projection, "child");
        let grandchild = by_tag(&projection, "grandchild");
        assert!(root.is_root);
        assert_eq!(root.parent_id, None);
        assert_eq!(root.children, vec![child.id.clone()]);
        assert_eq!(child.parent_id, Some(root.id.clone()));
        assert_eq!(child.children, vec![grandchild.id.clone()]);
        assert_eq!(grandchild.parent_id, Some(child.id.clone()));
        assert_eq!(child.res_ref.as_deref(), Some("child_model"));
        assert_eq!(child.layer, Some(7));
        assert_eq!(child.struct_id, 2);
        assert_eq!(grandchild.struct_id, 3);
        assert!((grandchild.effective_bounds.left - 3.5).abs() < 0.0001);
        assert!((grandchild.effective_bounds.top - 5.0).abs() < 0.0001);
    }

    #[test]
    fn position_and_translation_are_atomic_kind_preserving_and_undoable() {
        let mut document = fixture();
        let projection = document.projection();
        let child_id = by_tag(&projection, "child").id.clone();
        let grandchild_id = by_tag(&projection, "grandchild").id.clone();
        let before = document.root().clone();

        let result = document
            .apply_edit(GuiEdit::SetControlPosition {
                control_id: child_id.clone(),
                x:          10.25,
                y:          -4.5,
            })
            .expect("position edit");
        let child = struct_at(
            document.root(),
            &[
                GffPathSegment::Field("Obj_ChildList".to_string()),
                GffPathSegment::ListIndex(0),
            ],
        )
        .expect("child row");
        assert!(matches!(
            child.get_field("Obj_X").map(|field| field.value()),
            Some(GffValue::Float(value)) if (*value - 10.25).abs() < 0.0001
        ));
        assert!(matches!(
            child.get_field("Obj_Y").map(|field| field.value()),
            Some(GffValue::Float(value)) if (*value + 4.5).abs() < 0.0001
        ));
        assert_eq!(result.inverse.edits().len(), 2);
        document
            .apply_inverse(&result.inverse)
            .expect("undo position");
        assert_eq!(document.root(), &before);

        let result = document
            .apply_edit(GuiEdit::TranslateControls {
                control_ids: vec![child_id, grandchild_id],
                dx:          2.0,
                dy:          -1.0,
            })
            .expect("translation edit");
        assert_eq!(result.inverse.edits().len(), 4);
        let translated = document.projection();
        assert_eq!(by_tag(&translated, "child").x, Some(3.0));
        assert_eq!(by_tag(&translated, "child").y, Some(1.0));
        assert_eq!(by_tag(&translated, "grandchild").x, Some(5.0));
        assert_eq!(by_tag(&translated, "grandchild").y, Some(3.0));
        document
            .apply_inverse(&result.inverse)
            .expect("undo translation");
        assert_eq!(document.root(), &before);
    }

    #[test]
    fn add_control_uses_native_canonical_template_and_undoes() {
        let mut document = fixture();
        let before = document.root().clone();
        let result = document
            .apply_edit(GuiEdit::AddControlById {
                parent_id: None,
                index:     None,
                control:   None,
            })
            .expect("add canonical control");
        let added = document
            .projection()
            .controls
            .into_iter()
            .find(|control| control.tag.as_deref() == Some(""))
            .expect("canonical control");
        assert!(matches!(
            added.raw.get_field("Obj_X").map(|field| field.value()),
            Some(GffValue::Float(value)) if *value == 0.0
        ));
        assert!(matches!(
            added.raw.get_field("Obj_Y").map(|field| field.value()),
            Some(GffValue::Float(value)) if *value == 0.0
        ));
        document.apply_inverse(&result.inverse).expect("undo add");
        assert_eq!(document.root(), &before);
    }

    #[test]
    fn subtree_operations_preserve_unknowns_and_have_atomic_inverses() {
        let mut document = fixture();
        let projection = document.projection();
        let child_id = by_tag(&projection, "child").id.clone();
        let grandchild_id = by_tag(&projection, "grandchild").id.clone();
        let before = document.root().clone();

        let duplicate = document
            .apply_edit(GuiEdit::DuplicateControlById {
                control_id: grandchild_id.clone(),
                parent_id:  None,
                index:      Some(0),
            })
            .expect("duplicate subtree");
        assert_eq!(document.projection().controls.len(), 4);
        let duplicate_ids = document
            .projection()
            .controls
            .iter()
            .filter(|control| control.tag.as_deref() == Some("grandchild"))
            .map(|control| control.struct_id)
            .collect::<BTreeSet<_>>();
        assert_eq!(duplicate_ids.len(), 2);
        document
            .apply_inverse(&duplicate.inverse)
            .expect("undo duplicate subtree");
        assert_eq!(document.root(), &before);

        let removed = document
            .apply_edit(GuiEdit::RemoveControlById {
                control_id: child_id,
            })
            .expect("remove subtree");
        assert_eq!(document.projection().controls.len(), 1);
        document
            .apply_inverse(&removed.inverse)
            .expect("undo remove");
        assert_eq!(document.root(), &before);

        let cycle = document.apply_edit(GuiEdit::MoveControlById {
            control_id: grandchild_id,
            parent_id:  Some(by_tag(&document.projection(), "grandchild").id.clone()),
            index:      0,
        });
        assert!(cycle.is_err());
        assert_eq!(document.root(), &before);
    }

    #[test]
    fn locked_controls_and_invalid_batch_inputs_leave_document_untouched() {
        let mut document = fixture();
        let child_id = by_tag(&document.projection(), "child").id.clone();
        let child_path = GffPath::root()
            .push_field("Obj_ChildList")
            .push_list_index(0);
        document
            .apply_edit(GuiEdit::SetControlFieldById {
                control_id: child_id.clone(),
                label:      "Obj_Locked".to_string(),
                value:      GffValue::Byte(1),
            })
            .expect("lock child");
        let locked_root = document.root().clone();
        assert!(
            document
                .apply_edit(GuiEdit::SetControlPosition {
                    control_id: child_id.clone(),
                    x:          1.0,
                    y:          2.0,
                })
                .is_err()
        );
        assert_eq!(document.root(), &locked_root);
        assert!(
            document
                .apply_edit(GuiEdit::TranslateControls {
                    control_ids: vec![child_id.clone(), child_id.clone()],
                    dx:          1.0,
                    dy:          1.0,
                })
                .is_err()
        );
        assert_eq!(document.root(), &locked_root);
        assert!(struct_at(document.root(), child_path.segments()).is_some());
    }
}

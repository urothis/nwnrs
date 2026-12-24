//! Updates matching GIT instances in [`GffRoot`] trees. Only blueprint fields
//! change. The caller commits the resulting edits to files or archives.

use std::fmt;

use crate::gff::{GffRoot, GffStruct, GffValue};

/// Blueprint formats that can be propagated to placed GIT instances.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BlueprintKind {
    /// Door blueprint (`UTD `).
    Utd,
    /// Placeable blueprint (`UTP `).
    Utp,
    /// Encounter blueprint (`UTE `).
    Ute,
    /// Store blueprint (`UTM `).
    Utm,
    /// Sound blueprint (`UTS `).
    Uts,
    /// Trigger blueprint (`UTT `).
    Utt,
    /// Waypoint blueprint (`UTW `).
    Utw,
}

impl BlueprintKind {
    /// Parses a four-character GFF type (with or without trailing padding).
    #[must_use]
    pub fn from_file_type(value: &str) -> Option<Self> {
        match normalize_file_type(value).as_str() {
            "UTD" => Some(Self::Utd),
            "UTP" => Some(Self::Utp),
            "UTE" => Some(Self::Ute),
            "UTM" => Some(Self::Utm),
            "UTS" => Some(Self::Uts),
            "UTT" => Some(Self::Utt),
            "UTW" => Some(Self::Utw),
            _ => None,
        }
    }

    /// Parses the lower-case action/resource identifier for this kind.
    #[must_use]
    pub fn from_action_name(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "utd" => Some(Self::Utd),
            "utp" => Some(Self::Utp),
            "ute" => Some(Self::Ute),
            "utm" => Some(Self::Utm),
            "uts" => Some(Self::Uts),
            "utt" => Some(Self::Utt),
            "utw" => Some(Self::Utw),
            _ => None,
        }
    }

    /// Returns the four-character GFF type for this blueprint.
    #[must_use]
    pub const fn file_type(self) -> &'static str {
        match self {
            Self::Utd => "UTD ",
            Self::Utp => "UTP ",
            Self::Ute => "UTE ",
            Self::Utm => "UTM ",
            Self::Uts => "UTS ",
            Self::Utt => "UTT ",
            Self::Utw => "UTW ",
        }
    }

    /// Returns the GIT list that owns instances of this blueprint.
    #[must_use]
    pub const fn git_list_label(self) -> &'static str {
        match self {
            Self::Utd => "Door List",
            Self::Utp => "Placeable List",
            Self::Ute => "Encounter List",
            Self::Utm => "StoreList",
            Self::Uts => "SoundList",
            Self::Utt => "TriggerList",
            Self::Utw => "WaypointList",
        }
    }

    /// Returns a short lower-case identifier suitable for action names.
    #[must_use]
    pub const fn action_name(self) -> &'static str {
        match self {
            Self::Utd => "utd",
            Self::Utp => "utp",
            Self::Ute => "ute",
            Self::Utm => "utm",
            Self::Uts => "uts",
            Self::Utt => "utt",
            Self::Utw => "utw",
        }
    }
}

/// Severity of a diagnostic produced while planning an update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlueprintUpdateDiagnosticSeverity {
    /// The operation can proceed, but the caller should surface the issue.
    Warning,
    /// The operation must be rejected before any target is changed.
    Error,
}

/// A structured issue discovered while planning a blueprint update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlueprintUpdateDiagnostic {
    /// Stable diagnostic code.
    pub code:           String,
    /// Human-readable explanation.
    pub message:        String,
    /// Diagnostic severity.
    pub severity:       BlueprintUpdateDiagnosticSeverity,
    /// GIT root index, when the issue belongs to a target root.
    pub git_root_index: Option<usize>,
    /// GIT list label, when the issue belongs to a target list.
    pub list_label:     Option<String>,
    /// Entry index within the GIT list, when applicable.
    pub entry_index:    Option<usize>,
}

impl BlueprintUpdateDiagnostic {
    fn warning(
        code: impl Into<String>,
        message: impl Into<String>,
        git_root_index: Option<usize>,
        list_label: Option<&str>,
        entry_index: Option<usize>,
    ) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            severity: BlueprintUpdateDiagnosticSeverity::Warning,
            git_root_index,
            list_label: list_label.map(str::to_owned),
            entry_index,
        }
    }

    fn error(
        code: impl Into<String>,
        message: impl Into<String>,
        git_root_index: Option<usize>,
        list_label: Option<&str>,
        entry_index: Option<usize>,
    ) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            severity: BlueprintUpdateDiagnosticSeverity::Error,
            git_root_index,
            list_label: list_label.map(str::to_owned),
            entry_index,
        }
    }

    /// Checks whether this diagnostic prevents an atomic update.
    #[must_use]
    pub const fn is_blocking(&self) -> bool {
        matches!(self.severity, BlueprintUpdateDiagnosticSeverity::Error)
    }
}

/// A single GIT entry selected by the update planner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlueprintInstanceTarget {
    /// Index of the owning GIT root in the input collection.
    pub git_root_index:     usize,
    /// The GIT list containing the entry.
    pub list_label:         String,
    /// Index within [`Self::list_label`].
    pub entry_index:        usize,
    /// Authored structure id, which is preserved during the update.
    pub struct_id:          i32,
    /// Normalized identity used for matching.
    pub normalized_resref:  String,
    /// Whether the UTM target used the legacy `ResRef` field.
    pub used_legacy_resref: bool,
}

/// A complete, revision-aware update plan.
///
/// The plan snapshots every input GIT root. Applying it therefore detects
/// changes made after the impact preview and can reject the operation without
/// partially mutating the caller's roots.
#[derive(Debug, Clone, PartialEq)]
pub struct BlueprintInstanceUpdatePlan {
    /// Blueprint kind being propagated.
    pub kind:              BlueprintKind,
    /// Normalized blueprint identity.
    pub normalized_resref: String,
    /// All matching target entries, across all supplied GIT roots.
    pub targets:           Vec<BlueprintInstanceTarget>,
    /// Diagnostics found while inspecting the blueprint and targets.
    pub diagnostics:       Vec<BlueprintUpdateDiagnostic>,
    source_root:           GffRoot,
    target_roots:          Vec<GffRoot>,
}

impl BlueprintInstanceUpdatePlan {
    /// Returns true if the plan contains a blocking diagnostic.
    #[must_use]
    pub fn is_blocked(&self) -> bool {
        self.diagnostics
            .iter()
            .any(BlueprintUpdateDiagnostic::is_blocking)
    }

    /// Returns the number of GIT entries that will be changed.
    #[must_use]
    pub const fn impact_count(&self) -> usize {
        self.targets.len()
    }

    /// Returns the source blueprint snapshot used by this plan.
    #[must_use]
    pub fn source_root(&self) -> &GffRoot {
        &self.source_root
    }

    /// Returns the GIT snapshots against which the plan will validate.
    #[must_use]
    pub fn target_roots(&self) -> &[GffRoot] {
        self.target_roots.as_slice()
    }
}

/// The inverse payload for an applied update.
///
/// Both complete before and after root collections are retained. This is
/// exhaustive: callers can use the payload for native undo, redo, archive
/// rollback, or recovery after a failed outer transaction.
#[derive(Debug, Clone, PartialEq)]
pub struct BlueprintInstanceUpdateInverse {
    /// Complete GIT roots before the update.
    pub roots_before: Vec<GffRoot>,
    /// Complete GIT roots after the update.
    pub roots_after:  Vec<GffRoot>,
}

/// Successful update result.
#[derive(Debug, Clone, PartialEq)]
pub struct BlueprintInstanceUpdateResult {
    /// Targets changed by the operation.
    pub updated_targets: Vec<BlueprintInstanceTarget>,
    /// Exhaustive inverse/redo payload.
    pub inverse:         BlueprintInstanceUpdateInverse,
    /// Non-blocking diagnostics retained from planning.
    pub diagnostics:     Vec<BlueprintUpdateDiagnostic>,
}

/// Errors returned before an update can commit.
#[derive(Debug, Clone, PartialEq)]
pub enum BlueprintInstanceUpdateError {
    /// The plan contained one or more blocking diagnostics.
    Blocked {
        /// Diagnostics explaining why the operation was rejected.
        diagnostics: Vec<BlueprintUpdateDiagnostic>,
    },
    /// The caller supplied a different number of GIT roots than the plan saw.
    RootCountChanged {
        /// Number of roots at plan time.
        planned: usize,
        /// Number of roots at apply time.
        actual:  usize,
    },
    /// One or more roots changed since the impact preview.
    RevisionConflict {
        /// First conflicting root index.
        git_root_index: usize,
    },
    /// An internal target path was no longer valid.
    TargetUnavailable {
        /// Target that could not be reached.
        target:  BlueprintInstanceTarget,
        /// Explanation of the invalid path.
        message: String,
    },
    /// A field could not be inserted into the staged root.
    FieldWrite {
        /// Target that was being updated.
        target:  BlueprintInstanceTarget,
        /// Underlying GFF error text.
        message: String,
    },
    /// The inverse payload does not match the current collection.
    InverseRootCountChanged {
        /// Number of roots in the inverse.
        expected: usize,
        /// Number of roots supplied to restore.
        actual:   usize,
    },
}

impl fmt::Display for BlueprintInstanceUpdateError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Blocked {
                diagnostics,
            } => {
                write!(
                    formatter,
                    "blueprint instance update blocked by {} diagnostic(s)",
                    diagnostics.len()
                )
            }
            Self::RootCountChanged {
                planned,
                actual,
            } => write!(
                formatter,
                "blueprint instance update expected {planned} GIT root(s), received {actual}"
            ),
            Self::RevisionConflict {
                git_root_index,
            } => write!(
                formatter,
                "GIT root {git_root_index} changed after the update impact was calculated"
            ),
            Self::TargetUnavailable {
                target,
                message,
            } => write!(
                formatter,
                "could not reach {} entry {} in GIT root {}: {message}",
                target.list_label, target.entry_index, target.git_root_index
            ),
            Self::FieldWrite {
                target,
                message,
            } => write!(
                formatter,
                "could not update {} entry {} in GIT root {}: {message}",
                target.list_label, target.entry_index, target.git_root_index
            ),
            Self::InverseRootCountChanged {
                expected,
                actual,
            } => write!(
                formatter,
                "inverse expected {expected} GIT root(s), received {actual}"
            ),
        }
    }
}

impl std::error::Error for BlueprintInstanceUpdateError {}

/// Plans one atomic update for every matching GIT instance. An invalid ID
/// anywhere in the list blocks the update, even on an unrelated entry. A legacy
/// UTM `ResRef` produces a warning instead.
#[must_use]
pub fn plan_blueprint_instance_update(
    kind: BlueprintKind,
    blueprint: &GffRoot,
    git_roots: &[GffRoot],
) -> BlueprintInstanceUpdatePlan {
    let mut diagnostics = Vec::new();

    if normalize_file_type(&blueprint.file_type) != normalize_file_type(kind.file_type()) {
        diagnostics.push(BlueprintUpdateDiagnostic::error(
            "blueprint_file_type",
            format!(
                "expected {} blueprint root, found {:?}",
                kind.file_type(),
                blueprint.file_type
            ),
            None,
            None,
            None,
        ));
    }

    let source_identity = read_required_template_resref(blueprint, &mut diagnostics);
    let normalized_resref = source_identity
        .as_deref()
        .map(normalize_resref)
        .unwrap_or_default();

    let mut targets = Vec::new();
    for (git_root_index, git_root) in git_roots.iter().enumerate() {
        if normalize_file_type(&git_root.file_type) != "GIT" {
            diagnostics.push(BlueprintUpdateDiagnostic::error(
                "git_file_type",
                format!(
                    "expected GIT root for update target, found {:?}",
                    git_root.file_type
                ),
                Some(git_root_index),
                None,
                None,
            ));
            continue;
        }

        let Some(field) = git_root.root.get_field(kind.git_list_label()) else {
            continue;
        };
        let GffValue::List(entries) = field.value() else {
            diagnostics.push(BlueprintUpdateDiagnostic::error(
                "git_list_type",
                format!(
                    "{} in GIT root {git_root_index} is not a list",
                    kind.git_list_label()
                ),
                Some(git_root_index),
                Some(kind.git_list_label()),
                None,
            ));
            continue;
        };

        for (entry_index, entry) in entries.iter().enumerate() {
            let identity = read_instance_identity(
                kind,
                entry,
                &mut diagnostics,
                git_root_index,
                kind.git_list_label(),
                entry_index,
            );
            let Some((identity, used_legacy_resref)) = identity else {
                continue;
            };

            if !normalized_resref.is_empty() && normalize_resref(&identity) == normalized_resref {
                targets.push(BlueprintInstanceTarget {
                    git_root_index,
                    list_label: kind.git_list_label().to_string(),
                    entry_index,
                    struct_id: entry.id,
                    normalized_resref: normalized_resref.clone(),
                    used_legacy_resref,
                });
            }
        }
    }

    if source_identity.is_some() && targets.is_empty() && !has_blocking(&diagnostics) {
        diagnostics.push(BlueprintUpdateDiagnostic::warning(
            "no_matching_instances",
            format!(
                "no {} instances matched blueprint ResRef {:?}",
                kind.action_name(),
                normalized_resref
            ),
            None,
            Some(kind.git_list_label()),
            None,
        ));
    }

    BlueprintInstanceUpdatePlan {
        kind,
        normalized_resref,
        targets,
        diagnostics,
        source_root: blueprint.clone(),
        target_roots: git_roots.to_vec(),
    }
}

/// Applies a previously planned update atomically to a collection of GIT
/// roots.
///
/// All mutations are performed on a clone first. The caller's slice is replaced
/// only after every target has been reached and updated, so a failed path or
/// field write cannot leave a partially updated module.
pub fn apply_blueprint_instance_update(
    plan: &BlueprintInstanceUpdatePlan,
    git_roots: &mut [GffRoot],
) -> Result<BlueprintInstanceUpdateResult, BlueprintInstanceUpdateError> {
    if plan.is_blocked() {
        return Err(BlueprintInstanceUpdateError::Blocked {
            diagnostics: plan.diagnostics.clone(),
        });
    }
    if git_roots.len() != plan.target_roots.len() {
        return Err(BlueprintInstanceUpdateError::RootCountChanged {
            planned: plan.target_roots.len(),
            actual:  git_roots.len(),
        });
    }
    if let Some(git_root_index) = git_roots
        .iter()
        .zip(plan.target_roots.iter())
        .position(|(actual, planned)| actual != planned)
    {
        return Err(BlueprintInstanceUpdateError::RevisionConflict {
            git_root_index,
        });
    }

    let roots_before = git_roots.to_vec();
    let mut staged = roots_before.clone();
    for target in &plan.targets {
        let instance = instance_at_mut(&mut staged, target).map_err(|message| {
            BlueprintInstanceUpdateError::TargetUnavailable {
                target: target.clone(),
                message,
            }
        })?;
        copy_blueprint_fields(plan.kind, &plan.source_root.root, instance).map_err(|message| {
            BlueprintInstanceUpdateError::FieldWrite {
                target: target.clone(),
                message,
            }
        })?;
    }

    let roots_after = staged.clone();
    git_roots.clone_from_slice(&staged);
    Ok(BlueprintInstanceUpdateResult {
        updated_targets: plan.targets.clone(),
        inverse:         BlueprintInstanceUpdateInverse {
            roots_before,
            roots_after,
        },
        diagnostics:     plan.diagnostics.clone(),
    })
}

/// Restores the complete GIT-root collection from an update inverse.
pub fn apply_blueprint_instance_update_inverse(
    inverse: &BlueprintInstanceUpdateInverse,
    git_roots: &mut [GffRoot],
) -> Result<(), BlueprintInstanceUpdateError> {
    if git_roots.len() != inverse.roots_before.len() {
        return Err(BlueprintInstanceUpdateError::InverseRootCountChanged {
            expected: inverse.roots_before.len(),
            actual:   git_roots.len(),
        });
    }
    git_roots.clone_from_slice(&inverse.roots_before);
    Ok(())
}

/// Restores the complete post-update collection from an inverse payload.
///
/// This is useful for redo after the inverse has been applied.
pub fn reapply_blueprint_instance_update_inverse(
    inverse: &BlueprintInstanceUpdateInverse,
    git_roots: &mut [GffRoot],
) -> Result<(), BlueprintInstanceUpdateError> {
    if git_roots.len() != inverse.roots_after.len() {
        return Err(BlueprintInstanceUpdateError::InverseRootCountChanged {
            expected: inverse.roots_after.len(),
            actual:   git_roots.len(),
        });
    }
    git_roots.clone_from_slice(&inverse.roots_after);
    Ok(())
}

/// Copies known blueprint fields into a GIT instance. Missing fields leave
/// existing values intact. Transforms, geometry, IDs and custom fields stay
/// with the placement.
pub fn copy_blueprint_owned_fields(
    kind: BlueprintKind,
    blueprint: &GffRoot,
    instance: &mut GffStruct,
) -> Result<(), String> {
    copy_blueprint_fields(kind, &blueprint.root, instance)
}

fn copy_blueprint_fields(
    kind: BlueprintKind,
    blueprint: &GffStruct,
    instance: &mut GffStruct,
) -> Result<(), String> {
    for (source_label, source_field) in blueprint.fields() {
        if !is_blueprint_owned_field(kind, source_label) {
            continue;
        }

        let destination_label = instance
            .fields()
            .iter()
            .find(|(label, _)| labels_are_aliases(kind, source_label, label))
            .map(|(label, _)| label.clone())
            .unwrap_or_else(|| source_label.clone());

        instance
            .put_field(destination_label, source_field.clone())
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn instance_at_mut<'a>(
    git_roots: &'a mut [GffRoot],
    target: &BlueprintInstanceTarget,
) -> Result<&'a mut GffStruct, String> {
    let root = git_roots
        .get_mut(target.git_root_index)
        .ok_or_else(|| format!("GIT root {} is out of range", target.git_root_index))?;
    let field = root
        .root
        .get_field_mut(&target.list_label)
        .ok_or_else(|| format!("missing list {}", target.list_label))?;
    let GffValue::List(entries) = field.value_mut() else {
        return Err(format!("{} is not a list", target.list_label));
    };
    entries
        .get_mut(target.entry_index)
        .ok_or_else(|| format!("entry {} is out of range", target.entry_index))
}

fn read_required_template_resref(
    blueprint: &GffRoot,
    diagnostics: &mut Vec<BlueprintUpdateDiagnostic>,
) -> Option<String> {
    let Some(field) = blueprint.root.get_field("TemplateResRef") else {
        diagnostics.push(BlueprintUpdateDiagnostic::error(
            "blueprint_missing_template_resref",
            "blueprint has no TemplateResRef field",
            None,
            None,
            None,
        ));
        return None;
    };
    let Some(value) = textual_value(field.value()) else {
        diagnostics.push(BlueprintUpdateDiagnostic::error(
            "blueprint_invalid_template_resref",
            "blueprint TemplateResRef is not a string or ResRef value",
            None,
            None,
            None,
        ));
        return None;
    };
    if value.is_empty() {
        diagnostics.push(BlueprintUpdateDiagnostic::error(
            "blueprint_empty_template_resref",
            "blueprint TemplateResRef is empty",
            None,
            None,
            None,
        ));
        return None;
    }
    Some(value)
}

fn read_instance_identity(
    kind: BlueprintKind,
    entry: &GffStruct,
    diagnostics: &mut Vec<BlueprintUpdateDiagnostic>,
    git_root_index: usize,
    list_label: &str,
    entry_index: usize,
) -> Option<(String, bool)> {
    let template = read_optional_identity_field(
        entry,
        "TemplateResRef",
        diagnostics,
        git_root_index,
        list_label,
        entry_index,
    );
    if template.as_ref().is_some_and(String::is_empty) {
        diagnostics.push(BlueprintUpdateDiagnostic::error(
            "instance_empty_template_resref",
            "instance TemplateResRef is empty",
            Some(git_root_index),
            Some(list_label),
            Some(entry_index),
        ));
        return None;
    }

    if kind != BlueprintKind::Utm {
        let Some(value) = template else {
            diagnostics.push(BlueprintUpdateDiagnostic::error(
                "instance_missing_template_resref",
                "instance has no TemplateResRef field",
                Some(git_root_index),
                Some(list_label),
                Some(entry_index),
            ));
            return None;
        };
        return Some((value, false));
    }

    let legacy = read_optional_identity_field(
        entry,
        "ResRef",
        diagnostics,
        git_root_index,
        list_label,
        entry_index,
    );
    if legacy.as_ref().is_some_and(String::is_empty) {
        diagnostics.push(BlueprintUpdateDiagnostic::error(
            "instance_empty_resref",
            "legacy UTM ResRef is empty",
            Some(git_root_index),
            Some(list_label),
            Some(entry_index),
        ));
        return None;
    }

    match (template, legacy) {
        (Some(template), Some(legacy)) => {
            if normalize_resref(&template) != normalize_resref(&legacy) {
                diagnostics.push(BlueprintUpdateDiagnostic::error(
                    "ambiguous_utm_identity",
                    format!(
                        "UTM instance has conflicting TemplateResRef {:?} and ResRef {:?}",
                        template, legacy
                    ),
                    Some(git_root_index),
                    Some(list_label),
                    Some(entry_index),
                ));
                None
            } else {
                Some((template, false))
            }
        }
        (Some(template), None) => Some((template, false)),
        (None, Some(legacy)) => {
            diagnostics.push(BlueprintUpdateDiagnostic::warning(
                "legacy_utm_identity",
                format!(
                    "UTM instance uses legacy ResRef {:?}; TemplateResRef is preferred",
                    legacy
                ),
                Some(git_root_index),
                Some(list_label),
                Some(entry_index),
            ));
            Some((legacy, true))
        }
        (None, None) => {
            diagnostics.push(BlueprintUpdateDiagnostic::error(
                "instance_missing_utm_identity",
                "UTM instance has neither TemplateResRef nor legacy ResRef",
                Some(git_root_index),
                Some(list_label),
                Some(entry_index),
            ));
            None
        }
    }
}

fn read_optional_identity_field(
    entry: &GffStruct,
    label: &str,
    diagnostics: &mut Vec<BlueprintUpdateDiagnostic>,
    git_root_index: usize,
    list_label: &str,
    entry_index: usize,
) -> Option<String> {
    let field = entry.get_field(label)?;
    let Some(value) = textual_value(field.value()) else {
        diagnostics.push(BlueprintUpdateDiagnostic::error(
            "instance_invalid_identity_type",
            format!("instance {label} is not a string or ResRef value"),
            Some(git_root_index),
            Some(list_label),
            Some(entry_index),
        ));
        return None;
    };
    Some(value)
}

fn textual_value(value: &GffValue) -> Option<String> {
    match value {
        GffValue::CExoString(value) | GffValue::ResRef(value) => Some(value.trim().to_string()),
        _ => None,
    }
}

fn normalize_resref(value: &str) -> String {
    value.trim().to_ascii_lowercase()
}

fn normalize_file_type(value: &str) -> String {
    value.trim().to_ascii_uppercase()
}

fn has_blocking(diagnostics: &[BlueprintUpdateDiagnostic]) -> bool {
    diagnostics
        .iter()
        .any(BlueprintUpdateDiagnostic::is_blocking)
}

fn labels_are_aliases(kind: BlueprintKind, source: &str, target: &str) -> bool {
    if source == target {
        return true;
    }
    let source_lower = source.to_ascii_lowercase();
    let target_lower = target.to_ascii_lowercase();
    if source_lower == target_lower {
        return true;
    }
    if matches!(kind, BlueprintKind::Utm)
        && ((source_lower == "templateresref" && target_lower == "resref")
            || (source_lower == "resref" && target_lower == "templateresref"))
    {
        return true;
    }
    matches!(
        (source_lower.as_str(), target_lower.as_str()),
        ("locname", "localizedname") | ("localizedname", "locname")
    )
}

fn is_blueprint_owned_field(kind: BlueprintKind, label: &str) -> bool {
    let normalized = label.to_ascii_lowercase();
    let common = [
        "templateresref",
        "tag",
        "locname",
        "localizedname",
        "description",
        "appearance",
        "animationstate",
        "faction",
        "conversation",
        "onconversation",
        "onused",
        "onopen",
        "onclosed",
        "onfailtouse",
        "onfailtoopen",
        "onclick",
        "onenter",
        "onexit",
        "onentered",
        "onheartbeat",
        "onuserdefined",
        "onspawn",
        "ondeath",
        "onphysicalattacked",
        "ondamaged",
        "onexhausted",
        "ontraptriggered",
        "ondisarm",
        "onblocked",
        "onacquireitem",
        "oninventorydisturbed",
        "oninvdisturbed",
        "scriptheartbeat",
        "scriptuserdefined",
        "vartable",
        "variablelist",
        "variables",
        "localvariables",
        "paletteid",
        "comment",
    ];
    if common.iter().any(|candidate| *candidate == normalized) {
        return true;
    }

    match kind {
        BlueprintKind::Utd => [
            "generictype",
            "opendirection",
            "loadscreenid",
            "linkedto",
            "transitiondestination",
            "transitiondestin",
            "transitiondesttag",
            "keyrequired",
            "keyname",
            "locked",
            "lockdc",
            "hardness",
            "maxhp",
            "hp",
            "fortsave",
            "reflexsave",
            "willsave",
            "trap",
            "trapdetectdc",
            "trapdisarmdc",
            "trapflag",
            "plot",
            "static",
            "useable",
            "usable",
        ]
        .iter()
        .any(|candidate| *candidate == normalized),
        BlueprintKind::Utp => [
            "static",
            "useable",
            "usable",
            "hasinventory",
            "bodybag",
            "inventory",
            "inventorylist",
            "itemlist",
            "oninventorydisturbed",
            "oninvdisturbed",
            "hardness",
            "maxhp",
            "hp",
            "fortsave",
            "reflexsave",
            "willsave",
            "locked",
            "lockdc",
            "keyrequired",
            "keyname",
            "trap",
            "trapdetectdc",
            "trapdisarmdc",
            "plot",
        ]
        .iter()
        .any(|candidate| *candidate == normalized),
        BlueprintKind::Ute => [
            "active",
            "difficulty",
            "difficultyindex",
            "mincreatures",
            "maxcreatures",
            "reccreatures",
            "reset",
            "resettime",
            "resettimeseconds",
            "respawntime",
            "respawns",
            "spawnoption",
            "playeronly",
            "creaturelist",
        ]
        .iter()
        .any(|candidate| *candidate == normalized),
        BlueprintKind::Utm => [
            "resref",
            "markuppercent",
            "markup",
            "identifyprice",
            "maxbuyprice",
            "blackmarket",
            "storegold",
            "gold",
            "willnotbuy",
            "willonlybuy",
            "armorlist",
            "miscellaneouslist",
            "miscellaneous",
            "potionlist",
            "ringlist",
            "weaponlist",
            "itemlist",
        ]
        .iter()
        .any(|candidate| *candidate == normalized),
        BlueprintKind::Uts => [
            "sounds",
            "playlist",
            "positional",
            "mindistance",
            "maxdistance",
            "volume",
            "pitch",
            "looping",
            "continuous",
            "active",
            "times",
            "interval",
            "intervalvrtn",
            "variation",
            "volumevrtn",
            "priority",
            "pitchvariation",
            "randomposition",
            "randompositionradius",
            "randomrangex",
            "randomrangey",
            "schedule",
            "hourmask",
            "hours",
            "elevation",
        ]
        .iter()
        .any(|candidate| *candidate == normalized),
        BlueprintKind::Utt => [
            "type",
            "triggertype",
            "highlight",
            "cursor",
            "cursortag",
            "highlightheight",
            "portrait",
            "linkedto",
            "linkedtomodule",
            "loadscreenid",
            "trap",
            "trapdetectdc",
            "trapdisarmdc",
            "trapflag",
            "transitiondestination",
            "transitiondestin",
            "transitiondesttag",
            "waypoint",
            "door",
        ]
        .iter()
        .any(|candidate| *candidate == normalized),
        BlueprintKind::Utw => [
            "linkedto",
            "mapnote",
            "mapnoteenabled",
            "hasmapnote",
            "mapnotetext",
            "mapnotecolor",
            "mapnotedisabled",
            "displayname",
        ]
        .iter()
        .any(|candidate| *candidate == normalized),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gff::GffField;

    fn root(file_type: &str, resref: &str) -> GffRoot {
        let mut root = GffRoot::new(file_type);
        root.put_value("TemplateResRef", GffValue::ResRef(resref.to_string()))
            .unwrap_or_else(|error| panic!("insert TemplateResRef: {error}"));
        root
    }

    fn git_root(list_label: &str, entries: Vec<GffStruct>) -> GffRoot {
        let mut root = GffRoot::new("GIT ");
        root.put_value(list_label, GffValue::List(entries))
            .unwrap_or_else(|error| panic!("insert GIT list: {error}"));
        root
    }

    fn entry(id: i32, resref: &str) -> GffStruct {
        let mut entry = GffStruct::new(id);
        entry
            .put_value("TemplateResRef", GffValue::ResRef(resref.to_string()))
            .unwrap_or_else(|error| panic!("insert instance identity: {error}"));
        entry
    }

    fn int_field(structure: &mut GffStruct, label: &str, value: i32) {
        structure
            .put_value(label, GffValue::Int(value))
            .unwrap_or_else(|error| panic!("insert {label}: {error}"));
    }

    #[test]
    fn case_insensitive_match_copies_owned_fields_and_preserves_placement() {
        let mut blueprint = root("UTD ", "Door_Main");
        int_field(&mut blueprint.root, "Appearance", 7);
        blueprint
            .root
            .put_value("Tag", GffValue::CExoString("new_tag".to_string()))
            .unwrap_or_else(|error| panic!("insert tag: {error}"));

        let mut target = entry(42, "door_main");
        int_field(&mut target, "Appearance", 2);
        int_field(&mut target, "XPosition", 12);
        int_field(&mut target, "CustomInstOnly", 99);
        let mut git = git_root("Door List", vec![target]);

        let plan = plan_blueprint_instance_update(BlueprintKind::Utd, &blueprint, &[git.clone()]);
        assert_eq!(plan.impact_count(), 1);
        assert!(!plan.is_blocked());
        let result = apply_blueprint_instance_update(&plan, std::slice::from_mut(&mut git))
            .unwrap_or_else(|error| panic!("apply update: {error}"));
        let updated_target = result
            .updated_targets
            .first()
            .unwrap_or_else(|| panic!("updated target should exist"));
        assert_eq!(updated_target.struct_id, 42);

        let entries = match git.root.get_field("Door List").map(GffField::value) {
            Some(GffValue::List(entries)) => entries,
            other => panic!("expected door list, got {other:?}"),
        };
        let updated = entries
            .first()
            .unwrap_or_else(|| panic!("updated entry should exist"));
        assert_eq!(updated.id, 42);
        assert_eq!(
            updated.get_field("Appearance").map(GffField::value),
            Some(&GffValue::Int(7))
        );
        assert_eq!(
            updated.get_field("XPosition").map(GffField::value),
            Some(&GffValue::Int(12))
        );
        assert_eq!(
            updated.get_field("CustomInstOnly").map(GffField::value),
            Some(&GffValue::Int(99))
        );
    }

    #[test]
    fn utm_accepts_unambiguous_legacy_resref_with_warning() {
        let mut blueprint = root("UTM ", "shop_01");
        int_field(&mut blueprint.root, "Markup", 25);
        let mut legacy = GffStruct::new(9);
        legacy
            .put_value("ResRef", GffValue::CExoString("SHOP_01".to_string()))
            .unwrap_or_else(|error| panic!("insert legacy resref: {error}"));
        let mut git = git_root("StoreList", vec![legacy]);

        let plan = plan_blueprint_instance_update(BlueprintKind::Utm, &blueprint, &[git.clone()]);
        assert_eq!(plan.impact_count(), 1);
        assert!(
            plan.diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "legacy_utm_identity")
        );
        assert!(!plan.is_blocked());
        apply_blueprint_instance_update(&plan, std::slice::from_mut(&mut git))
            .unwrap_or_else(|error| panic!("apply UTM update: {error}"));
        let entries = match git.root.get_field("StoreList").map(GffField::value) {
            Some(GffValue::List(entries)) => entries,
            other => panic!("expected store list, got {other:?}"),
        };
        assert_eq!(
            entries
                .first()
                .and_then(|entry| entry.get_field("Markup"))
                .map(GffField::value),
            Some(&GffValue::Int(25))
        );
        assert!(
            entries
                .first()
                .is_some_and(|entry| entry.get_field("TemplateResRef").is_none())
        );
    }

    #[test]
    fn encounter_update_preserves_geometry_and_custom_fields() {
        let mut blueprint = root("UTE ", "encounter");
        blueprint
            .root
            .put_value("Active", GffValue::Byte(1))
            .unwrap_or_else(|error| panic!("insert active: {error}"));

        let mut point = GffStruct::new(101);
        int_field(&mut point, "X", 3);
        let mut target = entry(17, "ENCOUNTER");
        target
            .put_value("Geometry", GffValue::List(vec![point.clone()]))
            .unwrap_or_else(|error| panic!("insert geometry: {error}"));
        int_field(&mut target, "XPosition", 77);
        int_field(&mut target, "CustomExtension", 88);
        let mut git = git_root("Encounter List", vec![target]);

        let plan = plan_blueprint_instance_update(BlueprintKind::Ute, &blueprint, &[git.clone()]);
        apply_blueprint_instance_update(&plan, std::slice::from_mut(&mut git))
            .unwrap_or_else(|error| panic!("apply encounter update: {error}"));
        let entries = match git.root.get_field("Encounter List").map(GffField::value) {
            Some(GffValue::List(entries)) => entries,
            other => panic!("expected encounter list, got {other:?}"),
        };
        let updated = entries
            .first()
            .unwrap_or_else(|| panic!("updated encounter entry should exist"));
        assert_eq!(updated.id, 17);
        assert_eq!(
            updated.get_field("XPosition").map(GffField::value),
            Some(&GffValue::Int(77))
        );
        assert_eq!(
            updated.get_field("CustomExtension").map(GffField::value),
            Some(&GffValue::Int(88))
        );
        assert_eq!(
            updated.get_field("Geometry").map(GffField::value),
            Some(&GffValue::List(vec![point]))
        );
        assert_eq!(
            updated.get_field("Active").map(GffField::value),
            Some(&GffValue::Byte(1))
        );
    }

    #[test]
    fn malformed_and_ambiguous_targets_block_before_mutation() {
        let blueprint = root("UTM ", "shop");
        let mut ambiguous = GffStruct::new(1);
        ambiguous
            .put_value("TemplateResRef", GffValue::ResRef("shop".to_string()))
            .unwrap_or_else(|error| panic!("insert template: {error}"));
        ambiguous
            .put_value("ResRef", GffValue::ResRef("other".to_string()))
            .unwrap_or_else(|error| panic!("insert resref: {error}"));
        let missing = GffStruct::new(2);
        let mut git = git_root("StoreList", vec![ambiguous, missing]);
        let before = git.clone();

        let plan = plan_blueprint_instance_update(BlueprintKind::Utm, &blueprint, &[git.clone()]);
        assert!(plan.is_blocked());
        assert!(
            plan.diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "ambiguous_utm_identity")
        );
        assert!(
            plan.diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "instance_missing_utm_identity")
        );
        let error = apply_blueprint_instance_update(&plan, std::slice::from_mut(&mut git))
            .err()
            .unwrap_or_else(|| panic!("blocked update unexpectedly succeeded"));
        assert!(matches!(
            error,
            BlueprintInstanceUpdateError::Blocked { .. }
        ));
        assert_eq!(git, before);
    }

    #[test]
    fn revision_conflict_is_all_or_nothing() {
        let mut blueprint = root("UTW ", "waypoint");
        blueprint
            .root
            .put_value("Appearance", GffValue::Int(6))
            .unwrap_or_else(|error| panic!("insert appearance: {error}"));
        let first = git_root("WaypointList", vec![entry(1, "waypoint")]);
        let second = git_root("WaypointList", vec![entry(2, "other")]);
        let mut roots = vec![first, second];
        let plan = plan_blueprint_instance_update(BlueprintKind::Utw, &blueprint, &roots);
        roots
            .get_mut(1)
            .unwrap_or_else(|| panic!("second root should exist"))
            .put_value("ChangedAfterPlan", GffValue::Int(1))
            .unwrap_or_else(|error| panic!("mutate second root: {error}"));
        let before = roots.clone();
        let error = apply_blueprint_instance_update(&plan, &mut roots)
            .err()
            .unwrap_or_else(|| panic!("revision-conflicted update unexpectedly succeeded"));
        assert!(matches!(
            error,
            BlueprintInstanceUpdateError::RevisionConflict {
                git_root_index: 1
            }
        ));
        assert_eq!(roots, before);
    }
}

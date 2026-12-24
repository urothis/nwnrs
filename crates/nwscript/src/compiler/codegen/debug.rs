use std::collections::BTreeMap;

use super::{CodegenError, CodegenOutput, LabelId, engine_structure_index};
use crate::{
    CancellationToken, HirModule, LangSpec, NCS_BINARY_HEADER_SIZE, Ndb, NdbFile, NdbFunction,
    NdbLine, NdbStruct, NdbStructField, NdbType, NdbVariable, SemanticType, SourceId, SourceMap,
};

pub(super) fn build_ndb(
    script: &crate::Script,
    hir: &HirModule,
    langspec: Option<&LangSpec>,
    source_map: &SourceMap,
    root_id: SourceId,
    output: &CodegenOutput,
    cancellation: Option<&CancellationToken>,
) -> Result<Ndb, CodegenError> {
    let mut lines = Vec::new();
    let mut file_order = Vec::new();
    let mut file_indices = BTreeMap::new();

    // Files and function identifiers are registered before dead-code removal.
    // The binary ranges below follow the final layout instead.
    let mut identifiers = BTreeMap::new();
    let mut global_lines = output.lines.iter();
    let mut ordered_lines = Vec::new();
    let globals = output.functions.get("#globals");
    let mut cursor = globals.map(|g| g.start);
    for (index, item) in script.items.iter().enumerate() {
        check_codegen_cancellation(cancellation)?;
        match item {
            crate::TopLevelItem::Global(decl) if decl.ty.is_const => {
                for var in &decl.declarators {
                    identifiers.insert(var.name.as_str(), index);
                }
            }
            crate::TopLevelItem::Global(decl) => {
                for _ in &decl.declarators {
                    if let Some(line) = global_lines.next() {
                        cursor = Some(line.end);
                        ordered_lines.push(*line);
                    }
                }
            }
            crate::TopLevelItem::Struct(decl) => {
                if let Some(label) = cursor {
                    for field in &decl.fields {
                        let span = field.span;
                        if let Some(loc) = source_map
                            .get(span.source_id)
                            .and_then(|f| f.location(span.start))
                        {
                            ordered_lines.push(super::LineDebugInfo {
                                source_id: span.source_id,
                                line_num:  loc.line,
                                start:     label,
                                end:       label,
                            });
                        }
                    }
                }
            }
            crate::TopLevelItem::Function(decl) => {
                identifiers.entry(decl.name.as_str()).or_insert(index);
            }
            crate::TopLevelItem::Include(_) => {}
        }
    }
    for source in ordered_lines.iter().map(|line| line.source_id).chain(
        hir.functions
            .iter()
            .filter(|f| !f.is_builtin && f.body.is_some())
            .map(|f| f.span.source_id),
    ) {
        if let std::collections::btree_map::Entry::Vacant(entry) = file_indices.entry(source) {
            entry.insert(file_order.len());
            file_order.push(source);
        }
    }
    for line in ordered_lines.iter().chain(global_lines) {
        check_codegen_cancellation(cancellation)?;
        let file = source_map.get(line.source_id).ok_or_else(|| {
            CodegenError::new(
                None,
                format!(
                    "debug line references missing source file {}",
                    line.source_id.get()
                ),
            )
        })?;
        let file_num = if let Some(file_num) = file_indices.get(&file.id).copied() {
            file_num
        } else {
            let file_num = file_order.len();
            file_order.push(file.id);
            file_indices.insert(file.id, file_num);
            file_num
        };
        lines.push(NdbLine {
            file_num,
            line_num: line.line_num,
            binary_start: debug_label_offset(output, line.start, "source-line start", None)?,
            binary_end: debug_label_offset(output, line.end, "source-line end", None)?,
        });
    }

    if let std::collections::btree_map::Entry::Vacant(entry) = file_indices.entry(root_id) {
        let root = source_map
            .get(root_id)
            .ok_or_else(|| CodegenError::new(None, "debug root source file is missing"))?;
        entry.insert(file_order.len());
        file_order.push(root.id);
    }

    let mut files = Vec::with_capacity(file_order.len());
    for file_id in file_order {
        check_codegen_cancellation(cancellation)?;
        let file = source_map.get(file_id).ok_or_else(|| {
            CodegenError::new(
                None,
                format!(
                    "debug file table references missing source {}",
                    file_id.get()
                ),
            )
        })?;
        files.push(NdbFile {
            name:    file.name.clone(),
            is_root: file.id == root_id,
        });
    }

    let mut structs = hir
        .structs
        .iter()
        .map(|structure| {
            check_codegen_cancellation(cancellation)?;
            Ok::<_, CodegenError>(NdbStruct {
                label:  structure.name.clone(),
                fields: structure
                    .fields
                    .iter()
                    .map(|field| {
                        check_codegen_cancellation(cancellation)?;
                        Ok(NdbStructField {
                            label: field.name.clone(),
                            ty:    debug_type_for_semantic(&field.ty, hir, langspec)?,
                        })
                    })
                    .collect::<Result<Vec<_>, CodegenError>>()?,
            })
        })
        .collect::<Result<Vec<_>, _>>()?;

    structs.insert(
        0,
        NdbStruct {
            label:  "vector".into(),
            fields: ["x", "y", "z"]
                .into_iter()
                .map(|name| NdbStructField {
                    label: name.into(),
                    ty:    NdbType::Float,
                })
                .collect(),
        },
    );
    let mut seen = std::collections::BTreeSet::new();
    let mut functions = hir
        .functions
        .iter()
        .filter(|function| !function.is_builtin && seen.insert(&function.name))
        .map(|function| {
            check_codegen_cancellation(cancellation)?;
            let (binary_start, binary_end) = match output.functions.get(&function.name) {
                Some(info) if output.label_offsets.contains_key(&info.start) => (
                    debug_label_offset(output, info.start, "function start", Some(function.span))?,
                    debug_label_offset(output, info.end, "function end", Some(function.span))?,
                ),
                _ => (u32::MAX, u32::MAX),
            };
            Ok::<_, CodegenError>(NdbFunction {
                label: function.name.clone(),
                binary_start,
                binary_end,
                return_type: debug_type_for_semantic(&function.return_type, hir, langspec)?,
                args: function
                    .parameters
                    .iter()
                    .map(|parameter| {
                        check_codegen_cancellation(cancellation)?;
                        debug_type_for_semantic(&parameter.ty, hir, langspec)
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            })
        })
        .collect::<Result<Vec<_>, _>>()?;

    // Constants occupy entries in the native identifier table alongside
    // declared functions, with no executable range.
    for global in hir.globals.iter().filter(|g| g.is_const) {
        functions.push(NdbFunction {
            label:        global.name.clone(),
            binary_start: u32::MAX,
            binary_end:   u32::MAX,
            return_type:  debug_type_for_semantic(&global.ty, hir, langspec)?,
            args:         Vec::new(),
        });
    }
    functions.sort_by_key(|f| identifiers.get(f.label.as_str()).copied());
    for name in ["#loader", "#globals"] {
        if let Some(info) = output.functions.get(name) {
            functions.push(NdbFunction {
                label:        name.into(),
                binary_start: debug_label_offset(output, info.start, "wrapper start", None)?,
                binary_end:   debug_label_offset(output, info.end, "wrapper end", None)?,
                return_type:  if name == "#loader"
                    && output.functions.contains_key("StartingConditional")
                    && !output.functions.contains_key("main")
                {
                    NdbType::Int
                } else {
                    NdbType::Void
                },
                args:         Vec::new(),
            });
        }
    }
    let variables = output
        .variables
        .iter()
        .map(|variable| {
            check_codegen_cancellation(cancellation)?;
            Ok::<_, CodegenError>(NdbVariable {
                label:        variable.name.clone(),
                ty:           debug_type_for_semantic(&variable.ty, hir, langspec)?,
                binary_start: debug_label_offset(output, variable.start, "variable start", None)?,
                binary_end:   match variable.end {
                    Some(end) => debug_label_offset(output, end, "variable end", None)?,
                    None => u32::MAX,
                },
                stack_loc:    variable.stack_loc,
            })
        })
        .collect::<Result<Vec<_>, CodegenError>>()?;

    Ok(Ndb {
        files,
        structs,
        functions,
        variables,
        lines,
    })
}

fn check_codegen_cancellation(
    cancellation: Option<&CancellationToken>,
) -> Result<(), CodegenError> {
    if let Some(cancellation) = cancellation {
        cancellation
            .check()
            .map_err(|error| CodegenError::new(None, error.to_string()))?;
    }
    Ok(())
}

fn debug_label_offset(
    output: &CodegenOutput,
    label: LabelId,
    description: &str,
    span: Option<crate::Span>,
) -> Result<u32, CodegenError> {
    let code_offset = output.label_offsets.get(&label).copied().ok_or_else(|| {
        CodegenError::new(
            span,
            format!("missing debug label offset for {description}"),
        )
    })?;
    debug_binary_offset(code_offset, description, span)
}

fn debug_binary_offset(
    code_offset: u32,
    description: &str,
    span: Option<crate::Span>,
) -> Result<u32, CodegenError> {
    const NCS_HEADER_BYTES: u32 = 13;
    debug_assert_eq!(NCS_BINARY_HEADER_SIZE, 13);
    code_offset.checked_add(NCS_HEADER_BYTES).ok_or_else(|| {
        CodegenError::new(
            span,
            format!("{description} debug offset exceeds the NCS address range"),
        )
    })
}

fn debug_type_for_semantic(
    ty: &SemanticType,
    hir: &HirModule,
    langspec: Option<&LangSpec>,
) -> Result<NdbType, CodegenError> {
    Ok(match ty {
        SemanticType::Float => NdbType::Float,
        SemanticType::Int => NdbType::Int,
        SemanticType::Void => NdbType::Void,
        SemanticType::Object => NdbType::Object,
        SemanticType::String => NdbType::String,
        SemanticType::EngineStructure(name) => {
            NdbType::EngineStructure(engine_structure_index(name, langspec)?)
        }
        SemanticType::Struct(name) => {
            let index = hir
                .structs
                .iter()
                .position(|structure| structure.name == *name)
                .ok_or_else(|| {
                    CodegenError::new(None, format!("unknown debug structure {name:?}"))
                })?;
            NdbType::Struct(index + 1)
        }
        SemanticType::Vector => NdbType::Struct(0),
        SemanticType::Action => NdbType::Unknown,
    })
}

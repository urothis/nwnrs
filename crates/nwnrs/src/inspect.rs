use std::{collections::BTreeMap, fs, fs::File, io::BufReader, path::Path};

use nwpkg::{ResourceEncoding, ResourceIdentity, ResourceKind};
use nwscript::compiler;
use nwtypes::{encoding::NwnTextContext, prelude::*, resman::CachePolicy};
use tracing::{debug, info, instrument};

use crate::{
    args::InspectCmd,
    compile::build_install_script_resolver,
    util::{Kind, detect_kind, write_stdout_line},
};

#[instrument(level = "info", skip_all, err, fields(path = %cmd.path.display()))]
pub(crate) fn run_inspect(cmd: &InspectCmd) -> Result<(), String> {
    let path = &cmd.path;
    info!("inspecting file");
    // SET is an authored text resource, not GFF.  Keep this dispatch ahead of
    // the generic suffix detector so the CLI uses the typed tileset parser
    // instead of treating `.set` as unsupported text (or as a malformed GFF).
    if is_set_path(path) {
        debug!("detected SET input");
        return inspect_set(path, inspect_text_context(cmd)?);
    }
    match detect_kind(path) {
        Some(Kind::Erf) => {
            debug!("detected ERF-family input");
            let erf = erf::read_erf_from_file(path).map_err(|error| {
                format!("failed to parse {} as ERF/MOD: {error}", path.display())
            })?;
            write_stdout_line(&format!("{erf:#?}"))
        }
        Some(Kind::Ncs) => {
            debug!("detected NCS input");
            inspect_ncs(cmd)
        }
        Some(Kind::Key) => {
            debug!("detected KEY input");
            let key = key::read_key_table_from_file(path)
                .map_err(|error| format!("failed to parse {} as KEY: {error}", path.display()))?;
            write_stdout_line(&format!("{key:#?}"))
        }
        Some(Kind::Ssf) => {
            debug!("detected SSF input");
            let file = File::open(path)
                .map_err(|error| format!("failed to open {}: {error}", path.display()))?;
            let mut reader = BufReader::new(file);
            let ssf = ssf::read_ssf(&mut reader)
                .map_err(|error| format!("failed to parse {} as SSF: {error}", path.display()))?;
            write_stdout_line(&format!("{ssf:#?}"))
        }
        Some(Kind::Model) => {
            debug!("detected MDL input");
            let summary = inspect_model(path, inspect_text_context(cmd)?)?;
            write_stdout_line(&summary)
        }
        Some(Kind::Texture) => {
            debug!("detected texture input");
            inspect_texture(path)
        }
        Some(Kind::Tlk) => {
            debug!("detected TLK input");
            let tlk = tlk::SingleTlk::from_file(path, CachePolicy::Use)
                .map_err(|error| format!("failed to parse {} as TLK: {error}", path.display()))?;
            write_stdout_line(&format!("{tlk:#?}"))
        }
        Some(Kind::TwoDa) => {
            debug!("detected 2DA input");
            let file = File::open(path)
                .map_err(|error| format!("failed to open {}: {error}", path.display()))?;
            let mut reader = BufReader::new(file);
            let twoda = twoda::read_twoda(&mut reader, inspect_text_context(cmd)?)
                .map_err(|error| format!("failed to parse {} as 2DA: {error}", path.display()))?;
            write_stdout_line(&format!("{twoda:#?}"))
        }
        Some(Kind::Gff) => {
            debug!("detected GFF-family input");
            inspect_gff(path, inspect_text_context(cmd)?)
        }
        Some(Kind::Jui) => {
            debug!("detected JUI input");
            let bytes = fs::read(path)
                .map_err(|error| format!("failed to read {}: {error}", path.display()))?;
            let value = serde_json::from_slice::<serde_json::Value>(&bytes).map_err(|error| {
                format!("failed to parse {} as JUI JSON: {error}", path.display())
            })?;
            let rendered = serde_json::to_string_pretty(&value).map_err(|error| {
                format!("failed to render {} as JUI JSON: {error}", path.display())
            })?;
            write_stdout_line(&rendered)
        }
        None => Err(format!("unsupported file type for {}", path.display())),
    }
}

fn inspect_set(path: &Path, text_context: NwnTextContext) -> Result<(), String> {
    let file =
        File::open(path).map_err(|error| format!("failed to open {}: {error}", path.display()))?;
    let mut reader = BufReader::new(file);
    let set = set::read_set(&mut reader, text_context)
        .map_err(|error| format!("failed to parse {} as SET: {error}", path.display()))?;
    write_stdout_line(&format!("{set:#?}"))
}

fn inspect_gff(path: &Path, text_context: NwnTextContext) -> Result<(), String> {
    let bytes =
        fs::read(path).map_err(|error| format!("failed to read {}: {error}", path.display()))?;
    // GffDocument is the native source-encoding authority. It recognizes the
    // binary/JSON payload itself, so compound JSON names (including PTM/PTT)
    // do not need a CLI-specific suffix branch.
    let document = gff::GffDocument::from_bytes(&bytes, text_context)
        .map_err(|error| format!("failed to parse {} as GFF: {error}", path.display()))?;
    write_stdout_line(&format!("{:#?}", document.root()))
}

fn is_set_path(path: &Path) -> bool {
    ResourceIdentity::from_path(path).ok().map_or_else(
        || {
            path.extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case("set"))
        },
        |identity| {
            identity.kind == ResourceKind::Set && identity.encoding == ResourceEncoding::Binary
        },
    )
}

fn inspect_texture(path: &Path) -> Result<(), String> {
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
        .ok_or_else(|| format!("failed to infer texture format from {}", path.display()))?;
    match extension.as_str() {
        "tga" => {
            let texture = tga::TgaTexture::from_file(path)
                .map_err(|error| format!("failed to parse {} as TGA: {error}", path.display()))?;
            write_stdout_line(&format!("{texture:#?}"))
        }
        "dds" => {
            let texture = dds::DdsTexture::from_file(path)
                .map_err(|error| format!("failed to parse {} as DDS: {error}", path.display()))?;
            write_stdout_line(&format!("{texture:#?}"))
        }
        "plt" => {
            let texture = plt::PltTexture::from_file(path)
                .map_err(|error| format!("failed to parse {} as PLT: {error}", path.display()))?;
            write_stdout_line(&format!("{texture:#?}"))
        }
        _ => Err(format!("unsupported texture format for {}", path.display())),
    }
}

fn inspect_model(path: &Path, text_context: NwnTextContext) -> Result<String, String> {
    let parsed = mdl::ParsedModel::from_file(path, text_context)
        .map_err(|error| format!("failed to parse {} as MDL: {error}", path.display()))?;
    match parsed {
        mdl::ParsedModel::Ascii(model) => Ok(format!("MDL encoding: ascii\n{model:#?}")),
        mdl::ParsedModel::Compiled(model) => {
            let block_kinds = compiled_block_kinds(&model).join(", ");
            Ok(format!(
                "MDL encoding: compiled\nmodel: {}\nnode_count: {}\nanimation_count: \
                 {}\nrecognized_block_kinds: {}\ndiagnostic_count: {}",
                model.name(),
                model.nodes().len(),
                model.animations().len(),
                if block_kinds.is_empty() {
                    "none"
                } else {
                    &block_kinds
                },
                model.diagnostics().len(),
            ))
        }
    }
}

fn inspect_text_context(cmd: &InspectCmd) -> Result<NwnTextContext, String> {
    let language =
        localization::resolve_language(&cmd.language).map_err(|error| error.to_string())?;
    Ok(NwnTextContext::for_language_id(language.id()))
}

fn inspect_ncs(cmd: &InspectCmd) -> Result<(), String> {
    let path = &cmd.path;
    let bytes =
        fs::read(path).map_err(|error| format!("failed to read {}: {error}", path.display()))?;
    let install_resolver = build_install_script_resolver(
        cmd.root.as_deref(),
        cmd.user.as_deref(),
        &cmd.language,
        cmd.load_ovr,
    )
    .map_err(|error| error.message)?;
    let langspec = load_langspec_for_ncs(cmd, install_resolver.as_deref())?;
    let ndb = load_ndb_for_ncs(cmd)?;
    let source_files = ndb
        .as_ref()
        .filter(|_| !cmd.no_source_weave)
        .map(|ndb| load_source_files(path, ndb, install_resolver.as_deref()))
        .unwrap_or_default();
    let rendered = compiler::render_ncs_disassembly_with_ndb(
        &bytes,
        langspec.as_ref(),
        ndb.as_ref(),
        (!source_files.is_empty()).then_some(&source_files),
        compiler::NcsDisassemblyOptions {
            internal_names:    cmd.internal_names,
            max_string_length: cmd.max_string_length,
            labels:            !cmd.no_labels,
            offsets:           !cmd.no_offsets,
            local_offsets:     !cmd.no_local_offsets,
            source_weave:      !cmd.no_source_weave,
        },
    )
    .map_err(|error| format!("failed to disassemble {}: {error}", path.display()))?;
    write_stdout_line(&rendered)
}

fn load_langspec_for_ncs(
    cmd: &InspectCmd,
    install_resolver: Option<&(dyn compiler::ScriptResolver + Send + Sync)>,
) -> Result<Option<compiler::LangSpec>, String> {
    if cmd.no_langspec {
        return Ok(None);
    }
    let bytes = if let Some(candidate) = &cmd.langspec {
        fs::read(candidate)
            .map_err(|error| format!("failed to read {}: {error}", candidate.display()))?
    } else {
        let Some(resolver) = install_resolver else {
            return Ok(None);
        };
        resolver
            .resolve_script_bytes(
                compiler::DEFAULT_LANGSPEC_SCRIPT_NAME,
                compiler::NW_SCRIPT_SOURCE_RES_TYPE,
            )
            .map_err(|error| format!("failed to resolve installed nwscript.nss: {error}"))?
            .ok_or_else(|| "installed nwscript.nss could not be resolved".to_string())?
    };
    compiler::parse_langspec_bytes("nwscript.nss", &bytes)
        .map(Some)
        .map_err(|error| format!("failed to parse nwscript.nss: {error}"))
}

fn load_ndb_for_ncs(cmd: &InspectCmd) -> Result<Option<compiler::Ndb>, String> {
    if cmd.no_ndb {
        return Ok(None);
    }
    let candidate = cmd.path.with_extension("ndb");
    let Some(bytes) = fs::read(&candidate).ok() else {
        if cmd.require_ndb {
            return Err(format!(
                "failed to locate required sibling {}",
                candidate.display()
            ));
        }
        return Ok(None);
    };
    let mut cursor = std::io::Cursor::new(bytes);
    compiler::read_ndb(&mut cursor)
        .map(Some)
        .map_err(|error| format!("failed to parse {}: {error}", candidate.display()))
}

fn load_source_files(
    path: &Path,
    ndb: &compiler::Ndb,
    install_resolver: Option<&(dyn compiler::ScriptResolver + Send + Sync)>,
) -> BTreeMap<String, Vec<String>> {
    let mut files = BTreeMap::new();
    let Some(parent) = path.parent() else {
        return files;
    };

    for file in &ndb.files {
        let candidate = parent.join(format!("{}.nss", file.name));
        let bytes = fs::read(&candidate).ok().or_else(|| {
            install_resolver.and_then(|resolver| {
                resolver
                    .resolve_script_bytes(&file.name, compiler::NW_SCRIPT_SOURCE_RES_TYPE)
                    .ok()
                    .flatten()
            })
        });
        let Some(bytes) = bytes else {
            continue;
        };
        let text = nwtypes::encoding::NwnText::decode(
            &bytes,
            nwtypes::encoding::LegacyEncoding::Windows1252,
        )
        .display_text();
        files.insert(
            file.name.clone(),
            text.lines().map(str::to_string).collect(),
        );
    }

    files
}

fn compiled_block_kinds(model: &mdl::BinaryModel) -> Vec<&'static str> {
    let mut kinds = std::collections::BTreeSet::new();
    for node in model.nodes().iter().chain(
        model
            .animations()
            .iter()
            .flat_map(|animation| animation.nodes.iter()),
    ) {
        if node.content.has_header {
            kinds.insert("header");
        }
        if node.content.has_light {
            kinds.insert("light");
        }
        if node.content.has_emitter {
            kinds.insert("emitter");
        }
        if node.content.has_camera {
            kinds.insert("camera");
        }
        if node.content.has_reference {
            kinds.insert("reference");
        }
        if node.content.has_mesh {
            kinds.insert("mesh");
        }
        if node.content.has_skin {
            kinds.insert("skin");
        }
        if node.content.has_anim {
            kinds.insert("animmesh");
        }
        if node.content.has_dangly {
            kinds.insert("danglymesh");
        }
        if node.content.has_aabb {
            kinds.insert("aabb");
        }
    }
    kinds.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use std::{error::Error, path::Path};

    use nwscript::compiler;
    use nwtypes::{
        encoding::NwnTextContext,
        prelude::{self as nwn, gff},
        test_support::{
            materialize_bytes_to_temp_file, materialize_resource_to_temp_file,
            propagate_game_resource_error, require_game_resource,
        },
    };

    use super::{
        compiled_block_kinds, inspect_model, inspect_ncs, inspect_set, is_set_path, run_inspect,
    };
    use crate::args::InspectCmd;

    #[test]
    fn rejects_unsupported_extensions_before_reading() {
        let err = run_inspect(&InspectCmd {
            internal_names:    false,
            max_string_length: 15,
            require_ndb:       false,
            no_ndb:            false,
            no_source_weave:   false,
            no_local_offsets:  false,
            no_labels:         false,
            no_offsets:        false,
            no_langspec:       false,
            langspec:          None,
            root:              None,
            user:              None,
            language:          "english".to_string(),
            load_ovr:          false,
            path:              Path::new("unsupported.xyz").to_path_buf(),
        })
        .expect_err("inspect should fail");
        assert!(err.contains("unsupported file type"));
        assert!(err.contains("unsupported.xyz"));
    }

    #[test]
    fn inspect_set_uses_the_typed_tileset_parser() -> Result<(), Box<dyn Error>> {
        let path = materialize_bytes_to_temp_file(
            b"[GENERAL]\nName=smoke\n\n[TILE0]\nModel=smoke_tile\n",
            "inspect_test.set",
        )?;
        run_inspect(&InspectCmd {
            internal_names: false,
            max_string_length: 15,
            require_ndb: false,
            no_ndb: false,
            no_source_weave: false,
            no_local_offsets: false,
            no_labels: false,
            no_offsets: false,
            no_langspec: false,
            langspec: None,
            root: None,
            user: None,
            language: "english".to_string(),
            load_ovr: false,
            path,
        })
        .expect("SET inspect should succeed");
        Ok(())
    }

    #[test]
    fn inspect_set_parser_errors_are_typed() -> Result<(), Box<dyn Error>> {
        let path = materialize_bytes_to_temp_file(b"[GENERAL]\nName=empty\n", "inspect_empty.set")?;
        let error =
            inspect_set(&path, NwnTextContext::english()).expect_err("empty SET should fail");
        assert!(error.contains("as SET"));
        assert!(!error.contains("unsupported file type"));
        Ok(())
    }

    #[test]
    fn inspect_routes_compound_plot_json_to_the_gff_json_parser() -> Result<(), Box<dyn Error>> {
        let path = materialize_bytes_to_temp_file(
            br#"{"__data_type":"PTT ","ResList":{"type":"list","value":[]}}"#,
            "inspect_plot_template.ptt.json",
        )?;
        run_inspect(&InspectCmd {
            internal_names: false,
            max_string_length: 15,
            require_ndb: false,
            no_ndb: false,
            no_source_weave: false,
            no_local_offsets: false,
            no_labels: false,
            no_offsets: false,
            no_langspec: false,
            langspec: None,
            root: None,
            user: None,
            language: "english".to_string(),
            load_ovr: false,
            path,
        })
        .expect("PTT JSON inspect should succeed");
        Ok(())
    }

    #[test]
    fn inspect_suffix_dispatch_is_case_insensitive_for_set_and_plot_json() {
        assert!(is_set_path(Path::new("TILES.SET")));
        let ptm = nwpkg::ResourceIdentity::from_path(Path::new("PLOT.PTM.JSON"))
            .expect("PTM compound identity");
        let ptt = nwpkg::ResourceIdentity::from_path(Path::new("TEMPLATE.PTT.JSON"))
            .expect("PTT compound identity");
        assert_eq!(ptm.kind, nwpkg::ResourceKind::Ptm);
        assert_eq!(ptt.kind, nwpkg::ResourceKind::Ptt);
        assert_eq!(ptm.encoding, nwpkg::ResourceEncoding::Json);
        assert_eq!(ptt.encoding, nwpkg::ResourceEncoding::Json);
        assert_eq!(
            nwpkg::ResourceIdentity::from_path(Path::new("PLOT.PTM"))
                .expect("PTM binary identity")
                .encoding,
            nwpkg::ResourceEncoding::Binary
        );
    }

    #[test]
    fn inspect_routes_binary_ptm_and_compound_json_ptt_through_gff_document()
    -> Result<(), Box<dyn Error>> {
        let binary_path = materialize_bytes_to_temp_file(
            &write_gff_fixture("PTM ")?,
            "inspect_plot_manager.ptm",
        )?;
        run_inspect(&InspectCmd {
            internal_names:    false,
            max_string_length: 15,
            require_ndb:       false,
            no_ndb:            false,
            no_source_weave:   false,
            no_local_offsets:  false,
            no_labels:         false,
            no_offsets:        false,
            no_langspec:       false,
            langspec:          None,
            root:              None,
            user:              None,
            language:          "english".to_string(),
            load_ovr:          false,
            path:              binary_path,
        })?;
        Ok(())
    }

    fn write_gff_fixture(file_type: &str) -> Result<Vec<u8>, Box<dyn Error>> {
        let mut output = std::io::Cursor::new(Vec::new());
        gff::write_gff_root(
            &mut output,
            &gff::GffRoot::new(file_type),
            NwnTextContext::english(),
        )?;
        Ok(output.into_inner())
    }

    #[test]
    #[ignore = "requires an installed copy of NWN:EE"]
    fn compiled_model_summary_reports_encoding_and_counts() -> Result<(), Box<dyn Error>> {
        let fixture = match compiled_fixture() {
            Ok(path) => path,
            Err(error) => return propagate_game_resource_error(error),
        };
        let summary = inspect_model(&fixture, NwnTextContext::english())
            .expect("compiled inspect should succeed");
        assert!(summary.contains("MDL encoding: compiled"));
        assert!(summary.contains("model: a_ba2"));
        assert!(summary.contains("node_count: 57"));
        assert!(summary.contains("animation_count: 20"));
        assert!(summary.contains("recognized_block_kinds:"));
        Ok(())
    }

    #[test]
    #[ignore = "requires an installed copy of NWN:EE"]
    fn compiled_model_block_kinds_include_header_and_mesh() -> Result<(), Box<dyn Error>> {
        let fixture = match compiled_fixture() {
            Ok(path) => path,
            Err(error) => return propagate_game_resource_error(error),
        };
        let model =
            nwn::mdl::BinaryModel::from_file(&fixture).expect("compiled fixture should parse");
        let kinds = compiled_block_kinds(&model);
        assert!(kinds.contains(&"header"));
        assert!(kinds.contains(&"mesh"));
        Ok(())
    }

    #[test]
    fn inspect_ncs_renders_disassembly() -> Result<(), Box<dyn Error>> {
        let bytes = compiler::encode_ncs_instructions(&[compiler::NcsInstruction {
            opcode:  compiler::NcsOpcode::Ret,
            auxcode: compiler::NcsAuxCode::None,
            extra:   Vec::new(),
        }])?;
        let path = materialize_bytes_to_temp_file(&bytes, "inspect_test.ncs")?;

        inspect_ncs(&InspectCmd {
            internal_names: false,
            max_string_length: 15,
            require_ndb: false,
            no_ndb: false,
            no_source_weave: false,
            no_local_offsets: false,
            no_labels: false,
            no_offsets: false,
            no_langspec: false,
            langspec: None,
            root: None,
            user: None,
            language: "english".to_string(),
            load_ovr: false,
            path,
        })
        .expect("ncs inspect should succeed");
        Ok(())
    }

    fn compiled_fixture() -> Result<std::path::PathBuf, Box<dyn Error>> {
        require_game_resource(materialize_resource_to_temp_file(
            "a_ba2",
            nwn::mdl::MODEL_RES_TYPE,
        ))
    }
}

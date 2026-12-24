//! Black-box tests for the production stdio transport.

// The harness deliberately panics on a malformed test frame or failed child
// process so a protocol regression is reported at the exact exchange that
// failed. These allowances are scoped to this integration test only.
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::question_mark)]

use std::{
    io::{BufRead, BufReader, Read, Write},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    time::Duration,
};

use lsp_types as lsp;
use serde_json::{Value, json};
use url::Url;

fn write_frame(input: &mut ChildStdin, value: &Value) {
    let bytes = serde_json::to_vec(value).expect("JSON-RPC value");
    write!(input, "Content-Length: {}\r\n\r\n", bytes.len()).expect("frame header");
    input.write_all(&bytes).expect("frame body");
    input.flush().expect("flush frame");
}

fn read_frame(output: &mut BufReader<ChildStdout>) -> Value {
    let mut content_length = None;
    loop {
        let mut line = String::new();
        output.read_line(&mut line).expect("frame header");
        assert!(!line.is_empty(), "server closed stdio before a frame");
        if line == "\r\n" {
            break;
        }
        if let Some(length) = line.strip_prefix("Content-Length:") {
            content_length = Some(length.trim().parse::<usize>().expect("content length"));
        }
    }
    let length = content_length.expect("content length header");
    let mut bytes = vec![0; length];
    output.read_exact(&mut bytes).expect("frame body");
    serde_json::from_slice(&bytes).expect("JSON-RPC body")
}

fn read_response(output: &mut BufReader<ChildStdout>, id: &Value) -> Value {
    loop {
        let message = read_frame(output);
        if message.get("id") == Some(id) {
            return message;
        }
        // Notifications (including diagnostics) and server requests may be
        // interleaved with request responses.  They are intentionally left
        // in the stream and ignored by this request-specific helper rather
        // than making the test depend on worker scheduling.
    }
}

fn read_diagnostics(output: &mut BufReader<ChildStdout>, uri: &str) -> Value {
    loop {
        let message = read_frame(output);
        if message["method"] == json!("textDocument/publishDiagnostics")
            && message["params"]["uri"] == json!(uri)
        {
            return message;
        }
    }
}

fn request_and_assert_success(
    input: &mut ChildStdin,
    output: &mut BufReader<ChildStdout>,
    id: i64,
    method: &str,
    params: Value,
) -> Value {
    let id = json!(id);
    write_frame(
        input,
        &json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }),
    );
    let response = read_response(output, &id);
    assert_eq!(response["jsonrpc"], json!("2.0"));
    assert!(
        response.get("error").is_none(),
        "{method} returned an error: {}",
        response["error"]
    );
    assert!(response.get("result").is_some(), "{method} omitted result");
    response
}

fn request_if_advertised(
    input: &mut ChildStdin,
    output: &mut BufReader<ChildStdout>,
    capabilities: &Value,
    capability: &str,
    next_id: &mut i64,
    method: &str,
    params: Value,
) -> Option<Value> {
    if capabilities.get(capability).is_none() {
        return None;
    }
    let response = request_and_assert_success(input, output, *next_id, method, params);
    *next_id += 1;
    Some(response)
}

fn nested_provider_flag(capabilities: &Value, provider: &str, flag: &str) -> bool {
    capabilities
        .get(provider)
        .and_then(|provider| provider.get(flag))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn nested_provider_nested_flag(
    capabilities: &Value,
    provider: &str,
    parent: &str,
    flag: &str,
) -> bool {
    capabilities
        .get(provider)
        .and_then(|provider| provider.get(parent))
        .and_then(|parent| parent.get(flag))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn wait_for_child(child: &mut Child) -> std::process::ExitStatus {
    for _ in 0..40 {
        if let Some(status) = child.try_wait().expect("poll child") {
            return status;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    child.kill().expect("kill hung child");
    child.wait().expect("wait killed child")
}

#[test]
fn lsp_version_is_human_readable_without_starting_stdio() {
    let binary = std::env::var_os("CARGO_BIN_EXE_lsp").expect("Cargo should provide lsp binary");
    let output = Command::new(binary)
        .arg("--version")
        .output()
        .expect("run lsp --version");
    assert!(output.status.success());
    let version = String::from_utf8(output.stdout).expect("version is UTF-8");
    assert!(version.starts_with("nwlsp "));
    assert!(output.stderr.is_empty());
}

#[test]
fn stdio_binary_handles_lifecycle_and_malformed_json_rpc() {
    let binary = std::env::var_os("CARGO_BIN_EXE_lsp").expect("Cargo should provide lsp binary");
    let directory = tempfile::tempdir().expect("script workspace");
    let root = directory.path().canonicalize().expect("workspace path");
    let document_uri = Url::from_file_path(root.join("main.nss"))
        .expect("script URI")
        .to_string();
    let mut child = Command::new(binary)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn lsp binary");
    let mut input = child.stdin.take().expect("child stdin");
    let stdout = child.stdout.take().expect("child stdout");
    let mut output = BufReader::new(stdout);
    write_frame(
        &mut input,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "processId": null,
                "rootUri": null,
                "capabilities": {
                    "general": { "positionEncodings": ["utf-16"] }
                },
                "workspaceFolders": []
            }
        }),
    );
    let initialize = read_frame(&mut output);
    assert_eq!(initialize["id"], json!(1));
    assert!(initialize["result"]["capabilities"]["textDocumentSync"].is_object());
    write_frame(
        &mut input,
        &json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }),
    );
    write_frame(
        &mut input,
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": {
                "textDocument": {
                    "uri": document_uri.clone(),
                    "languageId": "nwscript",
                    "version": 1,
                    "text": "void main() {}"
                }
            }
        }),
    );
    let diagnostics = read_frame(&mut output);
    assert_eq!(
        diagnostics["method"],
        json!("textDocument/publishDiagnostics")
    );
    write_frame(
        &mut input,
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didChange",
            "params": {
                "textDocument": {
                    "uri": document_uri,
                    "version": 2
                },
                "contentChanges": [{ "text": "void main() { int value = 1; }" }]
            }
        }),
    );
    let changed_diagnostics = read_frame(&mut output);
    assert_eq!(
        changed_diagnostics["method"],
        json!("textDocument/publishDiagnostics")
    );
    write_frame(
        &mut input,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "shutdown",
            "params": null
        }),
    );
    let shutdown = read_frame(&mut output);
    assert_eq!(shutdown["id"], json!(2));
    assert!(shutdown["result"].is_null());
    write_frame(
        &mut input,
        &json!({ "jsonrpc": "2.0", "method": "exit", "params": null }),
    );
    drop(input);
    assert!(wait_for_child(&mut child).success());

    let mut malformed = Command::new(
        std::env::var_os("CARGO_BIN_EXE_lsp").expect("Cargo should provide lsp binary"),
    )
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .spawn()
    .expect("spawn lsp binary for malformed JSON-RPC");
    let mut malformed_input = malformed.stdin.take().expect("malformed stdin");
    malformed_input
        .write_all(b"Content-Length: 7\r\n\r\n{broken")
        .expect("malformed frame");
    malformed_input.flush().expect("flush malformed frame");
    drop(malformed_input);
    assert!(!wait_for_child(&mut malformed).success());
}

#[test]
fn stdio_manifest_overlay_routes_authority_queries_and_safe_actions() {
    let directory = tempfile::tempdir().expect("manifest workspace");
    let root = directory.path().canonicalize().expect("workspace path");
    let source_directory = root.join("src");
    std::fs::create_dir_all(&source_directory).expect("source directory");
    std::fs::write(source_directory.join("main.nss"), b"void main() {}\n").expect("source file");
    let root_uri = Url::from_directory_path(&root)
        .expect("workspace URI")
        .to_string();
    let manifest_uri = Url::from_file_path(root.join("nwpkg.toml"))
        .expect("manifest URI")
        .to_string();
    let manifest_text = "[project]\nname = \"demo\"\nkind = \"mod\"\n[source]\npath = \"src\"\n";
    let binary = std::env::var_os("CARGO_BIN_EXE_lsp").expect("Cargo should provide lsp binary");
    let mut child = Command::new(binary)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn lsp binary");
    let mut input = child.stdin.take().expect("child stdin");
    let stdout = child.stdout.take().expect("child stdout");
    let mut output = BufReader::new(stdout);

    let initialize = request_and_assert_success(
        &mut input,
        &mut output,
        1,
        "initialize",
        json!({
            "processId": null,
            "rootUri": root_uri.clone(),
            "workspaceFolders": [{ "uri": root_uri, "name": "manifest-workspace" }],
            "capabilities": {
                "general": { "positionEncodings": ["utf-16"] },
                "workspace": {
                    "didChangeWatchedFiles": { "dynamicRegistration": false }
                }
            },
            "initializationOptions": {
                "nwlsp": {
                    "inlayHints": {
                        "parameterNames": "literals",
                        "enumValues": true
                    }
                }
            }
        }),
    );
    assert!(initialize["result"]["capabilities"].is_object());
    write_frame(
        &mut input,
        &json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }),
    );

    write_frame(
        &mut input,
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": {
                "textDocument": {
                    "uri": manifest_uri.clone(),
                    "languageId": "toml",
                    "version": 1,
                    "text": manifest_text
                }
            }
        }),
    );
    let opened = read_diagnostics(&mut output, &manifest_uri);
    assert!(opened["params"]["diagnostics"].as_array().is_some());

    let path_position = json!({
        "textDocument": { "uri": manifest_uri.clone() },
        "position": { "line": 4, "character": 8 }
    });
    let completion = request_and_assert_success(
        &mut input,
        &mut output,
        2,
        "textDocument/completion",
        path_position.clone(),
    );
    assert!(
        completion["result"]
            .as_array()
            .is_some_and(|items| { items.iter().any(|item| item["label"] == json!("src")) })
    );

    let hover = request_and_assert_success(
        &mut input,
        &mut output,
        3,
        "textDocument/hover",
        json!({
            "textDocument": { "uri": manifest_uri.clone() },
            "position": { "line": 0, "character": 1 }
        }),
    );
    assert!(hover["result"]["contents"].is_object());

    let symbols = request_and_assert_success(
        &mut input,
        &mut output,
        4,
        "textDocument/documentSymbol",
        json!({ "textDocument": { "uri": manifest_uri.clone() } }),
    );
    assert!(
        symbols["result"]
            .as_array()
            .is_some_and(|items| !items.is_empty())
    );

    // A full change is still an exact UTF-8 manifest update. The new source
    // path is then resolved by nwpkg's authoritative filesystem definition
    // query, while the server remains unaware of TOML schema semantics.
    let changed_text = manifest_text.replace("path = \"src\"", "path = \"src/main.nss\"");
    write_frame(
        &mut input,
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didChange",
            "params": {
                "textDocument": { "uri": manifest_uri.clone(), "version": 2 },
                "contentChanges": [{ "text": changed_text.clone() }]
            }
        }),
    );
    let _changed = read_diagnostics(&mut output, &manifest_uri);
    let definition = request_and_assert_success(
        &mut input,
        &mut output,
        5,
        "textDocument/definition",
        path_position.clone(),
    );
    assert!(definition["result"].as_array().is_some_and(|items| {
        items
            .first()
            .and_then(|item| item["uri"].as_str())
            .is_some_and(|uri| uri.contains("src/main.nss"))
    }));

    // Invalid enum text is diagnosed by the package authority and produces a
    // client-applied quick fix; no package file is written by the server.
    let invalid_text = changed_text.replace("kind = \"mod\"", "kind = \"invalid\"");
    write_frame(
        &mut input,
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didChange",
            "params": {
                "textDocument": { "uri": manifest_uri.clone(), "version": 3 },
                "contentChanges": [{ "text": invalid_text }]
            }
        }),
    );
    let invalid = read_diagnostics(&mut output, &manifest_uri);
    let diagnostics = invalid["params"]["diagnostics"]
        .as_array()
        .expect("manifest diagnostics array")
        .clone();
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic["code"] == json!("nwpkg.schema")
            || diagnostic["code"] == json!("nwpkg.validation")
    }));
    let actions = request_and_assert_success(
        &mut input,
        &mut output,
        6,
        "textDocument/codeAction",
        json!({
            "textDocument": { "uri": manifest_uri.clone() },
            "range": {
                "start": { "line": 2, "character": 0 },
                "end": { "line": 2, "character": 20 }
            },
            "context": { "diagnostics": diagnostics }
        }),
    );
    assert!(
        actions["result"]
            .as_array()
            .is_some_and(|items| !items.is_empty())
    );

    // Manifest text is never sent through NWScript-only analysis endpoints.
    let semantic_tokens = request_and_assert_success(
        &mut input,
        &mut output,
        7,
        "textDocument/semanticTokens/full",
        json!({ "textDocument": { "uri": manifest_uri.clone() } }),
    );
    assert!(
        semantic_tokens["result"]["data"]
            .as_array()
            .is_some_and(|items| items.is_empty())
    );
    let formatting = request_and_assert_success(
        &mut input,
        &mut output,
        8,
        "textDocument/formatting",
        json!({
            "textDocument": { "uri": manifest_uri.clone() },
            "options": { "tabSize": 4, "insertSpaces": true }
        }),
    );
    assert!(
        formatting["result"]
            .as_array()
            .is_some_and(|items| items.is_empty())
    );

    write_frame(
        &mut input,
        &json!({ "jsonrpc": "2.0", "id": 9, "method": "shutdown", "params": null }),
    );
    let shutdown = read_response(&mut output, &json!(9));
    assert!(shutdown["result"].is_null());
    write_frame(
        &mut input,
        &json!({ "jsonrpc": "2.0", "method": "exit", "params": null }),
    );
    drop(input);
    assert!(wait_for_child(&mut child).success());
}

#[test]
fn stdio_binary_routes_every_advertised_real_analysis_request() {
    let binary = std::env::var_os("CARGO_BIN_EXE_lsp").expect("Cargo should provide lsp binary");
    let directory = tempfile::tempdir().expect("script workspace");
    let root = directory.path().canonicalize().expect("workspace path");
    let document_uri = Url::from_file_path(root.join("main.nss"))
        .expect("script URI")
        .to_string();
    let mut child = Command::new(binary)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn lsp binary");
    let mut input = child.stdin.take().expect("child stdin");
    let stdout = child.stdout.take().expect("child stdout");
    let mut output = BufReader::new(stdout);

    write_frame(
        &mut input,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "processId": null,
                "rootUri": null,
                "workspaceFolders": [],
                "capabilities": {
                    "general": { "positionEncodings": ["utf-16"] }
                }
            }
        }),
    );
    let initialize = read_response(&mut output, &json!(1));
    assert!(initialize["result"]["capabilities"].is_object());
    let capabilities = initialize["result"]["capabilities"].clone();

    write_frame(
        &mut input,
        &json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }),
    );
    write_frame(
        &mut input,
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": {
                "textDocument": {
                    "uri": document_uri.clone(),
                    "languageId": "nwscript",
                    "version": 1,
                    "text": "void main() {}"
                }
            }
        }),
    );
    let opened_diagnostics = read_frame(&mut output);
    assert_eq!(
        opened_diagnostics["method"],
        json!("textDocument/publishDiagnostics")
    );
    write_frame(
        &mut input,
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didChange",
            "params": {
                "textDocument": { "uri": document_uri.clone(), "version": 2 },
                "contentChanges": [{ "text": "void helper() {}\nvoid main() { helper(); }" }]
            }
        }),
    );
    let changed_diagnostics = read_frame(&mut output);
    assert_eq!(
        changed_diagnostics["method"],
        json!("textDocument/publishDiagnostics")
    );

    let position = json!({
        "textDocument": { "uri": document_uri.clone() },
        "position": { "line": 0, "character": 5 }
    });
    let mut next_id = 10;
    request_if_advertised(
        &mut input,
        &mut output,
        &capabilities,
        "completionProvider",
        &mut next_id,
        "textDocument/completion",
        position.clone(),
    );
    if nested_provider_flag(&capabilities, "completionProvider", "resolveProvider") {
        request_if_advertised(
            &mut input,
            &mut output,
            &capabilities,
            "completionProvider",
            &mut next_id,
            "completionItem/resolve",
            json!({ "label": "probe", "kind": 1, "data": "nwlsp-stdio-probe" }),
        );
    }
    request_if_advertised(
        &mut input,
        &mut output,
        &capabilities,
        "signatureHelpProvider",
        &mut next_id,
        "textDocument/signatureHelp",
        position.clone(),
    );
    request_if_advertised(
        &mut input,
        &mut output,
        &capabilities,
        "hoverProvider",
        &mut next_id,
        "textDocument/hover",
        position.clone(),
    );
    request_if_advertised(
        &mut input,
        &mut output,
        &capabilities,
        "declarationProvider",
        &mut next_id,
        "textDocument/declaration",
        position.clone(),
    );
    request_if_advertised(
        &mut input,
        &mut output,
        &capabilities,
        "definitionProvider",
        &mut next_id,
        "textDocument/definition",
        position.clone(),
    );
    request_if_advertised(
        &mut input,
        &mut output,
        &capabilities,
        "implementationProvider",
        &mut next_id,
        "textDocument/implementation",
        position.clone(),
    );
    request_if_advertised(
        &mut input,
        &mut output,
        &capabilities,
        "typeDefinitionProvider",
        &mut next_id,
        "textDocument/typeDefinition",
        position.clone(),
    );
    request_if_advertised(
        &mut input,
        &mut output,
        &capabilities,
        "referencesProvider",
        &mut next_id,
        "textDocument/references",
        json!({
            "textDocument": { "uri": document_uri.clone() },
            "position": { "line": 0, "character": 5 },
            "context": { "includeDeclaration": true }
        }),
    );
    request_if_advertised(
        &mut input,
        &mut output,
        &capabilities,
        "documentHighlightProvider",
        &mut next_id,
        "textDocument/documentHighlight",
        position.clone(),
    );
    request_if_advertised(
        &mut input,
        &mut output,
        &capabilities,
        "documentSymbolProvider",
        &mut next_id,
        "textDocument/documentSymbol",
        json!({ "textDocument": { "uri": document_uri.clone() } }),
    );
    let workspace_symbols = request_if_advertised(
        &mut input,
        &mut output,
        &capabilities,
        "workspaceSymbolProvider",
        &mut next_id,
        "workspace/symbol",
        json!({ "query": "main" }),
    );
    if nested_provider_flag(&capabilities, "workspaceSymbolProvider", "resolveProvider") {
        let symbol = workspace_symbols
            .as_ref()
            .and_then(|response| response["result"].as_array())
            .and_then(|symbols| symbols.first())
            .cloned()
            .unwrap_or_else(|| {
                json!({
                    "name": "main",
                    "kind": 12,
                    "location": {
                        "uri": document_uri.clone(),
                        "range": {
                            "start": { "line": 0, "character": 0 },
                            "end": { "line": 0, "character": 14 }
                        }
                    },
                    "data": "nwlsp-stdio-probe"
                })
            });
        request_if_advertised(
            &mut input,
            &mut output,
            &capabilities,
            "workspaceSymbolProvider",
            &mut next_id,
            "workspaceSymbol/resolve",
            symbol,
        );
    }
    request_if_advertised(
        &mut input,
        &mut output,
        &capabilities,
        "documentLinkProvider",
        &mut next_id,
        "textDocument/documentLink",
        json!({ "textDocument": { "uri": document_uri.clone() } }),
    );
    let code_lens = request_if_advertised(
        &mut input,
        &mut output,
        &capabilities,
        "codeLensProvider",
        &mut next_id,
        "textDocument/codeLens",
        json!({ "textDocument": { "uri": document_uri.clone() } }),
    );
    if let Some(response) = code_lens {
        let lenses: Vec<lsp::CodeLens> =
            serde_json::from_value(response["result"].clone()).expect("typed code lens result");
        assert!(capabilities.get("executeCommandProvider").is_none());
        if let Some(lens) = lenses.iter().find(|lens| {
            lens.command
                .as_ref()
                .is_some_and(|command| command.command == "nwlsp.showReferences")
        }) {
            let command = lens.command.as_ref().expect("code lens command");
            let execute = request_and_assert_success(
                &mut input,
                &mut output,
                next_id,
                "workspace/executeCommand",
                json!({
                    "command": command.command,
                    "arguments": command.arguments.clone().unwrap_or_default()
                }),
            );
            next_id += 1;
            let locations: Vec<lsp::Location> = serde_json::from_value(execute["result"].clone())
                .expect("typed showReferences locations");
            assert!(
                !locations.is_empty(),
                "a real reference-count lens should resolve at least one location"
            );
        }
    }
    request_if_advertised(
        &mut input,
        &mut output,
        &capabilities,
        "codeActionProvider",
        &mut next_id,
        "textDocument/codeAction",
        json!({
            "textDocument": { "uri": document_uri.clone() },
            "range": {
                "start": { "line": 0, "character": 0 },
                "end": { "line": 0, "character": 31 }
            },
            "context": { "diagnostics": [] }
        }),
    );
    if capabilities.get("semanticTokensProvider").is_some() {
        let full = request_and_assert_success(
            &mut input,
            &mut output,
            next_id,
            "textDocument/semanticTokens/full",
            json!({ "textDocument": { "uri": document_uri.clone() } }),
        );
        next_id += 1;
        if nested_provider_flag(&capabilities, "semanticTokensProvider", "range") {
            request_and_assert_success(
                &mut input,
                &mut output,
                next_id,
                "textDocument/semanticTokens/range",
                json!({
                    "textDocument": { "uri": document_uri.clone() },
                    "range": {
                        "start": { "line": 0, "character": 0 },
                        "end": { "line": 0, "character": 31 }
                    }
                }),
            );
            next_id += 1;
        }
        if nested_provider_nested_flag(&capabilities, "semanticTokensProvider", "full", "delta") {
            let result_id = full["result"]["resultId"]
                .as_str()
                .expect("full semantic token result id");
            request_and_assert_success(
                &mut input,
                &mut output,
                next_id,
                "textDocument/semanticTokens/full/delta",
                json!({
                    "textDocument": { "uri": document_uri.clone() },
                    "previousResultId": result_id
                }),
            );
            next_id += 1;
        }
    }
    request_if_advertised(
        &mut input,
        &mut output,
        &capabilities,
        "inlayHintProvider",
        &mut next_id,
        "textDocument/inlayHint",
        json!({
            "textDocument": { "uri": document_uri.clone() },
            "range": {
                "start": { "line": 0, "character": 0 },
                "end": { "line": 0, "character": 31 }
            }
        }),
    );
    request_if_advertised(
        &mut input,
        &mut output,
        &capabilities,
        "foldingRangeProvider",
        &mut next_id,
        "textDocument/foldingRange",
        json!({ "textDocument": { "uri": document_uri.clone() } }),
    );
    request_if_advertised(
        &mut input,
        &mut output,
        &capabilities,
        "selectionRangeProvider",
        &mut next_id,
        "textDocument/selectionRange",
        json!({
            "textDocument": { "uri": document_uri.clone() },
            "positions": [{ "line": 0, "character": 5 }]
        }),
    );
    request_if_advertised(
        &mut input,
        &mut output,
        &capabilities,
        "documentFormattingProvider",
        &mut next_id,
        "textDocument/formatting",
        json!({
            "textDocument": { "uri": document_uri.clone() },
            "options": { "tabSize": 4, "insertSpaces": true }
        }),
    );
    request_if_advertised(
        &mut input,
        &mut output,
        &capabilities,
        "documentRangeFormattingProvider",
        &mut next_id,
        "textDocument/rangeFormatting",
        json!({
            "textDocument": { "uri": document_uri.clone() },
            "range": {
                "start": { "line": 0, "character": 0 },
                "end": { "line": 0, "character": 31 }
            },
            "options": { "tabSize": 4, "insertSpaces": true }
        }),
    );
    request_if_advertised(
        &mut input,
        &mut output,
        &capabilities,
        "documentOnTypeFormattingProvider",
        &mut next_id,
        "textDocument/onTypeFormatting",
        json!({
            "textDocument": { "uri": document_uri.clone() },
            "position": { "line": 0, "character": 14 },
            "ch": "}",
            "options": { "tabSize": 4, "insertSpaces": true }
        }),
    );
    let call_hierarchy = request_if_advertised(
        &mut input,
        &mut output,
        &capabilities,
        "callHierarchyProvider",
        &mut next_id,
        "textDocument/prepareCallHierarchy",
        position.clone(),
    );
    if let Some(response) = &call_hierarchy {
        let items: Vec<lsp::CallHierarchyItem> = serde_json::from_value(response["result"].clone())
            .expect("typed call hierarchy prepare result");
        if let Some(item) = items.first() {
            assert!(item.selection_range.start <= item.selection_range.end);
            assert!(
                item.data.is_some(),
                "call hierarchy context data is required"
            );
        }
    }
    if capabilities.get("callHierarchyProvider").is_some() {
        let item = call_hierarchy
            .as_ref()
            .and_then(|response| response["result"].as_array())
            .and_then(|items| items.first())
            .cloned()
            .unwrap_or_else(|| {
                json!({
                    "name": "main",
                    "kind": 12,
                    "uri": document_uri.clone(),
                    "range": {
                        "start": { "line": 0, "character": 0 },
                        "end": { "line": 0, "character": 14 }
                    },
                    "selectionRange": {
                        "start": { "line": 0, "character": 5 },
                        "end": { "line": 0, "character": 14 }
                    },
                    "data": "nwlsp-stdio-call-context"
                })
            });
        let incoming = request_if_advertised(
            &mut input,
            &mut output,
            &capabilities,
            "callHierarchyProvider",
            &mut next_id,
            "callHierarchy/incomingCalls",
            json!({ "item": item.clone() }),
        );
        if let Some(response) = incoming {
            let _: Vec<lsp::CallHierarchyIncomingCall> =
                serde_json::from_value(response["result"].clone())
                    .expect("typed incoming call hierarchy result");
        }
        let outgoing = request_if_advertised(
            &mut input,
            &mut output,
            &capabilities,
            "callHierarchyProvider",
            &mut next_id,
            "callHierarchy/outgoingCalls",
            json!({ "item": item }),
        );
        if let Some(response) = outgoing {
            let _: Vec<lsp::CallHierarchyOutgoingCall> =
                serde_json::from_value(response["result"].clone())
                    .expect("typed outgoing call hierarchy result");
        }
    }

    if capabilities
        .get("renameProvider")
        .and_then(|provider| provider.get("prepareProvider"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        request_and_assert_success(
            &mut input,
            &mut output,
            next_id,
            "textDocument/prepareRename",
            position.clone(),
        );
        next_id += 1;
    }
    if capabilities.get("renameProvider").is_some() {
        request_and_assert_success(
            &mut input,
            &mut output,
            next_id,
            "textDocument/rename",
            json!({
                "textDocument": { "uri": document_uri.clone() },
                "position": { "line": 0, "character": 5 },
                "newName": "renamed_main"
            }),
        );
        next_id += 1;
    }

    // Exercise the wire cancellation path.  The request may complete before
    // the cancellation notification is observed; either a successful result
    // or the protocol-defined cancellation error is correct in that race.
    let canceled_id = next_id;
    write_frame(
        &mut input,
        &json!({
            "jsonrpc": "2.0",
            "id": canceled_id,
            "method": "textDocument/definition",
            "params": position
        }),
    );
    write_frame(
        &mut input,
        &json!({
            "jsonrpc": "2.0",
            "method": "$/cancelRequest",
            "params": { "id": canceled_id }
        }),
    );
    let canceled = read_response(&mut output, &json!(canceled_id));
    assert!(
        canceled.get("result").is_some() || canceled["error"]["code"] == json!(-32800),
        "unexpected cancellation response: {canceled}"
    );

    write_frame(
        &mut input,
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didClose",
            "params": { "textDocument": { "uri": document_uri } }
        }),
    );
    request_and_assert_success(&mut input, &mut output, 1000, "shutdown", Value::Null);
    write_frame(
        &mut input,
        &json!({ "jsonrpc": "2.0", "method": "exit", "params": null }),
    );
    drop(input);
    assert!(wait_for_child(&mut child).success());
}

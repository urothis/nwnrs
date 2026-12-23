//! Public-dialect boundary tests for the strict vanilla compiler.

use nwscript::{
    CancellationToken,
    compiler::{
        CompilerResourceLimits, InMemoryScriptResolver, SourceFile, SourceId, SourceLoadOptions,
        lex_text, load_source_bundle, parse_bytes, parse_resolved_script, parse_source,
        parse_source_bundle, parse_source_bundle_with_cancellation, parse_text, parse_tokens,
        parse_tokens_with_limits,
    },
};

const LANGUAGE_OWNED_SYNTAX: &[(&str, &str)] = &[
    (
        "ordinary source define",
        "#define VALUE 7\nvoid main() { int value = VALUE; }",
    ),
    ("integer enum", "enum State { Off, On } void main() {}"),
    (
        "float enum",
        "enum Ratio : float { Low = 0.5f, High = 1.0f } void main() {}",
    ),
    ("type alias", "type Alias = int; void main() {}"),
    (
        "scoped enum variant",
        "enum State { Off } void main() { int value = State::Off; }",
    ),
    (
        "match expression",
        "void main() { int value = match 1 { _ => 1 }; }",
    ),
    ("static assertion", "static_assert(1); void main() {}"),
    (
        "compiler attribute",
        "#[nwnrs::event::module_load::before] void main() {}",
    ),
    (
        "declarative macro definition",
        "macro_rules! make { () => {} } void main() {}",
    ),
    (
        "procedural macro definition",
        "proc_macro! tools::emit { } void main() {}",
    ),
    ("bang macro call", "void main() { tools::emit!(); }"),
    ("quotation", "void main() { quote! { int value = 1; }; }"),
];

#[test]
fn public_parser_rejects_language_owned_extensions() {
    for (name, source) in LANGUAGE_OWNED_SYNTAX {
        assert!(
            parse_text(SourceId::new(0), source, None).is_err(),
            "strict backend accepted {name}: {source}"
        );
    }
}

#[test]
fn every_public_parser_route_rejects_language_owned_syntax() {
    for (name, source) in LANGUAGE_OWNED_SYNTAX {
        let source_id = SourceId::new(31);
        let tokens = lex_text(source_id, source).expect("extension fixture should lex");
        assert!(
            parse_tokens(tokens.clone(), None).is_err(),
            "parse_tokens accepted {name}"
        );
        assert!(
            parse_tokens_with_limits(tokens, None, CompilerResourceLimits::default()).is_err(),
            "parse_tokens_with_limits accepted {name}"
        );

        let source_file = SourceFile::new(source_id, "strict.nss", source.as_bytes().to_vec());
        assert!(
            parse_source(&source_file, None).is_err(),
            "parse_source accepted {name}"
        );
        assert!(
            parse_bytes(source_id, source.as_bytes(), None).is_err(),
            "parse_bytes accepted {name}"
        );

        let mut resolver = InMemoryScriptResolver::new();
        resolver.insert_source("strict.nss", source.as_bytes().to_vec());
        let bundle = load_source_bundle(&resolver, "strict.nss", SourceLoadOptions::default())
            .expect("load extension fixture");
        assert!(
            parse_source_bundle(&bundle, None).is_err(),
            "parse_source_bundle accepted {name}"
        );
        assert!(
            parse_source_bundle_with_cancellation(&bundle, None, &CancellationToken::new())
                .is_err(),
            "parse_source_bundle_with_cancellation accepted {name}"
        );
        assert!(
            parse_resolved_script(&resolver, "strict.nss", SourceLoadOptions::default(), None,)
                .is_err(),
            "parse_resolved_script accepted {name}"
        );
    }
}

#[test]
fn public_parser_retains_vanilla_magic_literals() {
    parse_text(
        SourceId::new(0),
        "void main() { object self = OBJECT_SELF; string file = __FILE__; }",
        None,
    )
    .expect("vanilla magic literals");
}

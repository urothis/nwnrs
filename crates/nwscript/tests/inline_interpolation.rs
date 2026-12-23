#![cfg(feature = "inline")]
#![allow(missing_docs)]

use std::error::Error;

use nwscript::prelude::*;

type TestResult = Result<(), Box<dyn Error>>;

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

#[test]
fn typed_scalars_and_validated_wrappers_interpolate() -> TestResult {
    let name = NwIdent::new("GeneratedMain")?;
    let text = NwStringLiteral::new("Café \"hero\"\n")?;
    let number = 7_i32;
    let fraction = NwFloatLiteral::new(1.25)?;
    let enabled = true;
    let disabled = false;
    let body: NwScriptSource = nwscript! {
        int nested = 1;
    };

    let source: NwScriptSource = nwscript! {
        void $name()
        {
            int number = $number;
            float fraction = $fraction;
            string text = $text;
            if ($enabled && !$disabled)
            {
                $body
            }
        }
    };

    let bytes = source.as_bytes();
    assert!(contains_bytes(bytes, b"GeneratedMain"));
    assert!(contains_bytes(bytes, b"7"));
    assert!(contains_bytes(bytes, b"1.25"));
    assert!(contains_bytes(bytes, b"TRUE"));
    assert!(contains_bytes(bytes, b"FALSE"));
    assert!(contains_bytes(bytes, b"\\xe9"));
    assert!(contains_bytes(bytes, b"\\\"hero\\\""));
    assert!(contains_bytes(bytes, b"\\n"));
    assert!(contains_bytes(bytes, b"nested"));
    Ok(())
}

#[test]
fn include_directives_and_extended_attributes_are_ordinary_source() {
    let source: NwScriptSource = nwscript! {
        #include "nwscript"
        #[nwnrs::generated]
        void main() {}
    };

    let bytes = source.as_bytes();
    assert!(contains_bytes(bytes, b"#include"));
    assert!(contains_bytes(bytes, b"nwscript"));
    assert!(contains_bytes(bytes, b"#"));
    assert!(contains_bytes(bytes, b"nwnrs"));
}

#[test]
fn interpolated_include_paths_stay_on_the_directive_line() {
    let first = NwStringLiteral::new("families/creature").expect("include path");
    let second = NwStringLiteral::new("families/event").expect("include path");
    let includes = [
        nwscript! { #include $first },
        nwscript! { #include $second },
    ];
    let source = nwscript! {
        void GeneratedBeforeIncludes() {}
        $($includes)*
    };
    let text = std::str::from_utf8(source.as_bytes()).expect("ASCII source");
    assert!(
        text.contains("}\n#include \"families/creature\""),
        "{text:?}"
    );
    assert!(text.contains("#include \"families/creature\"\n#include \"families/event\""));
}

#[test]
fn borrowed_star_and_separated_repetitions_leave_inputs_usable() -> TestResult {
    let statements = vec![nwscript! { int first = 1; }, nwscript! { int second = 2; }];
    let names = vec![NwIdent::new("first")?, NwIdent::new("second")?];

    let source: NwScriptSource = nwscript! {
        void main()
        {
            $($statements)*
        }
        int $($names),*;
    };

    let bytes = source.as_bytes();
    assert!(contains_bytes(bytes, b"first"));
    assert!(contains_bytes(bytes, b"second"));
    assert_eq!(statements.len(), 2);
    assert_eq!(names.len(), 2);
    Ok(())
}

#[test]
fn optional_repetition_uses_option_and_omits_none() -> TestResult {
    let present = Some(nwscript! {
        int present = 1;
    });
    let absent: Option<NwScriptSource> = None;

    let source: NwScriptSource = nwscript! {
        void main()
        {
            $($present)?
            $($absent)?
        }
    };

    let bytes = source.as_bytes();
    assert!(contains_bytes(bytes, b"present"));
    assert!(!contains_bytes(bytes, b"absent"));
    Ok(())
}

#[test]
fn non_empty_plus_repetition_is_typed() -> TestResult {
    let values = NwNonEmpty::try_from(vec![
        nwscript! { int first = 1; },
        nwscript! { int second = 2; },
    ])?;

    let source: NwScriptSource = nwscript! {
        void main()
        {
            $($values)+
        }
    };

    assert!(contains_bytes(source.as_bytes(), b"first"));
    assert!(contains_bytes(source.as_bytes(), b"second"));
    Ok(())
}

#[test]
fn nested_repetition_walks_borrowed_collections() {
    let rows = vec![
        vec![nwscript! { int first = 1; }, nwscript! { int second = 2; }],
        vec![nwscript! { int third = 3; }],
    ];

    let source: NwScriptSource = nwscript! {
        void main()
        {
            $($($rows)*;)*
        }
    };

    let bytes = source.as_bytes();
    assert!(contains_bytes(bytes, b"first"));
    assert!(contains_bytes(bytes, b"second"));
    assert!(contains_bytes(bytes, b"third"));
    assert_eq!(rows.len(), 2);
    assert_eq!(rows.first().map(Vec::len), Some(2));
}

#[test]
fn repeated_collections_zip_to_the_shortest_input() -> TestResult {
    let names = vec![NwIdent::new("first")?, NwIdent::new("second")?];
    let values = vec![10_i32, 20_i32, 30_i32];

    let source: NwScriptSource = nwscript! {
        void main()
        {
            $($names = $values;)*
        }
    };

    let bytes = source.as_bytes();
    assert!(contains_bytes(bytes, b"first"));
    assert!(contains_bytes(bytes, b"second"));
    assert!(contains_bytes(bytes, b"10"));
    assert!(contains_bytes(bytes, b"20"));
    assert!(!contains_bytes(bytes, b"30"));
    assert_eq!(names.len(), 2);
    assert_eq!(values.len(), 3);
    Ok(())
}

#[test]
fn scalar_values_inside_repetitions_are_reused() -> TestResult {
    let names = vec![NwIdent::new("first")?, NwIdent::new("second")?];
    let initial = 42_i32;
    let optional_name = Some(NwIdent::new("optional")?);
    let non_empty_names = NwNonEmpty::try_from(vec![NwIdent::new("third")?])?;

    let source: NwScriptSource = nwscript! {
        int $($names = $initial;)*
        int $($optional_name = $initial;)?
        int $($non_empty_names = $initial;)+
    };

    let bytes = source.as_bytes();
    assert_eq!(
        bytes
            .windows(b"42".len())
            .filter(|part| *part == b"42")
            .count(),
        4
    );
    assert_eq!(initial, 42);
    assert_eq!(names.len(), 2);
    assert!(optional_name.is_some());
    assert_eq!(non_empty_names.len(), 1);
    Ok(())
}

#[test]
fn docs_can_be_interpolated_as_source_fragments() -> TestResult {
    let name = NwIdent::new("AbilityChange")?;
    let summary = NwDocText::new("Changes an ability score.\nThe change is observable.")?;
    let details = vec![
        NwDocText::new("The before phase runs first.")?.to_source(),
        NwDocText::new("The after phase runs second.")?.to_source(),
    ];
    let standalone = nwscript! {
        /// Standalone documentation for $name.
    };

    let source: NwScriptSource = nwscript! {
        $standalone
        /// $summary
        $($details)*
        void $name();
    };

    let bytes = source.as_bytes();
    assert!(contains_bytes(
        bytes,
        b"/// Standalone documentation for AbilityChange."
    ));
    assert!(contains_bytes(bytes, b"/// Changes an ability score."));
    assert!(contains_bytes(bytes, b"/// The change is observable."));
    assert!(contains_bytes(bytes, b"/// The before phase runs first."));
    assert!(contains_bytes(bytes, b"/// The after phase runs second."));
    assert!(contains_bytes(bytes, b"void AbilityChange"));
    Ok(())
}

#[test]
fn documentation_repetition_uses_the_documentation_grammar() -> TestResult {
    let details = vec![
        NwDocText::new("First detail.")?,
        NwDocText::new("Second detail.")?,
    ];
    let source: NwScriptSource = nwscript! {
        /// $($details)*
        void documented();
    };

    assert!(contains_bytes(source.as_bytes(), b"/// First detail."));
    assert!(contains_bytes(source.as_bytes(), b"/// Second detail."));
    assert_eq!(details.len(), 2);
    Ok(())
}

struct CustomName(NwIdent);

impl ToNwTokens for CustomName {
    fn to_nw_tokens(&self, output: &mut NwScriptBuilder) {
        output.push(&self.0);
    }
}

impl ToNwDoc for CustomName {
    fn to_nw_doc(&self, output: &mut NwDocBuilder) {
        output.push(&self.0);
    }
}

#[test]
fn custom_generator_types_can_implement_both_conversion_traits() -> TestResult {
    let name = CustomName(NwIdent::new("CustomGenerated")?);
    let source: NwScriptSource = nwscript! {
        /// Generated documentation for $name.
        void $name();
    };

    assert!(contains_bytes(
        source.as_bytes(),
        b"/// Generated documentation for CustomGenerated."
    ));
    assert!(contains_bytes(source.as_bytes(), b"void CustomGenerated"));
    Ok(())
}

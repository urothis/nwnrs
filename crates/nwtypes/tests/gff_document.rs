#![allow(missing_docs)]
#![cfg(feature = "gff")]

use std::error::Error;

use nwtypes::{
    encoding::NwnTextContext,
    gff::{
        GffDocument, GffEdit, GffPath, GffResourceQuery, GffResourceReference,
        GffResourceResolution, GffResourceResolver, GffSourceEncoding, GffValue,
    },
};

struct Resolver;

impl GffResourceResolver for Resolver {
    fn resolve(
        &self,
        query: &GffResourceQuery,
    ) -> Result<Option<GffResourceResolution>, nwtypes::gff::GffResolveError> {
        let mut result = GffResourceResolution::new(query.reference.clone());
        result.label = Some("Chicken".to_string());
        Ok(Some(result))
    }
}

#[test]
fn json_save_as_binary_and_back_keeps_semantic_root() -> Result<(), Box<dyn Error>> {
    let json = br#"{
  "__data_type": "UTC ",
  "Tag": { "type": "cexostring", "value": "nw_chicken" }
}"#;
    let mut document = GffDocument::from_json_bytes(json, NwnTextContext::english())?;
    let binary = document.to_bytes_as(GffSourceEncoding::Binary)?;
    assert_eq!(document.source_encoding(), GffSourceEncoding::Json);
    document.mark_saved(&binary, GffSourceEncoding::Binary)?;
    assert_eq!(document.source_encoding(), GffSourceEncoding::Binary);
    assert_eq!(document.to_bytes()?, binary);
    assert_eq!(document.root().file_type, "UTC ");
    assert_eq!(
        document
            .root()
            .root
            .get_field("Tag")
            .map(|field| field.value()),
        Some(&GffValue::CExoString("nw_chicken".to_string()))
    );
    Ok(())
}

#[test]
fn root_edits_are_available_without_a_document_wrapper() -> Result<(), Box<dyn Error>> {
    let mut root = nwtypes::gff::GffRoot::new("JRL ");
    root.put_value("Tag", GffValue::CExoString("before".to_string()))?;
    let result = root.apply_edit(GffEdit::SetField {
        path:  GffPath::field("Tag"),
        value: GffValue::CExoString("after".to_string()),
    })?;
    assert_eq!(
        root.root.get_field("Tag").map(|field| field.value()),
        Some(&GffValue::CExoString("after".to_string()))
    );
    let mut document =
        GffDocument::from_root(root, GffSourceEncoding::Json, NwnTextContext::english())?;
    document.apply_inverse(&result.inverse)?;
    assert_eq!(
        document
            .root()
            .root
            .get_field("Tag")
            .map(|field| field.value()),
        Some(&GffValue::CExoString("before".to_string()))
    );
    Ok(())
}

#[test]
fn resolver_contract_is_metadata_only_by_default() -> Result<(), Box<dyn Error>> {
    let query = GffResourceQuery::new(GffResourceReference::new("nw_chicken"));
    assert!(!query.include_bytes);
    let resolved = Resolver
        .resolve(&query)?
        .ok_or_else(|| std::io::Error::other("missing result"))?;
    assert_eq!(resolved.label.as_deref(), Some("Chicken"));
    assert!(resolved.bytes.is_none());
    Ok(())
}

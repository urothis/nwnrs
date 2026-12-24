#![allow(missing_docs)]
#![cfg(all(
    feature = "erf",
    feature = "gff",
    feature = "install",
    feature = "ssf",
    feature = "tlk",
    feature = "twoda"
))]

mod support;

use std::{error::Error, io::Cursor};

use nwtypes::{
    encoding::NwnTextContext,
    gff::{
        GffField, GffRoot, GffStruct, GffValue, gff_root_from_json_bytes, gff_root_to_json_bytes,
        read_gff_root, write_gff_root,
    },
};
use support::{test_shipped_file, test_shipped_resource_by_extension};

#[test]
fn edited_source_backed_gff_preserves_value_edit() -> Result<(), Box<dyn Error>> {
    let mut parsed = source_gff_fixture()?;
    parsed.put_value("nr_test_cmt", GffValue::CExoString("before".to_string()))?;
    parsed.put_value("nr_test_cmt", GffValue::CExoString("after".to_string()))?;

    let mut output = Cursor::new(Vec::new());
    write_gff_root(&mut output, &parsed, NwnTextContext::default())?;
    let reparsed = read_gff_root(
        &mut Cursor::new(output.into_inner()),
        NwnTextContext::default(),
    )?;
    let comment = reparsed
        .root
        .get_field("nr_test_cmt")
        .and_then(|field| match field.value() {
            GffValue::CExoString(value) => Some(value.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("comment field missing"));
    assert_eq!(comment, "after");
    Ok(())
}

#[test]
fn edited_source_backed_gff_allows_structural_field_edits() -> Result<(), Box<dyn Error>> {
    let mut parsed = source_gff_fixture()?;
    parsed.put_value("nr_test_rm", GffValue::Int(7))?;
    parsed.root.remove("nr_test_rm");
    parsed.put_value("nr_test_str", GffValue::Struct(GffStruct::new(7)))?;

    let mut output = Cursor::new(Vec::new());
    write_gff_root(&mut output, &parsed, NwnTextContext::default())?;
    let reparsed = read_gff_root(
        &mut Cursor::new(output.into_inner()),
        NwnTextContext::default(),
    )?;

    assert!(reparsed.root.get_field("nr_test_rm").is_none());
    assert!(matches!(
        reparsed
            .root
            .get_field("nr_test_str")
            .map(|field| field.value()),
        Some(GffValue::Struct(_))
    ));
    Ok(())
}

#[test]
fn edited_source_backed_gff_allows_list_resize() -> Result<(), Box<dyn Error>> {
    let mut parsed = source_gff_fixture()?;
    parsed.put_value(
        "nr_test_items",
        GffValue::List(vec![GffStruct::new(1), GffStruct::new(2)]),
    )?;
    parsed.put_value("nr_test_items", GffValue::List(vec![GffStruct::new(1)]))?;

    let mut output = Cursor::new(Vec::new());
    write_gff_root(&mut output, &parsed, NwnTextContext::default())?;
    let reparsed = read_gff_root(
        &mut Cursor::new(output.into_inner()),
        NwnTextContext::default(),
    )?;

    assert!(matches!(
        reparsed
            .root
            .get_field("nr_test_items")
            .map(|field| field.value()),
        Some(GffValue::List(items)) if items.len() == 1
    ));
    Ok(())
}

#[test]
#[ignore = "requires an installed copy of NWN:EE"]
fn gff_roundtrip() -> Result<(), Box<dyn Error>> {
    test_shipped_resource_by_extension("gff")
}

#[test]
#[ignore = "requires an installed copy of NWN:EE"]
fn bic_roundtrip() -> Result<(), Box<dyn Error>> {
    test_shipped_file("bic")
}

#[test]
#[ignore = "requires an installed copy of NWN:EE"]
fn dlg_roundtrip() -> Result<(), Box<dyn Error>> {
    test_shipped_resource_by_extension("dlg")
}

#[test]
#[ignore = "requires an installed copy of NWN:EE"]
fn itp_roundtrip() -> Result<(), Box<dyn Error>> {
    test_shipped_resource_by_extension("itp")
}

#[test]
fn existing_empty_binary_label_is_retained_when_another_field_changes() -> Result<(), Box<dyn Error>>
{
    let mut source = GffRoot::new("ITP ");
    source.put_value("Existing", GffValue::Int(7))?;
    source.put_value("Changed", GffValue::Int(1))?;

    let mut encoded = Cursor::new(Vec::new());
    write_gff_root(&mut encoded, &source, NwnTextContext::default())?;
    let mut malformed = encoded.into_inner();
    let label_offset = u32::from_le_bytes(
        malformed
            .get(24..28)
            .ok_or_else(|| std::io::Error::other("missing label offset"))?
            .try_into()?,
    ) as usize;
    malformed
        .get_mut(label_offset..label_offset + 16)
        .ok_or_else(|| std::io::Error::other("missing first label"))?
        .fill(0);

    let mut parsed = read_gff_root(
        &mut Cursor::new(malformed.clone()),
        NwnTextContext::default(),
    )?;
    assert_eq!(
        parsed.fields().first().map(|(label, _)| label.as_str()),
        Some("")
    );

    let mut unchanged = Cursor::new(Vec::new());
    write_gff_root(&mut unchanged, &parsed, NwnTextContext::default())?;
    assert_eq!(unchanged.into_inner(), malformed);

    parsed.put_value("Changed", GffValue::Int(2))?;
    let mut edited = Cursor::new(Vec::new());
    write_gff_root(&mut edited, &parsed, NwnTextContext::default())?;
    let edited = edited.into_inner();
    let edited_label_offset = u32::from_le_bytes(
        edited
            .get(24..28)
            .ok_or_else(|| std::io::Error::other("missing edited label offset"))?
            .try_into()?,
    ) as usize;
    let edited_label_end = edited_label_offset
        .checked_add(16)
        .ok_or_else(|| std::io::Error::other("edited label range overflows"))?;
    let edited_label = edited
        .get(edited_label_offset..edited_label_end)
        .ok_or_else(|| std::io::Error::other("missing edited first label"))?;
    assert_eq!(edited_label, &[0_u8; 16]);

    let reparsed = read_gff_root(&mut Cursor::new(edited), NwnTextContext::default())?;
    assert_eq!(
        reparsed.fields().first().map(|(label, _)| label.as_str()),
        Some("")
    );
    assert_eq!(
        reparsed
            .root
            .get_field("Changed")
            .and_then(|field| match field.value() {
                GffValue::Int(value) => Some(*value),
                _ => None,
            }),
        Some(2)
    );
    Ok(())
}

#[test]
fn existing_empty_json_key_round_trips_and_can_be_written_to_binary() -> Result<(), Box<dyn Error>>
{
    let json = br#"{"__data_type":"ITP ","":{"type":"int","value":7},"Tag":{"type":"cexostring","value":"demo"}}"#;
    let mut parsed = gff_root_from_json_bytes(json)?;
    assert_eq!(
        parsed.fields().first().map(|(label, _)| label.as_str()),
        Some("")
    );
    let canonical = gff_root_to_json_bytes(&parsed)?;
    let reparsed_json = gff_root_from_json_bytes(&canonical)?;
    assert_eq!(
        reparsed_json
            .fields()
            .first()
            .map(|(label, _)| label.as_str()),
        Some("")
    );

    parsed.put_value("Tag", GffValue::CExoString("updated".to_string()))?;
    let mut encoded = Cursor::new(Vec::new());
    write_gff_root(&mut encoded, &parsed, NwnTextContext::default())?;
    let reparsed = read_gff_root(
        &mut Cursor::new(encoded.into_inner()),
        NwnTextContext::default(),
    )?;
    assert_eq!(
        reparsed.fields().first().map(|(label, _)| label.as_str()),
        Some("")
    );
    Ok(())
}

#[test]
fn authored_invalid_labels_remain_rejected() -> Result<(), Box<dyn Error>> {
    let mut root = GffRoot::new("ITP ");
    for label in ["", "é", "12345678901234567"] {
        assert!(
            root.put_value(label, GffValue::Int(1)).is_err(),
            "put_value should reject {label:?}"
        );
    }
    root.put_value("Valid", GffValue::Int(1))?;
    assert!(
        root.root
            .insert_field(0, "", GffField::new(GffValue::Int(2)))
            .is_err()
    );
    assert!(root.root.rename_field("Valid", "").is_err());
    Ok(())
}

#[test]
#[ignore = "requires an installed copy of NWN:EE"]
fn utc_roundtrip() -> Result<(), Box<dyn Error>> {
    test_shipped_resource_by_extension("utc")
}

#[test]
#[ignore = "requires an installed copy of NWN:EE"]
fn utd_roundtrip() -> Result<(), Box<dyn Error>> {
    test_shipped_resource_by_extension("utd")
}

#[test]
#[ignore = "requires an installed copy of NWN:EE"]
fn ute_roundtrip() -> Result<(), Box<dyn Error>> {
    test_shipped_resource_by_extension("ute")
}

#[test]
#[ignore = "requires an installed copy of NWN:EE"]
fn uti_roundtrip() -> Result<(), Box<dyn Error>> {
    test_shipped_resource_by_extension("uti")
}

#[test]
#[ignore = "requires an installed copy of NWN:EE"]
fn utm_roundtrip() -> Result<(), Box<dyn Error>> {
    test_shipped_resource_by_extension("utm")
}

#[test]
#[ignore = "requires an installed copy of NWN:EE"]
fn utp_roundtrip() -> Result<(), Box<dyn Error>> {
    test_shipped_resource_by_extension("utp")
}

#[test]
#[ignore = "requires an installed copy of NWN:EE"]
fn uts_roundtrip() -> Result<(), Box<dyn Error>> {
    test_shipped_resource_by_extension("uts")
}

#[test]
#[ignore = "requires an installed copy of NWN:EE"]
fn utt_roundtrip() -> Result<(), Box<dyn Error>> {
    test_shipped_resource_by_extension("utt")
}

#[test]
#[ignore = "requires an installed copy of NWN:EE"]
fn utw_roundtrip() -> Result<(), Box<dyn Error>> {
    test_shipped_resource_by_extension("utw")
}

fn source_gff_fixture() -> Result<GffRoot, Box<dyn Error>> {
    let mut root = GffRoot::new("GFF ");
    root.put_value("Tag", GffValue::CExoString("fixture".into()))?;
    let mut output = Cursor::new(Vec::new());
    write_gff_root(&mut output, &root, NwnTextContext::default())?;
    output.set_position(0);
    Ok(read_gff_root(&mut output, NwnTextContext::default())?)
}

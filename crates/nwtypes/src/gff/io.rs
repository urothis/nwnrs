use std::io::{self, Read, Seek, SeekFrom, Write};

use nwtypes::{encoding::prelude::*, io::prelude::*};
use tracing::{debug, instrument};

use crate::gff::{
    GffCExoLocString, GffError, GffField, GffFieldKind, GffFieldProvenance, GffResult, GffRoot,
    GffStruct, GffStructProvenance, GffValue, HEADER_SIZE, ensure_label, gff_root_from_json_bytes,
};

#[derive(Debug, Clone)]
struct Header {
    struct_offset:        u32,
    struct_count:         u32,
    field_offset:         u32,
    field_count:          u32,
    label_offset:         u32,
    label_count:          u32,
    field_data_offset:    u32,
    field_data_size:      u32,
    field_indices_offset: u32,
    field_indices_size:   u32,
    list_indices_offset:  u32,
    list_indices_size:    u32,
}

#[derive(Debug, Clone)]
struct RawStructEntry {
    id:             i32,
    data_or_offset: i32,
    field_count:    i32,
}

#[derive(Debug, Clone)]
struct RawFieldEntry {
    field_kind:     GffFieldKind,
    label_index:    i32,
    data_or_offset: i32,
}

#[derive(Debug, Clone)]
struct RawLabelEntry {
    text:  String,
    bytes: [u8; 16],
}

#[derive(Debug, Default)]
struct WriteState {
    labels:        Vec<RawLabelEntry>,
    structs:       Vec<WriteStructEntry>,
    fields:        Vec<WriteFieldEntry>,
    field_data:    Vec<u8>,
    field_indices: Vec<i32>,
    list_indices:  Vec<i32>,
}

#[derive(Debug, Clone, Default)]
struct WriteStructEntry {
    id:             i32,
    data_or_offset: i32,
    field_count:    i32,
}

#[derive(Debug, Clone)]
struct WriteFieldEntry {
    field_kind:     GffFieldKind,
    label_index:    i32,
    data_or_offset: i32,
}

/// Reads a GFF document from `reader`.
///
/// # Errors
///
/// Returns [`GffError`] if the data cannot be read or does not conform to the
/// GFF V3.2 format.
///
/// # Examples
///
/// ```
/// let mut root = nwtypes::gff::GffRoot::new("UTC ");
/// root.put_value("Tag", nwtypes::gff::GffValue::CExoString("demo".to_string()))?;
///
/// let mut bytes = std::io::Cursor::new(Vec::new());
/// nwtypes::gff::write_gff_root(
///     &mut bytes,
///     &root,
///     nwtypes::encoding::NwnTextContext::default(),
/// )?;
/// bytes.set_position(0);
///
/// let reparsed = nwtypes::gff::read_gff_root(
///     &mut bytes,
///     nwtypes::encoding::NwnTextContext::default(),
/// )?;
/// let tag = reparsed.root.get_field("Tag").unwrap();
/// assert!(matches!(
///     tag.value(),
///     nwtypes::gff::GffValue::CExoString(value) if value == "demo"
/// ));
/// # Ok::<(), nwtypes::gff::GffError>(())
/// ```
#[instrument(level = "debug", skip_all, err)]
pub fn read_gff_root<R: Read + Seek>(
    reader: &mut R,
    context: NwnTextContext,
) -> GffResult<GffRoot> {
    let start = reader.stream_position()?;
    reader.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes)?;
    let mut reader = io::Cursor::new(bytes.clone());
    let start = 0;

    let file_type = read_ascii_or_err(&mut reader, 4)?;
    let file_version = read_ascii_or_err(&mut reader, 4)?;
    expect(file_type.len() == 4, "GFF file type must be 4 bytes")?;
    expect(
        file_version == "V3.2",
        format!("unsupported gff version {file_version}"),
    )?;

    let header = Header {
        struct_offset:        read_u32(&mut reader)?,
        struct_count:         read_u32(&mut reader)?,
        field_offset:         read_u32(&mut reader)?,
        field_count:          read_u32(&mut reader)?,
        label_offset:         read_u32(&mut reader)?,
        label_count:          read_u32(&mut reader)?,
        field_data_offset:    read_u32(&mut reader)?,
        field_data_size:      read_u32(&mut reader)?,
        field_indices_offset: read_u32(&mut reader)?,
        field_indices_size:   read_u32(&mut reader)?,
        list_indices_offset:  read_u32(&mut reader)?,
        list_indices_size:    read_u32(&mut reader)?,
    };

    expect(
        usize::try_from(header.struct_offset).ok() == Some(HEADER_SIZE),
        "unexpected struct offset",
    )?;

    let labels = read_labels(&mut reader, start, &header)?;
    let fields = read_field_entries(&mut reader, start, &header)?;
    let field_indices = read_i32_array(
        &mut reader,
        start + u64::from(header.field_indices_offset),
        header.field_indices_size,
    )?;
    let list_indices = read_i32_array(
        &mut reader,
        start + u64::from(header.list_indices_offset),
        header.list_indices_size,
    )?;
    let structs = read_struct_entries(&mut reader, start, &header)?;

    let root_struct = parse_struct(
        0,
        &mut reader,
        start,
        &header,
        &labels,
        &fields,
        &field_indices,
        &list_indices,
        &structs,
        context,
    )?;

    let mut root = GffRoot {
        file_type,
        file_version,
        root: root_struct,
        source_bytes: Some(bytes),
        source_snapshot: None,
    };
    root.source_snapshot = Some(root.snapshot());
    debug!(file_type = %root.file_type, "read gff root");
    Ok(root)
}

/// Reads GFF V3.2 binary or `neverwinter.nim` JSON from bytes. For streams use
/// [`read_gff_root`].
///
/// # Errors
///
/// Returns both parse errors if neither format matches.
pub fn read_gff_root_auto(bytes: &[u8], context: NwnTextContext) -> GffResult<GffRoot> {
    match read_gff_root(&mut io::Cursor::new(bytes), context) {
        Ok(root) => Ok(root),
        Err(binary_error) => gff_root_from_json_bytes(bytes).map_err(|json_error| {
            GffError::msg(format!(
                "parse GFF as binary ({binary_error}) or canonical JSON ({json_error})"
            ))
        }),
    }
}

/// Writes a GFF document to `writer`.
///
/// # Errors
///
/// Returns [`GffError`] if the GFF data is invalid or the write fails.
///
/// # Examples
///
/// ```
/// let mut root = nwtypes::gff::GffRoot::new("UTC ");
/// root.put_value("Tag", nwtypes::gff::GffValue::CExoString("demo".to_string()))?;
///
/// let mut bytes = std::io::Cursor::new(Vec::new());
/// nwtypes::gff::write_gff_root(
///     &mut bytes,
///     &root,
///     nwtypes::encoding::NwnTextContext::default(),
/// )?;
/// assert!(!bytes.get_ref().is_empty());
/// # Ok::<(), nwtypes::gff::GffError>(())
/// ```
#[instrument(
    level = "debug",
    skip_all,
    err,
    fields(file_type = %root.file_type, version = %root.file_version)
)]
pub fn write_gff_root<W: Write + Seek>(
    writer: &mut W,
    root: &GffRoot,
    context: NwnTextContext,
) -> GffResult<()> {
    expect(
        root.file_type.len() == 4 && root.file_type.is_ascii(),
        "GFF file type must be 4 ASCII bytes",
    )?;
    expect(
        root.file_version.len() == 4 && root.file_version.is_ascii(),
        "GFF file version must be 4 ASCII bytes",
    )?;
    expect(root.root.id == -1, "root struct id must be -1")?;
    if let (Some(source_bytes), Some(source_snapshot)) = (&root.source_bytes, &root.source_snapshot)
        && *source_snapshot == root.snapshot()
    {
        writer.write_all(source_bytes)?;
        return Ok(());
    }

    let mut state = WriteState::default();
    let root_idx = collect_struct(&root.root, &mut state, context)?;
    expect(root_idx == 0, "root struct must serialize as struct 0")?;

    let start = writer.stream_position()?;
    writer.write_all(root.file_type.as_bytes())?;
    writer.write_all(root.file_version.as_bytes())?;

    let mut offset = to_u32_len(HEADER_SIZE, "GFF header size")?;

    write_u32(writer, offset)?;
    let struct_count = to_u32_len(state.structs.len(), "GFF struct count")?;
    write_u32(writer, struct_count)?;
    offset = offset
        .checked_add(struct_count.saturating_mul(12))
        .ok_or_else(|| GffError::msg("GFF struct table offset overflow"))?;

    write_u32(writer, offset)?;
    let field_count = to_u32_len(state.fields.len(), "GFF field count")?;
    write_u32(writer, field_count)?;
    offset = offset
        .checked_add(field_count.saturating_mul(12))
        .ok_or_else(|| GffError::msg("GFF field table offset overflow"))?;

    write_u32(writer, offset)?;
    let label_count = to_u32_len(state.labels.len(), "GFF label count")?;
    write_u32(writer, label_count)?;
    offset = offset
        .checked_add(label_count.saturating_mul(16))
        .ok_or_else(|| GffError::msg("GFF label table offset overflow"))?;

    write_u32(writer, offset)?;
    let field_data_size = to_u32_len(state.field_data.len(), "GFF field data size")?;
    write_u32(writer, field_data_size)?;
    offset = offset
        .checked_add(field_data_size)
        .ok_or_else(|| GffError::msg("GFF field data offset overflow"))?;

    write_u32(writer, offset)?;
    let field_indices_size = state
        .field_indices
        .len()
        .checked_mul(4)
        .ok_or_else(|| GffError::msg("GFF field indices size overflow"))?;
    let field_indices_size = to_u32_len(field_indices_size, "GFF field indices size")?;
    write_u32(writer, field_indices_size)?;
    offset = offset
        .checked_add(field_indices_size)
        .ok_or_else(|| GffError::msg("GFF field indices offset overflow"))?;

    write_u32(writer, offset)?;
    let list_indices_size = state
        .list_indices
        .len()
        .checked_mul(4)
        .ok_or_else(|| GffError::msg("GFF list indices size overflow"))?;
    write_u32(
        writer,
        to_u32_len(list_indices_size, "GFF list indices size")?,
    )?;

    for entry in &state.structs {
        write_i32(writer, entry.id)?;
        write_i32(writer, entry.data_or_offset)?;
        write_i32(writer, entry.field_count)?;
    }

    for entry in &state.fields {
        write_u32(writer, entry.field_kind as u32)?;
        write_i32(writer, entry.label_index)?;
        write_i32(writer, entry.data_or_offset)?;
    }

    for label in &state.labels {
        ensure_writable_label(&label.text, None, Some(&label.bytes))?;
        writer.write_all(&label.bytes)?;
    }

    writer.write_all(&state.field_data)?;

    for value in &state.field_indices {
        write_i32(writer, *value)?;
    }

    for value in &state.list_indices {
        write_i32(writer, *value)?;
    }

    let expected_end = start
        + (HEADER_SIZE as u64)
        + (state.structs.len() as u64 * 12)
        + (state.fields.len() as u64 * 12)
        + (state.labels.len() as u64 * 16)
        + state.field_data.len() as u64
        + (state.field_indices.len() as u64 * 4)
        + (state.list_indices.len() as u64 * 4);
    expect(
        writer.stream_position()? == expected_end,
        "writer length mismatch",
    )?;

    debug!(
        structs = state.structs.len(),
        fields = state.fields.len(),
        "wrote gff root"
    );
    Ok(())
}

fn parse_struct<R: Read + Seek>(
    struct_idx: usize,
    reader: &mut R,
    start: u64,
    header: &Header,
    labels: &[RawLabelEntry],
    fields: &[RawFieldEntry],
    field_indices: &[i32],
    list_indices: &[i32],
    structs: &[RawStructEntry],
    context: NwnTextContext,
) -> GffResult<GffStruct> {
    let entry = structs
        .get(struct_idx)
        .ok_or_else(|| GffError::msg(format!("invalid struct index {struct_idx}")))?;

    let field_refs: Vec<usize> = match entry.field_count {
        0 => Vec::new(),
        1 => vec![to_usize(entry.data_or_offset, "struct field index")?],
        count if count > 1 => {
            let start_idx = to_usize(entry.data_or_offset / 4, "field indices offset")?;
            let end_idx = start_idx + to_usize(count, "struct field count")?;
            field_indices
                .get(start_idx..end_idx)
                .ok_or_else(|| GffError::msg("field indices slice out of bounds"))?
                .iter()
                .map(|idx| to_usize(*idx, "field index"))
                .collect::<GffResult<Vec<_>>>()?
        }
        _ => return Err(GffError::msg("negative field count in struct")),
    };

    let mut gff_struct = GffStruct::new(entry.id);
    let mut field_labels = Vec::with_capacity(field_refs.len());

    for field_idx in field_refs {
        let raw_field = fields
            .get(field_idx)
            .ok_or_else(|| GffError::msg(format!("invalid field index {field_idx}")))?;
        let label = labels
            .get(to_usize(raw_field.label_index, "label index")?)
            .ok_or_else(|| GffError::msg("invalid label index"))?
            .text
            .clone();
        field_labels.push(label.clone());

        if gff_struct.get_field(&label).is_some() {
            return Err(GffError::msg(format!("duplicate label in struct: {label}")));
        }

        let field = parse_field(
            raw_field,
            reader,
            start,
            header,
            labels,
            fields,
            field_indices,
            list_indices,
            structs,
            context,
        )?;
        gff_struct.put_field_unchecked(label, field)?;
    }

    gff_struct.provenance = Some(GffStructProvenance {
        field_labels,
    });

    Ok(gff_struct)
}

fn parse_field<R: Read + Seek>(
    raw: &RawFieldEntry,
    reader: &mut R,
    start: u64,
    header: &Header,
    labels: &[RawLabelEntry],
    fields: &[RawFieldEntry],
    field_indices: &[i32],
    list_indices: &[i32],
    structs: &[RawStructEntry],
    context: NwnTextContext,
) -> GffResult<GffField> {
    let label_bytes = labels
        .get(to_usize(raw.label_index, "label index")?)
        .ok_or_else(|| GffError::msg("invalid label index"))?
        .bytes;
    let mut native_text = Vec::new();
    let (value, raw_field_data) = match raw.field_kind {
        GffFieldKind::Byte => (
            GffValue::Byte(
                u8::try_from(raw.data_or_offset)
                    .map_err(|_error| GffError::msg("byte field value out of range"))?,
            ),
            None,
        ),
        GffFieldKind::Char => (
            // GFF keeps all inline scalar values in a four-byte field-table
            // slot, but CHAR occupies only the low byte.  In particular,
            // engine-written files may zero-extend a negative CHAR (for
            // example, `0x000000ff` represents `-1`).  Reinterpret that byte
            // instead of range-checking the host-sized slot.  The writer may
            // sign-extend values, and its representation is equivalent once
            // the low byte is selected.
            GffValue::Char(i8::from_le_bytes([raw.data_or_offset.to_le_bytes()[0]])),
            None,
        ),
        GffFieldKind::Word => (
            GffValue::Word(
                u16::try_from(raw.data_or_offset)
                    .map_err(|_error| GffError::msg("word field value out of range"))?,
            ),
            None,
        ),
        GffFieldKind::Short => (
            GffValue::Short(
                i16::try_from(raw.data_or_offset)
                    .map_err(|_error| GffError::msg("short field value out of range"))?,
            ),
            None,
        ),
        GffFieldKind::Dword => (
            GffValue::Dword(u32::from_ne_bytes(raw.data_or_offset.to_ne_bytes())),
            None,
        ),
        GffFieldKind::Int => (GffValue::Int(raw.data_or_offset), None),
        GffFieldKind::Float => (
            GffValue::Float(f32::from_bits(u32::from_ne_bytes(
                raw.data_or_offset.to_ne_bytes(),
            ))),
            None,
        ),
        GffFieldKind::Dword64 => {
            seek_field_data(reader, start, header, raw.data_or_offset)?;
            let bytes = read_bytes_or_err(reader, 8)?;
            let mut data = [0_u8; 8];
            data.copy_from_slice(&bytes);
            (GffValue::Dword64(u64::from_le_bytes(data)), Some(bytes))
        }
        GffFieldKind::Int64 => {
            seek_field_data(reader, start, header, raw.data_or_offset)?;
            let bytes = read_bytes_or_err(reader, 8)?;
            let mut data = [0_u8; 8];
            data.copy_from_slice(&bytes);
            (GffValue::Int64(i64::from_le_bytes(data)), Some(bytes))
        }
        GffFieldKind::Double => {
            seek_field_data(reader, start, header, raw.data_or_offset)?;
            let bytes = read_bytes_or_err(reader, 8)?;
            let mut data = [0_u8; 8];
            data.copy_from_slice(&bytes);
            (
                GffValue::Double(f64::from_bits(u64::from_le_bytes(data))),
                Some(bytes),
            )
        }
        GffFieldKind::CExoString => {
            seek_field_data(reader, start, header, raw.data_or_offset)?;
            let size = read_i32(reader)?;
            let bytes = read_bytes_or_err(reader, to_usize(size, "CExoString length")?)?;
            let decoded_text = NwnText::decode(&bytes, context.encoding());
            let decoded = decoded_text.display_text();
            native_text.push(decoded_text);
            let mut raw_bytes = size.to_le_bytes().to_vec();
            raw_bytes.extend_from_slice(&bytes);
            (GffValue::CExoString(decoded), Some(raw_bytes))
        }
        GffFieldKind::ResRef => {
            seek_field_data(reader, start, header, raw.data_or_offset)?;
            let size = usize::try_from(read_i8(reader)?)
                .map_err(|_error| GffError::msg("negative ResRef length"))?;
            let bytes = read_bytes_or_err(reader, size)?;
            let mut raw_bytes =
                vec![u8::try_from(size).map_err(|_error| GffError::msg("ResRef too long"))?];
            raw_bytes.extend_from_slice(&bytes);
            expect(bytes.is_ascii(), "GFF ResRef contains non-ASCII bytes")?;
            let value = String::from_utf8(bytes)
                .map_err(|error| GffError::msg(format!("invalid ASCII GFF ResRef: {error}")))?;
            (GffValue::ResRef(value), Some(raw_bytes))
        }
        GffFieldKind::CExoLocString => {
            seek_field_data(reader, start, header, raw.data_or_offset)?;
            let total_size = read_i32(reader)?;
            let payload_start = reader.stream_position()?;
            let str_ref = read_u32(reader)?;
            let count = read_i32(reader)?;
            let mut entries = Vec::with_capacity(to_usize(count, "locstring count")?);
            for _ in 0..count {
                let language = read_i32(reader)?;
                let size = read_i32(reader)?;
                let bytes = read_bytes_or_err(reader, to_usize(size, "locstring entry length")?)?;
                let entry_encoding = localized_string_encoding(language)?;
                let decoded_text = NwnText::decode(&bytes, entry_encoding);
                let decoded = decoded_text.display_text();
                native_text.push(decoded_text);
                entries.push((language, decoded));
            }
            let consumed = reader.stream_position()? - payload_start;
            expect(
                consumed
                    == u64::try_from(total_size)
                        .map_err(|_error| GffError::msg("negative CExoLocString payload size"))?,
                "invalid CExoLocString payload size",
            )?;
            let mut raw_bytes = total_size.to_le_bytes().to_vec();
            reader.seek(SeekFrom::Start(payload_start))?;
            raw_bytes.extend_from_slice(&read_bytes_or_err(
                reader,
                usize::try_from(total_size)
                    .map_err(|_error| GffError::msg("negative CExoLocString payload size"))?,
            )?);
            (
                GffValue::CExoLocString(GffCExoLocString {
                    str_ref,
                    entries,
                }),
                Some(raw_bytes),
            )
        }
        GffFieldKind::Void => {
            seek_field_data(reader, start, header, raw.data_or_offset)?;
            let size = read_u32(reader)?;
            let bytes = read_bytes_or_err(
                reader,
                usize::try_from(size)
                    .map_err(|_error| GffError::msg("void field size exceeds usize"))?,
            )?;
            let mut raw_bytes = size.to_le_bytes().to_vec();
            raw_bytes.extend_from_slice(&bytes);
            (GffValue::Void(bytes), Some(raw_bytes))
        }
        GffFieldKind::Struct => (
            GffValue::Struct(parse_struct(
                to_usize(raw.data_or_offset, "struct field offset")?,
                reader,
                start,
                header,
                labels,
                fields,
                field_indices,
                list_indices,
                structs,
                context,
            )?),
            None,
        ),
        GffFieldKind::List => {
            let offset = to_usize(raw.data_or_offset / 4, "list offset")?;
            let count = *list_indices
                .get(offset)
                .ok_or_else(|| GffError::msg("list size offset out of bounds"))?;
            let start_idx = offset + 1;
            let end_idx = start_idx + to_usize(count, "list size")?;
            let list = list_indices
                .get(start_idx..end_idx)
                .ok_or_else(|| GffError::msg("list indices slice out of bounds"))?
                .iter()
                .map(|idx| {
                    parse_struct(
                        to_usize(*idx, "list struct index")?,
                        reader,
                        start,
                        header,
                        labels,
                        fields,
                        field_indices,
                        list_indices,
                        structs,
                        context,
                    )
                })
                .collect::<GffResult<Vec<_>>>()?;
            (GffValue::List(list), None)
        }
    };
    let original_value = value.clone();
    Ok(GffField::with_provenance(
        value,
        GffFieldProvenance {
            label_bytes,
            original_value,
            raw_data_or_offset: raw.data_or_offset,
            raw_field_data,
            native_text,
        },
    ))
}

#[allow(clippy::too_many_lines)]
fn collect_struct(
    structure: &GffStruct,
    state: &mut WriteState,
    context: NwnTextContext,
) -> GffResult<i32> {
    let struct_idx = to_i32_len(state.structs.len(), "GFF struct index")?;
    state.structs.push(WriteStructEntry {
        id: structure.id,
        ..WriteStructEntry::default()
    });

    let mut struct_field_ids = Vec::new();
    for (label, field) in structure.fields() {
        ensure_writable_label(label, field.provenance.as_ref(), None)?;
        let label_index = to_i32_len(
            get_or_insert_label(label, field.provenance.as_ref(), &mut state.labels),
            "GFF label index",
        )?;
        let field_idx = to_i32_len(state.fields.len(), "GFF field index")?;
        state.fields.push(WriteFieldEntry {
            field_kind: field.kind(),
            label_index,
            data_or_offset: 0,
        });
        struct_field_ids.push(field_idx);

        let data_or_offset = match field.value() {
            GffValue::Byte(value) => i32::from(*value),
            GffValue::Char(value) => i32::from(*value),
            GffValue::Word(value) => i32::from(*value),
            GffValue::Short(value) => i32::from(*value),
            GffValue::Dword(value) => i32::from_ne_bytes(value.to_ne_bytes()),
            GffValue::Int(value) => *value,
            GffValue::Float(value) => i32::from_ne_bytes(value.to_bits().to_ne_bytes()),
            GffValue::Dword64(value) => {
                let offset = to_i32_len(state.field_data.len(), "GFF field data offset")?;
                state.field_data.extend_from_slice(&value.to_le_bytes());
                offset
            }
            GffValue::Int64(value) => {
                let offset = to_i32_len(state.field_data.len(), "GFF field data offset")?;
                state.field_data.extend_from_slice(&value.to_le_bytes());
                offset
            }
            GffValue::Double(value) => {
                let offset = to_i32_len(state.field_data.len(), "GFF field data offset")?;
                state
                    .field_data
                    .extend_from_slice(&value.to_bits().to_le_bytes());
                offset
            }
            GffValue::CExoString(value) => {
                if let Some(provenance) = &field.provenance
                    && provenance.original_value == *field.value()
                    && let Some(raw_bytes) = &provenance.raw_field_data
                {
                    let offset = to_i32_len(state.field_data.len(), "GFF field data offset")?;
                    state.field_data.extend_from_slice(raw_bytes);
                    offset
                } else {
                    let offset = to_i32_len(state.field_data.len(), "GFF field data offset")?;
                    let encoded = field
                        .native_text()
                        .first()
                        .filter(|native| native.display_text() == *value)
                        .map(NwnText::encode)
                        .transpose()?
                        .unwrap_or(encode_legacy(context.encoding(), value)?);
                    state.field_data.extend_from_slice(
                        &to_i32_len(encoded.len(), "CExoString length")?.to_le_bytes(),
                    );
                    state.field_data.extend_from_slice(&encoded);
                    offset
                }
            }
            GffValue::ResRef(value) => {
                if let Some(provenance) = &field.provenance
                    && provenance.original_value == *field.value()
                    && let Some(raw_bytes) = &provenance.raw_field_data
                {
                    let offset = to_i32_len(state.field_data.len(), "GFF field data offset")?;
                    state.field_data.extend_from_slice(raw_bytes);
                    offset
                } else {
                    let offset = to_i32_len(state.field_data.len(), "GFF field data offset")?;
                    expect(u8::try_from(value.len()).is_ok(), "ResRef too long for GFF")?;
                    expect(value.is_ascii(), "GFF ResRef must contain only ASCII bytes")?;
                    state.field_data.push(
                        u8::try_from(value.len())
                            .map_err(|_error| GffError::msg("ResRef too long for GFF"))?,
                    );
                    state.field_data.extend_from_slice(value.as_bytes());
                    offset
                }
            }
            GffValue::CExoLocString(value) => {
                if let Some(provenance) = &field.provenance
                    && provenance.original_value == *field.value()
                    && let Some(raw_bytes) = &provenance.raw_field_data
                {
                    let offset = to_i32_len(state.field_data.len(), "GFF field data offset")?;
                    state.field_data.extend_from_slice(raw_bytes);
                    offset
                } else {
                    let offset = to_i32_len(state.field_data.len(), "GFF field data offset")?;
                    let mut payload = Vec::new();
                    for (index, (language, text)) in value.entries.iter().enumerate() {
                        let encoded = field
                            .native_text()
                            .get(index)
                            .filter(|native| native.display_text() == *text)
                            .map(NwnText::encode)
                            .transpose()?
                            .unwrap_or(encode_legacy(localized_string_encoding(*language)?, text)?);
                        payload.extend_from_slice(&language.to_le_bytes());
                        payload.extend_from_slice(
                            &to_i32_len(encoded.len(), "CExoLocString entry length")?.to_le_bytes(),
                        );
                        payload.extend_from_slice(&encoded);
                    }
                    state.field_data.extend_from_slice(
                        &to_i32_len(payload.len() + 8, "CExoLocString payload size")?.to_le_bytes(),
                    );
                    state
                        .field_data
                        .extend_from_slice(&value.str_ref.to_le_bytes());
                    state.field_data.extend_from_slice(
                        &to_i32_len(value.entries.len(), "CExoLocString entry count")?
                            .to_le_bytes(),
                    );
                    state.field_data.extend_from_slice(&payload);
                    offset
                }
            }
            GffValue::Void(value) => {
                if let Some(provenance) = &field.provenance
                    && provenance.original_value == *field.value()
                    && let Some(raw_bytes) = &provenance.raw_field_data
                {
                    let offset = to_i32_len(state.field_data.len(), "GFF field data offset")?;
                    state.field_data.extend_from_slice(raw_bytes);
                    offset
                } else {
                    let offset = to_i32_len(state.field_data.len(), "GFF field data offset")?;
                    state
                        .field_data
                        .extend_from_slice(&to_u32_len(value.len(), "void length")?.to_le_bytes());
                    state.field_data.extend_from_slice(value);
                    offset
                }
            }
            GffValue::Struct(child) => collect_struct(child, state, context)?,
            GffValue::List(list) => {
                let offset = to_i32_len(
                    state
                        .list_indices
                        .len()
                        .checked_mul(4)
                        .ok_or_else(|| GffError::msg("GFF list indices size overflow"))?,
                    "GFF list offset",
                )?;
                let list_len = to_i32_len(list.len(), "GFF list size")?;
                let reserved = list
                    .len()
                    .checked_add(1)
                    .ok_or_else(|| GffError::msg("GFF list reservation overflow"))?;
                let list_start = state.list_indices.len();
                state.list_indices.resize(
                    state
                        .list_indices
                        .len()
                        .checked_add(reserved)
                        .ok_or_else(|| GffError::msg("GFF list indices size overflow"))?,
                    0,
                );
                *state
                    .list_indices
                    .get_mut(list_start)
                    .ok_or_else(|| GffError::msg("GFF list header slot out of range"))? = list_len;

                for (idx, child) in list.iter().enumerate() {
                    *state
                        .list_indices
                        .get_mut(list_start + idx + 1)
                        .ok_or_else(|| GffError::msg("GFF list child slot out of range"))? =
                        collect_struct(child, state, context)?;
                }
                offset
            }
        };

        state
            .fields
            .get_mut(to_usize(field_idx, "GFF field index")?)
            .ok_or_else(|| GffError::msg("GFF field entry out of range"))?
            .data_or_offset = data_or_offset;
    }

    let entry = state
        .structs
        .get_mut(to_usize(struct_idx, "GFF struct index")?)
        .ok_or_else(|| GffError::msg("GFF struct entry out of range"))?;
    entry.field_count = to_i32_len(struct_field_ids.len(), "GFF struct field count")?;
    entry.data_or_offset = match struct_field_ids.len() {
        0 => 0,
        1 => *struct_field_ids
            .first()
            .ok_or_else(|| GffError::msg("missing GFF struct field index"))?,
        _ => {
            let offset = to_i32_len(
                state
                    .field_indices
                    .len()
                    .checked_mul(4)
                    .ok_or_else(|| GffError::msg("GFF field indices size overflow"))?,
                "GFF field indices offset",
            )?;
            state.field_indices.extend(struct_field_ids);
            offset
        }
    };

    Ok(struct_idx)
}

fn get_or_insert_label(
    label: &str,
    provenance: Option<&GffFieldProvenance>,
    labels: &mut Vec<RawLabelEntry>,
) -> usize {
    if let Some(idx) = labels.iter().position(|existing| existing.text == label) {
        idx
    } else {
        let bytes = provenance
            .filter(|provenance| {
                trim_trailing_nuls(&provenance.label_bytes).is_ok_and(|value| value == label)
            })
            .map_or_else(
                || {
                    let mut padded = [0_u8; 16];
                    let label_bytes = label.as_bytes();
                    if let Some(prefix) = padded.get_mut(..label_bytes.len()) {
                        prefix.copy_from_slice(label_bytes);
                    }
                    padded
                },
                |provenance| provenance.label_bytes,
            );
        labels.push(RawLabelEntry {
            text: label.to_string(),
            bytes,
        });
        labels.len() - 1
    }
}

fn read_labels<R: Read + Seek>(
    reader: &mut R,
    start: u64,
    header: &Header,
) -> GffResult<Vec<RawLabelEntry>> {
    reader.seek(SeekFrom::Start(start + u64::from(header.label_offset)))?;
    (0..header.label_count)
        .map(|_| {
            let bytes = read_bytes_or_err(reader, 16)?;
            let mut raw = [0_u8; 16];
            raw.copy_from_slice(&bytes);
            let text = trim_trailing_nuls(&bytes)?;
            if !text.is_empty() {
                ensure_label(&text)?;
            }
            Ok(RawLabelEntry {
                text,
                bytes: raw,
            })
        })
        .collect()
}

/// Checks a label before writing it while allowing an invalid label only when
/// it came from an existing source representation.
///
/// `label_bytes` is supplied for the label-table write pass, where the
/// provenance is carried by the table entry rather than the field. A newly
/// authored empty label has neither source marker and remains rejected.
fn ensure_writable_label(
    label: &str,
    provenance: Option<&GffFieldProvenance>,
    label_bytes: Option<&[u8; 16]>,
) -> GffResult<()> {
    if !label.is_empty() {
        return ensure_label(label);
    }

    let from_source = provenance.is_some_and(|provenance| {
        trim_trailing_nuls(&provenance.label_bytes).is_ok_and(|value| value.is_empty())
    }) || label_bytes
        .is_some_and(|bytes| trim_trailing_nuls(bytes).is_ok_and(|value| value.is_empty()));
    expect(
        from_source,
        "GFF labels must contain 1-16 ASCII bytes: \"\"",
    )?;
    Ok(())
}

fn read_field_entries<R: Read + Seek>(
    reader: &mut R,
    start: u64,
    header: &Header,
) -> GffResult<Vec<RawFieldEntry>> {
    reader.seek(SeekFrom::Start(start + u64::from(header.field_offset)))?;
    (0..header.field_count)
        .map(|_| {
            let kind = read_u32(reader)?;
            let field_kind = GffFieldKind::from_u32(kind)
                .ok_or_else(|| GffError::msg(format!("invalid GFF field kind {kind}")))?;
            Ok(RawFieldEntry {
                field_kind,
                label_index: read_i32(reader)?,
                data_or_offset: read_i32(reader)?,
            })
        })
        .collect()
}

fn read_struct_entries<R: Read + Seek>(
    reader: &mut R,
    start: u64,
    header: &Header,
) -> GffResult<Vec<RawStructEntry>> {
    reader.seek(SeekFrom::Start(start + u64::from(header.struct_offset)))?;
    (0..header.struct_count)
        .map(|_| {
            Ok(RawStructEntry {
                id:             read_i32(reader)?,
                data_or_offset: read_i32(reader)?,
                field_count:    read_i32(reader)?,
            })
        })
        .collect()
}

fn read_i32_array<R: Read + Seek>(
    reader: &mut R,
    offset: u64,
    size_in_bytes: u32,
) -> GffResult<Vec<i32>> {
    reader.seek(SeekFrom::Start(offset))?;
    let count = usize::try_from(size_in_bytes)
        .map_err(|_error| GffError::msg("GFF i32 array size exceeds usize"))?
        / 4;
    (0..count)
        .map(|_| read_i32(reader).map_err(GffError::from))
        .collect()
}

fn seek_field_data<R: Seek>(
    reader: &mut R,
    start: u64,
    header: &Header,
    data_or_offset: i32,
) -> GffResult<()> {
    let offset = to_usize(data_or_offset, "field data offset")?;
    expect(
        usize::try_from(header.field_data_size)
            .ok()
            .is_some_and(|field_data_size| offset < field_data_size),
        "field data offset out of range",
    )?;
    reader.seek(SeekFrom::Start(
        start + u64::from(header.field_data_offset) + offset as u64,
    ))?;
    Ok(())
}

fn trim_trailing_nuls(bytes: &[u8]) -> GffResult<String> {
    let end = bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len());
    let value = bytes.get(..end).unwrap_or(&[]);
    expect(value.is_ascii(), "GFF label contains non-ASCII bytes")?;
    String::from_utf8(value.to_vec())
        .map_err(|error| GffError::msg(format!("invalid ASCII GFF label: {error}")))
}

fn to_usize(value: i32, what: &str) -> GffResult<usize> {
    usize::try_from(value).map_err(|_error| GffError::msg(format!("negative {what}: {value}")))
}

fn to_i32_len(value: usize, what: &str) -> GffResult<i32> {
    i32::try_from(value).map_err(|_error| GffError::msg(format!("{what} exceeds 32-bit range")))
}

fn to_u32_len(value: usize, what: &str) -> GffResult<u32> {
    u32::try_from(value).map_err(|_error| GffError::msg(format!("{what} exceeds 32-bit range")))
}

fn read_i8<R: Read>(reader: &mut R) -> io::Result<i8> {
    let mut bytes = [0_u8; 1];
    reader.read_exact(&mut bytes)?;
    Ok(i8::from_ne_bytes([bytes[0]]))
}

fn read_u32<R: Read>(reader: &mut R) -> io::Result<u32> {
    let mut bytes = [0_u8; 4];
    reader.read_exact(&mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}

fn read_i32<R: Read>(reader: &mut R) -> io::Result<i32> {
    let mut bytes = [0_u8; 4];
    reader.read_exact(&mut bytes)?;
    Ok(i32::from_le_bytes(bytes))
}

fn write_u32<W: Write>(writer: &mut W, value: u32) -> io::Result<()> {
    writer.write_all(&value.to_le_bytes())
}

fn write_i32<W: Write>(writer: &mut W, value: i32) -> io::Result<()> {
    writer.write_all(&value.to_le_bytes())
}

fn localized_string_encoding(id: i32) -> GffResult<LegacyEncoding> {
    let string_id = u32::try_from(id)
        .map_err(|_error| GffError::msg(format!("negative localized string id {id}")))?;
    Ok(LegacyEncoding::for_language_id(string_id / 2))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::{read_gff_root, write_gff_root};
    use crate::{
        encoding::NwnTextContext,
        gff::{GffRoot, GffStruct, GffValue},
    };

    #[test]
    fn malformed_gff_index_offsets_are_rejected() {
        let mut original = GffRoot::new("UTC ");
        if let Err(error) = original.put_value("Items", GffValue::List(vec![GffStruct::new(1)])) {
            panic!("seed list: {error}");
        }
        let mut encoded = Cursor::new(Vec::new());
        if let Err(error) = write_gff_root(&mut encoded, &original, NwnTextContext::default()) {
            panic!("encode gff: {error}");
        }
        let mut bytes = encoded.into_inner();

        let list_indices_offset_bytes = match bytes.get(48..52) {
            Some(bytes) => bytes,
            None => panic!("fixture list index offset should exist"),
        };
        let list_indices_offset = match <[u8; 4]>::try_from(list_indices_offset_bytes) {
            Ok(bytes) => u32::from_le_bytes(bytes),
            Err(_error) => panic!("offset"),
        };
        if let Some(offset_bytes) = bytes.get_mut(48..52) {
            offset_bytes.copy_from_slice(&(list_indices_offset + 1).to_le_bytes());
        } else {
            panic!("fixture list index offset should exist");
        }

        let error = match read_gff_root(&mut Cursor::new(bytes), NwnTextContext::default()) {
            Ok(_root) => panic!("malformed gff should fail"),
            Err(error) => error,
        };
        assert!(
            error.to_string().contains("failed to fill whole buffer")
                || error.to_string().contains("out of bounds")
                || error.to_string().contains("range"),
            "unexpected error: {error}"
        );
    }

    fn encoded_char_document(value: i8) -> Result<Vec<u8>, crate::gff::GffError> {
        let mut root = GffRoot::new("GIT ");
        root.put_value("Value", GffValue::Char(value))?;

        let mut encoded = Cursor::new(Vec::new());
        write_gff_root(&mut encoded, &root, NwnTextContext::default())?;
        Ok(encoded.into_inner())
    }

    fn with_inline_field_data(
        mut bytes: Vec<u8>,
        field_data: u32,
    ) -> Result<Vec<u8>, crate::gff::GffError> {
        let field_offset = bytes
            .get(0x10..0x14)
            .and_then(|raw| <[u8; 4]>::try_from(raw).ok())
            .map(u32::from_le_bytes)
            .ok_or_else(|| crate::gff::GffError::msg("missing GFF field offset"))?
            as usize;
        let data_range = field_offset
            .checked_add(8)
            .and_then(|start| start.checked_add(4).map(|end| start..end))
            .ok_or_else(|| crate::gff::GffError::msg("GFF field offset overflow"))?;
        let data = bytes
            .get_mut(data_range)
            .ok_or_else(|| crate::gff::GffError::msg("GFF field entry is truncated"))?;
        data.copy_from_slice(&field_data.to_le_bytes());
        Ok(bytes)
    }

    #[test]
    fn engine_char_field_data_uses_the_low_byte() {
        // CResGFF keeps inline values in a 32-bit field slot.  The engine's
        // CHAR writer can zero-extend a negative value, so -1 arrives as
        // 0x000000ff rather than the writer's sign-extended 0xffffffff.
        let encoded = match encoded_char_document(0)
            .and_then(|bytes| with_inline_field_data(bytes, 0x0000_00ff))
        {
            Ok(encoded) => encoded,
            Err(error) => panic!("encode engine CHAR fixture: {error}"),
        };
        let parsed = match read_gff_root(&mut Cursor::new(encoded), NwnTextContext::default()) {
            Ok(parsed) => parsed,
            Err(error) => panic!("parse engine CHAR fixture: {error}"),
        };

        assert!(matches!(
            parsed.root.get_field("Value").map(|field| field.value()),
            Some(GffValue::Char(value)) if *value == -1
        ));
    }

    #[test]
    fn signed_char_values_round_trip_through_the_writer() {
        for value in [i8::MIN, -1, 0, i8::MAX] {
            let encoded = match encoded_char_document(value) {
                Ok(encoded) => encoded,
                Err(error) => panic!("encode CHAR {value}: {error}"),
            };
            let parsed = match read_gff_root(&mut Cursor::new(encoded), NwnTextContext::default()) {
                Ok(parsed) => parsed,
                Err(error) => panic!("parse CHAR {value}: {error}"),
            };
            let actual = match parsed.root.get_field("Value").map(|field| field.value()) {
                Some(GffValue::Char(actual)) => *actual,
                Some(other) => panic!("expected CHAR field, got {other:?}"),
                None => panic!("CHAR field is missing"),
            };
            assert_eq!(actual, value);
        }
    }

    #[test]
    fn malformed_char_document_is_rejected_before_value_conversion() {
        let mut encoded = match encoded_char_document(0) {
            Ok(encoded) => encoded,
            Err(error) => panic!("encode CHAR fixture: {error}"),
        };
        let field_offset = match encoded.get(0x10..0x14) {
            Some(raw) => match <[u8; 4]>::try_from(raw) {
                Ok(raw) => u32::from_le_bytes(raw) as usize,
                Err(error) => panic!("field offset bytes: {error}"),
            },
            None => panic!("missing GFF field offset"),
        };
        encoded.truncate(field_offset + 11);

        let error = match read_gff_root(&mut Cursor::new(encoded), NwnTextContext::default()) {
            Ok(_parsed) => panic!("truncated CHAR field should fail"),
            Err(error) => error,
        };
        assert!(
            error.to_string().contains("failed to fill whole buffer")
                || error.to_string().contains("out of bounds")
                || error.to_string().contains("range"),
            "unexpected error: {error}"
        );
    }
}

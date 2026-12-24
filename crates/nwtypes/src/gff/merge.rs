use crate::gff::{GffField, GffResult, GffRoot, GffStruct, GffValue};

/// Applies `edited` onto `target` while retaining provenance already present on
/// matching parsed fields and structures.
///
/// # Errors
///
/// Currently infallible; returns `Ok(())` in all cases. The `Result` return
/// type is reserved for future validation.
pub fn merge_root_preserving_provenance(target: &mut GffRoot, edited: &GffRoot) -> GffResult<()> {
    target.file_type.clone_from(&edited.file_type);
    target.file_version.clone_from(&edited.file_version);
    merge_struct_preserving_provenance(&mut target.root, &edited.root);
    Ok(())
}

fn merge_struct_preserving_provenance(target: &mut GffStruct, edited: &GffStruct) {
    target.id = edited.id;

    let existing_fields = std::mem::take(&mut target.fields);
    let mut edited_fields = edited.fields.clone();
    let mut merged_fields = Vec::with_capacity(edited.fields().len());

    for (label, mut existing_field) in existing_fields {
        if let Some(position) = edited_fields
            .iter()
            .position(|(edited_label, _)| *edited_label == label)
        {
            let (_, edited_field) = edited_fields.remove(position);
            merge_field_preserving_provenance(&mut existing_field, &edited_field);
            merged_fields.push((label, existing_field));
        }
    }
    merged_fields.extend(edited_fields);

    target.fields = merged_fields;
    if let Some(provenance) = &mut target.provenance {
        provenance.field_labels = target
            .fields
            .iter()
            .map(|(label, _)| label.clone())
            .collect();
    }
}

fn merge_field_preserving_provenance(target: &mut GffField, edited: &GffField) {
    if target.kind() != edited.kind() {
        *target = edited.clone();
        return;
    }

    merge_value_preserving_provenance(&mut target.value, edited.value());
}

fn merge_value_preserving_provenance(target: &mut GffValue, edited: &GffValue) {
    match edited {
        GffValue::Struct(edited_struct) => {
            if let GffValue::Struct(target_struct) = target {
                merge_struct_preserving_provenance(target_struct, edited_struct);
            } else {
                *target = edited.clone();
            }
        }
        GffValue::List(edited_list) => {
            if let GffValue::List(target_list) = target {
                let existing = std::mem::take(target_list);
                let mut merged = Vec::with_capacity(edited_list.len());

                for (edited_struct, maybe_existing_struct) in edited_list.iter().zip(
                    existing
                        .into_iter()
                        .map(Some)
                        .chain(std::iter::repeat(None)),
                ) {
                    if let Some(mut existing_struct) = maybe_existing_struct {
                        merge_struct_preserving_provenance(&mut existing_struct, edited_struct);
                        merged.push(existing_struct);
                    } else {
                        merged.push(edited_struct.clone());
                    }
                }

                *target_list = merged;
            } else {
                *target = edited.clone();
            }
        }
        _ => *target = edited.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gff::{GffField, GffValue};

    fn field(value: i32) -> GffField {
        GffField::new(GffValue::Int(value))
    }

    #[test]
    fn merge_retains_original_field_order_and_appends_new_fields() {
        let mut target = GffRoot::new("IFO ");
        target.root.put_field("Second", field(2)).expect("field");
        target.root.put_field("First", field(1)).expect("field");
        target.root.put_field("Removed", field(3)).expect("field");

        let mut edited = GffRoot::new("IFO ");
        edited.root.put_field("First", field(10)).expect("field");
        edited.root.put_field("Second", field(20)).expect("field");
        edited.root.put_field("Added", field(30)).expect("field");

        merge_root_preserving_provenance(&mut target, &edited).expect("merge");

        let labels = target
            .root
            .fields()
            .iter()
            .map(|(label, _)| label.as_str())
            .collect::<Vec<_>>();
        assert_eq!(labels, ["Second", "First", "Added"]);
        assert_eq!(
            target.root.get_field("Second").map(GffField::value),
            Some(&GffValue::Int(20))
        );
        assert_eq!(
            target.root.get_field("First").map(GffField::value),
            Some(&GffValue::Int(10))
        );
        assert!(target.root.get_field("Removed").is_none());
    }
}

use std::{fs, path::Path};

/// Writes a self-contained include package with event schemas for package
/// catalog tests.
pub(crate) fn create_nwnrs_event_catalog_fixture(destination: &Path) -> Result<(), String> {
    fs::create_dir_all(destination).map_err(|error| error.to_string())?;
    fs::write(
        destination.join("nwpkg.toml"),
        "[project]\nname = \"nwnrs\"\nkind = \"include\"\n\n[source]\npath = \".\"\n",
    )
    .map_err(|error| error.to_string())?;

    for (relative, schema) in [
        (
            "families/client/character/event.nss",
            r#"nwnrs::event! {
    character::export {
        before NwnrsCharacterExportBeforeEvent { string script; object character; }
        after NwnrsCharacterExportAfterEvent { string script; object character; }
    }
}
"#,
        ),
        (
            "families/client/connection/event.nss",
            r#"nwnrs::event! {
    connection::connect {
        before NwnrsConnectionConnectBeforeEvent { string script; object player; }
        after NwnrsConnectionConnectAfterEvent { string script; object player; }
    }
}

nwnrs::event! {
    connection::disconnect {
        before NwnrsConnectionDisconnectBeforeEvent { string script; object player; }
        after NwnrsConnectionDisconnectAfterEvent { string script; object player; }
    }
}
"#,
        ),
        (
            "families/client/device/event.nss",
            r#"nwnrs::event! {
    device::property_change {
        before NwnrsDevicePropertyChangeBeforeEvent { string script; object device; }
        after NwnrsDevicePropertyChangeAfterEvent { string script; object device; }
    }
}
"#,
        ),
        (
            "families/creature/ability/event.nss",
            r#"nwnrs::event! {
    ability::change {
        before NwnrsAbilityChangeBeforeEvent {
            object creature;
            int depth;
            int ability;
            int value;
        }
        after NwnrsAbilityChangeAfterEvent {
            object creature;
            int depth;
            int ability;
            int value;
            int modifier;
        }
    }
}
"#,
        ),
        (
            "families/script/execution/event.nss",
            r#"nwnrs::event! {
    execution::run {
        source event_script();
        before NwnrsScriptRunBeforeEvent { string script; }
        after NwnrsScriptRunAfterEvent { string script; }
    }
}
"#,
        ),
    ] {
        let path = destination.join(relative);
        let parent = path
            .parent()
            .ok_or_else(|| format!("event fixture has no parent: {}", path.display()))?;
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        fs::write(path, schema).map_err(|error| error.to_string())?;
    }

    Ok(())
}

# JSON user interfaces

Use `JuiFile::parse` for valid UTF-8 JSON. It rejects duplicate keys. An untouched
file writes back byte for byte. Calling `value_mut` switches the writer to pretty
JSON with a final newline.

The NUI views expose windows, widgets, bindings and draw lists. Unknown properties
stay in the JSON tree. `JuiFile::validate` checks structure, element kinds,
duplicate IDs and build compatibility. Resource discovery finds image and font
references but does not evaluate bindings.

Use `JuiDocument` to repair invalid input. It keeps the source bytes, tracks
unsaved changes and supports undo. Once the repaired source parses without loss,
the typed views become available again.

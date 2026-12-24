# Game text and code pages

Choose an `NwnTextContext` from the resource, package or installation language.
English, French, German, Italian and Spanish use Windows-1252. Polish uses
Windows-1250.

For editing, keep `NwnText`. It preserves undefined bytes, the three raw RGB bytes
in `<cRGB>`, and closing `</c>` tags. Other tokens stay in the text. An unchanged
value writes its original bytes. Edits must fit the code page.

For parsers that store text in Rust strings, pair `decode_legacy_preserving` with
`encode_legacy_preserving`. Their private markers represent opaque bytes. Use
`decode_legacy_lossy` only for display.

TOML and JSON use UTF-8. Engine identifiers have their own byte limits.

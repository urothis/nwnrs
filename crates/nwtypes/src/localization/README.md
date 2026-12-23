# Languages and dialogue references

Use `resolve_language` to turn a language name or alias into a `Language`. A
`StrRef` identifies a talk table entry. Check for `BAD_STRREF` before looking it
up. This sentinel means there is no string.

`Gender` selects the male or female talk table chain. A single TLK file does not
encode that choice.

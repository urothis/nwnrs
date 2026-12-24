# nwscript-macros

Import these macros through `nwscript::prelude::*`. See the
[examples](https://github.com/urothis/nwnrs/blob/main/crates/nwscript/README.md) for feature flags and complete declarations.

- `nwscript!` builds Windows-1252 source. Interpolate with `$name` and escape a
  dollar sign with `$$`. In `///` comments, repetitions default to one line per item.
- `#[nwnrs_event]` describes an inline module with a payload struct per phase.
  Choose `Observe`, `ContinueOrCancel` or `AcceptOrReject` for each outcome.
- `#[nwnrs_operation]` describes a named-field parameter struct.

Both attributes require a domain, preserve the original item and generate
a hidden descriptor. `NwValueType` supplies each field’s `NwValueKind`.
Event and domain identifiers become snake case. For an operation named
`Name`, the generated function is `NWNRS_<Family>Name` and its dispatch
key is `<Family>.<domain>.Name`.

## Maintaining the macros

Expansion depends on these items in `nwscript`.

```text
__private::NwScriptBuilder::new() -> NwScriptBuilder
NwScriptBuilder::push_source(&mut self, &NwScriptSource)
NwScriptBuilder::push(&mut self, &T) where T: ToNwTokens
NwScriptBuilder::finish(self) -> NwScriptSource
__private::NwDocBuilder::new() -> NwDocBuilder
NwDocBuilder::__push_bytes(&mut self, &[u8])
NwDocBuilder::push(&mut self, &T) where T: ToNwDoc
NwDocBuilder::finish(self) -> NwScriptSource
__private::static_source(&'static [u8]) -> NwScriptSource
__private::repeat_ext::{RepeatStarIteratorExt, RepeatPlusIteratorExt,
                       RepeatOptionalIteratorExt, RepeatScalarExt,
                       RepeatDocScalarExt}
__private::{HasRepeatIterator, CheckRepeatIterator, RepeatScalar}
__private::RepeatItem<T>(T)
```

`static_source` converts validated bytes to tokens. Repetitions borrow inputs
and zip collections to the shortest. Each needs a driving collection.
`+` requires `NwNonEmpty<T>` and `?` requires `Option<T>`. Scalar bindings
can be reused.

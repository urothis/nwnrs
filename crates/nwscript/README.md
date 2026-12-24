# nwscript

Compile Neverwinter Nights scripts to NCS bytecode, generate NDB debug data
and run scripts in a test VM.

## Compile scripts

`nwnrs compile` uses `compile_paths` in `nwscript::compiler`. It accepts files
and directories, checks for output collisions before writing and preserves
relative paths. You can limit parallel workers and supply a fallback resolver
for includes missing from local roots.

Configure every search root explicitly. `FileSystemScriptResolver` skips the
current directory unless listed, rejects `..` and checks absolute paths and
symlink targets against the roots. Ties between case-insensitive matches
use lexical order.

For repeated builds, reuse a `CompilerSession`. The compiler reads builtins
from `nwscript.nss`, parses and checks the source, then lowers it to HIR for
optimization and code generation. Use `nwasm` to inspect or assemble bytecode.
The [VM reference](https://github.com/urothis/nwnrs/blob/main/crates/nwscript/src/compiler/vm/README.md) covers execution and debugging.

## Choose features

The default features are `compiler`, `extension` and `inline`.

| Feature | What it provides |
| --- | --- |
| `compiler` | Vanilla NWScript compiler, assembler and VM |
| `extension` | Lowers macros, enums, aliases, `match` and assertions to vanilla source before compilation |
| `inline` | Builds NSS in Rust with `nwscript!`. Includes `compiler` and `declarations` |
| `declarations` | Event and operation attributes. Can be used alone without the compiler |

## Generate NSS from Rust

Use `NwIdent` for names, `NwStringLiteral` and `NwFloatLiteral` for literals,
and `NwDocText` for multiline comments. `source.write_to(path)` saves the
result as Windows-1252.

```rust
# #[cfg(feature = "inline")]
# {
use nwscript::prelude::*;

let name = NwIdent::new("generated_entry")?;
let source: NwScriptSource = nwscript! {
    /// Generated entry point.
    void $name()
    {
    }
};

assert!(source.as_bytes().starts_with(b"///"));
# }
# Ok::<(), Box<dyn std::error::Error>>(())
```

`$name` inserts a value and `$$` prints a dollar sign. `$($values),*` joins
items with commas. Repetition borrows collections, stops at the shortest
and reuses scalar values. Use `+` with `NwNonEmpty<T>` and `?` with `Option<T>`.
Implement `ToNwTokens` or `ToNwDoc` to interpolate your own types.

```sh
cargo run -p nwscript --example inline-quote
```

## Declare events and operations

Declare an outcome for each event phase. Implement `NwValueType` on custom
field types so generators can read their `NwValueKind`. The runtime supplies
the handlers.

```rust
# #[cfg(feature = "declarations")]
# {
use nwscript::{nwnrs_event, nwnrs_operation};

#[nwnrs_event(
    family = Creature,
    domain = Ability,
    event = Change,
    phases(Before, After),
    outcomes(Before = Observe, After = Observe)
)]
mod ability_change {
    #[derive(Clone)]
    pub struct Before { pub creature: u32 }
    #[derive(Clone)]
    pub struct After { pub creature: u32, pub modifier: i32 }
}

#[nwnrs_operation(
    family = Creature,
    domain = Ability,
    operation = GetBaseAbility,
    return = int,
    response(Option<i32>),
    missing = MinusOne
)]
pub struct GetBaseAbility { pub creature: u32, pub ability: i32 }
# }
```

## Compare with the C++ compiler

The [optional reference tests](https://github.com/urothis/nwnrs/blob/main/crates/nwscript/tests/reference/README.md) compare
bytecode and debugger records at O0 through O3. They also check that both
compilers reject the same scripts with the same error codes.

Run the small reference case without a game installation or a C++ compiler.

```sh
cargo test -p nwscript --lib native_bytecode_and_debug_records
```

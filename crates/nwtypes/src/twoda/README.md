# 2DA tables

`read_twoda` and `write_twoda` preserve column order, row labels and the table
default. Column lookup ignores case but retains the original spelling.

A cell containing `****` becomes `None`. An empty string is a present value.
Numeric cells stay strings until the caller parses them.

## Example

```rust
use nwtypes::{
    encoding::NwnTextContext,
    twoda::{TwoDa, read_twoda, write_twoda},
};

let mut table = TwoDa::new();
table.set_columns(vec!["Label".to_string(), "Value".to_string()])?;
table.replace_rows(
    vec![vec![Some("Row0".to_string()), Some("42".to_string())]],
    vec!["0".to_string()],
)?;

let mut bytes = Vec::new();
let context = NwnTextContext::english();
write_twoda(&mut bytes, &table, false, context)?;

let decoded = read_twoda(bytes.as_slice(), context)?;
assert_eq!(decoded.cell_or(0, "Value", ""), "42");
# Ok::<(), nwtypes::twoda::TwoDaError>(())
```

## Text layout

A `2DA V2.0` table starts with a version line.

```text
2DA V2.0

DEFAULT: <optional default token>

<column0>  <column1>  <column2> ...
<row0>     <cell>     <cell>     ...
<row1>     <cell>     <cell>     ...
...
```

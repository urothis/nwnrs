# Compare NWScript compilers

These tests build a C++14 helper from `neverwinter.nim` only when requested.
Set `NWN_ROOT` and `NWN_HOME` if automatic game and user directory discovery fails.
Point the helper at a separate checkout.

```bash
export NWNRS_REFERENCE_NWSCRIPT_DIR=/absolute/path/to/neverwinter.nim/neverwinter/nwscript
cargo test -p nwscript --test reference -- --ignored
```

Append a test name to run just one comparison.

| Test | Checks |
| --- | --- |
| `vanilla_bytecode_parity` | Acceptance, signed rejection codes, bytecode (NCS) and debug records (NDB) for the English game scripts |
| `native_error_parity` | Native diagnostic codes for parser and compiler fixtures |
| `lowered_bytecode_parity` | Bytecode after lowering enums, aliases, `match`, `static_assert` and switches |

The corpus test runs eight comparisons. At each level from O0 through O3,
it compares NCS bytes with debugging off, then compares both NCS and NDB
bytes with debugging on. The two focused tests use O1 without debugging.
Diagnostic wording can differ.

The corpus must contain 4,144 unique case-insensitive NSS names including `nwscript.nss`
from `nwn_base`, `nwn_base_loc`, `nwn_retail` and `nwn_retail_loc`.
Overrides, NWSync and extra archives or directories are excluded.

Before reporting mismatches, the corpus test writes `summary.md`,
`corpus-manifest.tsv` (sorted names and input hashes) and `results.tsv`
(origins, codes, bytecode hashes, lengths and first differences). Each run
has its own directory under `target/reference/reports/`, from `O0-ncs` to
`O3-ndb`. Set `NWNRS_AUDIT_OUTPUT` to change the parent directory.

For a quick check without game files or a native compiler, run the portable
test against the hashes of a small script compiled by the C++ reference.

```bash
cargo test -p nwscript --lib native_bytecode_and_debug_records
```

## Recorded runs

These runs used corpus SHA-256
`9c4ef0c9b8ea742baa97c519a8fd10c3167b9e0a8d9c40b530b8494285dcaffd`.
Both compilers accepted the same 4,000 scripts and agreed on all 144 rejections.

### December 24, 2026

Each level from O0 through O3 passed with debugging on and off. Across the
eight runs, all 32,000 NCS files and 16,000 NDB files matched byte for byte.
Enabling debugging left the bytecode unchanged. Each run covered the full
corpus in four disjoint batches. The local C++ revision is unverified.

### December 23, 2026

All 4,000 outputs matched across ten parallel batches. Both focused tests
passed. The local C++ revision could not be verified.

Before the fix, two scripts differed by one byte each. Both use
`HENCHMEN_DIE_ANIM_DURATION` from `x0_i0_henchman`. The C++ compiler formats
named float constants to six decimal places and parses them again at each
use. Rust now does the same conversion once when recording the constant.
Direct literals keep their original value.

| Script | Output bytes | First differing offset |
|---|---:|---:|
| `x0_ch_hen_death` | 40,376 | 40,273 |
| `x1_playerrest` | 4,798 | 619 |

### August 23, 2026

All 4,000 outputs matched on game build `r1284`
(`26c6e57364a45246e3b58e4f2c49366df72d15db`), `neverwinter.nim`
`db755db7fdfa3e4245e30b2aebfbae6e75b6ea77` and a Rust tree based on
`d17471538407b157e01f8eeba42b091680e57655`. The C++ optimization mask was `0x1`.

The reference compiler reported the following errors.

- 92 returned `-623` because they are include or library sources without a
  `main()` or `StartingConditional()` entrypoint.
- 25 returned `-582` for declarations without a type.
- 15 returned `-622` for undefined identifiers.
- 7 returned `-566` for an unknown compiler state in malformed legacy input.
- 1 returned `-6804` for a case label jumping over a declaration.
- 1 returned `-617` for a function definition/implementation mismatch.
- 1 returned `-603` for a missing included file.
- 1 returned `-567` for an invalid declaration type; this is `nwscript.nss`,
  the compiler language specification rather than an executable script.
- 1 returned `-565` while parsing a malformed variable list.

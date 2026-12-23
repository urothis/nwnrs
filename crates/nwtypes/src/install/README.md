# Finding the game and user files

Pass explicit paths when you know them. Otherwise, `find_nwnrs_root` checks
`NWN_ROOT`, then Steam, Beamdog and common standalone locations.
`find_user_root` checks
`NWN_HOME` before platform defaults.

On Windows, Steam discovery reads `InstallPath` from the registry and checks
library manifests. A missing `databuild.txt` raises a warning.
`resolve_language_root` accepts known names and aliases.

Use `new_default_resman` to search the installation. Load credentials separately
with `load_from_path` or `load_from_user_root`. Discovery never reads a personal
`cdkey.ini` automatically. Test credentials come from `NWNRS_NWSERVER_CDKEY`
or `NWNRS_NWSERVER_CDKEY_FILE`. Debug output and errors redact the key.

## Example

```rust,no_run
use std::path::PathBuf;

use nwtypes::install::{find_nwnrs_root, find_user_root, new_default_resman};
use nwtypes::nwsync::ManifestSha1;

let root = find_nwnrs_root("")?;
let user = find_user_root("")?;

let keys: Vec<String> = Vec::new();
let additional_erfs: Vec<PathBuf> = Vec::new();
let additional_dirs: Vec<PathBuf> = Vec::new();
let additional_manifests: Vec<ManifestSha1> = Vec::new();

let _resman = new_default_resman(
    &root,
    &user,
    "english",
    256,
    true,
    true,
    &keys,
    &additional_erfs,
    &additional_dirs,
    &additional_manifests,
)?;
# Ok::<(), Box<dyn std::error::Error>>(())
```

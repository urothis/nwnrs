#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 4 ]]; then
    echo "usage: $0 VERSION TARGET BINARY OUTPUT_DIR" >&2
    exit 2
fi

version=$1
target=$2
binary=$3
output_dir=$4
repo_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../../.." && pwd)

if [[ ! -f "$binary" ]]; then
    echo "nwnrs binary does not exist: $binary" >&2
    exit 1
fi

executable=nwnrs
archive_extension=tar.gz
case "$target" in
    linux-x64) file_description='ELF 64-bit LSB pie executable, x86-64' ;;
    linux-arm64) file_description='ELF 64-bit LSB pie executable, ARM aarch64' ;;
    darwin-arm64) file_description='Mach-O 64-bit executable arm64' ;;
    win32-x64)
        archive_extension=zip
        ;;
    *) echo "unsupported platform $target" >&2; exit 2 ;;
esac
archive="nwnrs-${version}-${target}.${archive_extension}"
root_name="nwnrs-${version}-${target}"

manifest_version=$(sed -n 's/^version = "\([^"]*\)"/\1/p' "$repo_root/Cargo.toml" | head -1)
[[ "$version" == "$manifest_version" ]] || { echo "workspace version mismatch" >&2; exit 1; }
"$binary" --help >/dev/null

mkdir -p "$output_dir"
if [[ "$target" == win32-x64 ]]; then
    # Git Bash on hosted Windows runners may lack file and unzip.
    python - "$binary" "$repo_root" "$root_name" "$output_dir/$archive" <<'PY'
from pathlib import Path
from struct import unpack_from
import sys
from zipfile import ZIP_DEFLATED, ZipFile

binary, repo, root, archive = sys.argv[1:]
data = Path(binary).read_bytes()
pe = unpack_from("<I", data, 0x3C)[0]
if (data[:2] != b"MZ" or data[pe:pe + 4] != b"PE\0\0"
        or unpack_from("<H", data, pe + 4)[0] != 0x8664  # AMD64
        or unpack_from("<H", data, pe + 24)[0] != 0x20B  # PE32+
        or unpack_from("<H", data, pe + 24 + 68)[0] != 3):  # Console
    raise SystemExit("expected a Windows x64 console executable")

files = {
    f"{root}/nwnrs.exe": data,
    f"{root}/LICENSE": (Path(repo) / "LICENSE").read_bytes(),
    f"{root}/README.md": (Path(repo) / "crates/nwnrs/README.md").read_bytes(),
}
with ZipFile(archive, "w", compression=ZIP_DEFLATED) as output:
    for name, content in files.items():
        output.writestr(name, content)
with ZipFile(archive) as check:
    if sorted(check.namelist()) != sorted(files):
        raise SystemExit("unexpected ZIP contents")
    for name, content in files.items():
        if check.read(name) != content:
            raise SystemExit(f"content mismatch for {name}")
PY
    echo "created $output_dir/$archive"
    exit 0
fi

description=$(file -b "$binary")
if [[ "$description" != *"$file_description"* ]]; then
    echo "nwnrs binary architecture mismatch for $target: expected '$file_description', got '$description'" >&2
    exit 1
fi

staging=$(mktemp -d "${TMPDIR:-/tmp}/nwnrs-release.XXXXXX")
verify=$(mktemp -d "${TMPDIR:-/tmp}/nwnrs-release-verify.XXXXXX")
cleanup() {
    rm -rf "$staging" "$verify"
}
trap cleanup EXIT
mkdir -p "$staging/$root_name"
cp "$binary" "$staging/$root_name/$executable"
cp "$repo_root/LICENSE" "$staging/$root_name/LICENSE"
cp "$repo_root/crates/nwnrs/README.md" "$staging/$root_name/README.md"

tar -C "$staging" -czf "$output_dir/$archive" "$root_name"
tar -xzf "$output_dir/$archive" -C "$verify"
listing=$(tar -tzf "$output_dir/$archive" | sed '/\/$/d' | LC_ALL=C sort)
expected_listing=$(printf '%s\n' \
    "$root_name/$executable" \
    "$root_name/LICENSE" \
    "$root_name/README.md" | LC_ALL=C sort)
if [[ "$listing" != "$expected_listing" ]]; then
    echo "unexpected files in $archive" >&2
    printf 'expected:\n%s\nactual:\n%s\n' "$expected_listing" "$listing" >&2
    exit 1
fi
cmp "$binary" "$verify/$root_name/$executable"
cmp "$repo_root/LICENSE" "$verify/$root_name/LICENSE"
cmp "$repo_root/crates/nwnrs/README.md" "$verify/$root_name/README.md"

echo "created $output_dir/$archive"

"""Require immutable revisions for external actions and reusable workflows."""

import re
import sys
from pathlib import Path

import yaml


def references(node):
    if isinstance(node, dict):
        for key, value in node.items():
            if key == "uses":
                yield value
            else:
                yield from references(value)
    elif isinstance(node, list):
        for item in node:
            yield from references(item)


failed = False
for path in sorted(Path(".github/workflows").iterdir()):
    if path.suffix not in {".yml", ".yaml"}:
        continue
    for ref in references(yaml.safe_load(path.read_text())):
        if not ref.startswith("./") and not re.search(r"@[0-9a-fA-F]{40}$", ref):
            print(f"{path} requires a full commit SHA for {ref!r}", file=sys.stderr)
            failed = True
sys.exit(failed)

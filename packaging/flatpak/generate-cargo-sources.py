#!/usr/bin/env python3
"""Write cargo-sources.json (offline crate sources for flatpak-builder) from Cargo.lock.

Standard library only; no network needed, because Cargo.lock holds the checksums.
Output matches what flatpak-cargo-generator.py produces for registry crates.
Run it again whenever Cargo.lock changes (`make flatpak-sources`).
"""
import json
import sys
import tomllib
from pathlib import Path

REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"

root = Path(__file__).resolve().parents[2]
lock = tomllib.loads((root / "Cargo.lock").read_text())
out = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).with_name("cargo-sources.json")

sources = []
count = 0
for p in sorted(lock["package"], key=lambda p: (p["name"], p["version"])):
    src = p.get("source")
    if src is None:
        continue  # the pipeq crate itself
    if src != REGISTRY:
        sys.exit(f"unsupported source for {p['name']}: {src}")
    name, version, checksum = p["name"], p["version"], p["checksum"]
    dest = f"cargo/vendor/{name}-{version}"
    sources.append({
        "type": "archive",
        "archive-type": "tar-gzip",
        "url": f"https://static.crates.io/crates/{name}/{name}-{version}.crate",
        "sha256": checksum,
        "dest": dest,
    })
    sources.append({
        "type": "inline",
        "contents": json.dumps({"package": checksum, "files": {}}),
        "dest": dest,
        "dest-filename": ".cargo-checksum.json",
    })
    count += 1
sources.append({
    "type": "inline",
    "contents": '[source.crates-io]\nreplace-with = "vendored-sources"\n\n'
                '[source.vendored-sources]\ndirectory = "cargo/vendor"\n',
    "dest": "cargo",
    "dest-filename": "config",
})
out.write_text(json.dumps(sources, indent=4) + "\n")
print(f"{out}: {count} crates")

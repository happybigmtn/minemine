#!/usr/bin/env python3
"""Fail-closed audit and drift fence for chain/kernel formal verification (Kani)."""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import sys
from pathlib import Path

PROOF_FN_RE = re.compile(
    r"#\[kani::proof\](?:\s*#\[[^\]]+\])*\s*(?:pub(?:\([^)]*\))?\s+)?fn\s+([A-Za-z0-9_]+)\s*\(",
    re.MULTILINE,
)
VACUOUS_ASSUME_RE = re.compile(r"kani::assume\s*\(\s*false\s*\)")


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def main() -> int:
    parser = argparse.ArgumentParser(description="Audit chain/kernel Kani manifest and drift.")
    parser.add_argument(
        "--update",
        action="store_true",
        help="Update source_sha256 entries in manifest.json after re-verification.",
    )
    args = parser.parse_args()

    fv_dir = Path(__file__).resolve().parent
    kernel_dir = fv_dir.parent
    standalone = kernel_dir.parent.name != "chain"
    repo_root = kernel_dir.parent if standalone else fv_dir.parents[2]
    manifest_path = fv_dir / "manifest.json"
    kani_proofs_path = kernel_dir / "src/kani_proofs.rs"
    src_dir = kernel_dir / "src"

    def resolve_source(rel: str) -> Path:
        if standalone and rel.startswith("chain/"):
            return repo_root / rel[len("chain/"):]
        return repo_root / rel

    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    harnesses = manifest.get("harnesses", [])
    expected_count = manifest.get("harness_count")
    manifest_names = [h["name"] for h in harnesses]

    if expected_count != len(manifest_names):
        print(
            f"INVENTORY ERROR: harness_count={expected_count} != len(harnesses)={len(manifest_names)}",
            file=sys.stderr,
        )
        return 1

    proofs_src = kani_proofs_path.read_text(encoding="utf-8")
    found_names = PROOF_FN_RE.findall(proofs_src)
    if sorted(found_names) != sorted(manifest_names):
        missing = sorted(set(manifest_names) - set(found_names))
        extra = sorted(set(found_names) - set(manifest_names))
        print(
            f"INVENTORY ERROR: harness mismatch (missing={missing}, extra={extra})",
            file=sys.stderr,
        )
        return 1

    # Fail closed if any vacuous kani::assume(false) exists anywhere in chain/kernel/src.
    for rs_path in sorted(src_dir.rglob("*.rs")):
        text = rs_path.read_text(encoding="utf-8")
        if VACUOUS_ASSUME_RE.search(text):
            print(
                f"VACUITY ERROR: found kani::assume(false) in {rs_path.relative_to(repo_root)}",
                file=sys.stderr,
            )
            return 1

    # Check or update source_sha256 hashes.
    recorded_hashes: dict[str, str] = manifest.get("source_sha256", {})
    all_sources = sorted(
        {src for h in harnesses for src in h.get("source_files", [])}
    )
    drifted: list[str] = []
    updated_hashes: dict[str, str] = {}

    for rel in all_sources:
        abs_path = resolve_source(rel)
        if not abs_path.is_file():
            print(f"MISSING SOURCE: {rel}", file=sys.stderr)
            return 1
        actual = sha256_file(abs_path)
        updated_hashes[rel] = actual
        if recorded_hashes.get(rel) != actual:
            drifted.append(rel)

    if args.update:
        manifest["source_sha256"] = updated_hashes
        manifest_path.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
        print(
            f"UPDATED {manifest_path.relative_to(repo_root)} ({len(manifest_names)} harnesses, {len(updated_hashes)} source files)"
        )
        return 0

    if drifted:
        for rel in drifted:
            print(f"DRIFT: {rel} sha256 mismatch against manifest.json", file=sys.stderr)
        print(
            f"{len(drifted)} covered file(s) changed: re-run Kani proofs and update manifest",
            file=sys.stderr,
        )
        return 1

    print(
        f"FV OK: {len(manifest_names)}/{len(manifest_names)} bounded Kani helper harnesses in sync with {len(all_sources)} source files (0 vacuous assumptions)"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

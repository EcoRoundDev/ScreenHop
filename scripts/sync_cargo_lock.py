#!/usr/bin/env python3
from __future__ import annotations

import argparse
import re
import sys
import tomllib
from pathlib import Path


PACKAGE_SPLIT_RE = re.compile(r"(?m)(?=^\[\[package\]\]\r?$)")
NAME_LINE_RE = re.compile(r'(?m)^name = "([^"]+)"(\r?)$')
VERSION_LINE_RE = re.compile(r'(?m)^version = "([^"]+)"(\r?)$')
SOURCE_LINE_RE = re.compile(r"(?m)^source = ")


def load_workspace_versions(root: Path) -> dict[str, str]:
    root_toml = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))
    workspace_version = root_toml.get("workspace", {}).get("package", {}).get("version")
    members = root_toml.get("workspace", {}).get("members", []) or ["."]

    versions: dict[str, str] = {}
    for member in members:
        member_toml_path = root / member / "Cargo.toml"
        member_toml = tomllib.loads(member_toml_path.read_text(encoding="utf-8"))
        package = member_toml.get("package")
        if not package:
            continue
        name = package["name"]
        version_field = package.get("version")
        if isinstance(version_field, dict) and version_field.get("workspace") is True:
            if not isinstance(workspace_version, str) or not workspace_version:
                raise ValueError(
                    f"Workspace package '{name}' inherits version, "
                    "but [workspace.package].version is missing"
                )
            version = workspace_version
        elif isinstance(version_field, str) and version_field:
            version = version_field
        else:
            raise ValueError(f"Package '{name}' in {member_toml_path} has no valid version")
        versions[name] = version

    if not versions:
        raise ValueError("No workspace packages found in Cargo.toml")
    return versions


def sync_lock_content(lock_content: str, versions: dict[str, str]) -> tuple[str, list[str]]:
    parts = PACKAGE_SPLIT_RE.split(lock_content)
    found: set[str] = set()
    updated_packages: list[str] = []

    for idx, part in enumerate(parts):
        if not part.startswith("[[package]]"):
            continue
        if SOURCE_LINE_RE.search(part):
            continue
        name_match = NAME_LINE_RE.search(part)
        if not name_match:
            continue
        name = name_match.group(1)
        if name not in versions:
            continue

        found.add(name)
        target_version = versions[name]
        version_match = VERSION_LINE_RE.search(part)
        if not version_match:
            raise ValueError(f"Package '{name}' in Cargo.lock is missing a version line")
        if version_match.group(1) != target_version:
            line_ending = version_match.group(2)
            parts[idx] = VERSION_LINE_RE.sub(
                f'version = "{target_version}"{line_ending}',
                part,
                count=1,
            )
            updated_packages.append(f"{name}: {version_match.group(1)} -> {target_version}")

    missing = sorted(set(versions) - found)
    if missing:
        raise ValueError(f"Workspace packages not found in Cargo.lock: {', '.join(missing)}")

    return "".join(parts), updated_packages


def sync_cargo_lock(root: Path, check_only: bool = False) -> list[str]:
    versions = load_workspace_versions(root)
    lock_path = root / "Cargo.lock"
    with lock_path.open("r", encoding="utf-8", newline="") as f:
        original = f.read()

    synced, updated_packages = sync_lock_content(original, versions)
    if updated_packages and not check_only:
        with lock_path.open("w", encoding="utf-8", newline="") as f:
            f.write(synced)
    return updated_packages


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Sync local workspace package versions in Cargo.lock without modifying dependencies."
    )
    parser.add_argument(
        "--root",
        type=Path,
        default=Path(__file__).resolve().parent.parent,
        help="Repository root containing Cargo.toml and Cargo.lock",
    )
    parser.add_argument(
        "--check",
        action="store_true",
        help="Check whether Cargo.lock is in sync without modifying it",
    )
    args = parser.parse_args(argv)

    updated = sync_cargo_lock(args.root, check_only=args.check)
    if updated:
        for item in updated:
            print(item)
        if args.check:
            print("Cargo.lock workspace versions are out of sync.", file=sys.stderr)
            return 1
    else:
        print("Cargo.lock workspace versions are already in sync.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

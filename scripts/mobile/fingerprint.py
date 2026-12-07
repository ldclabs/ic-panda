#!/usr/bin/env python3
"""Compute narrowed native-build fingerprints for dmsg_mobile.

Only tracks inputs that affect compiled dmsg_mobile artifacts:
- toolchain version (`rustc -vV`, `rust-toolchain.toml`, `.cargo/`)
- relevant root `Cargo.toml` settings (`profile` closure, `patch`, `replace`,
  `workspace.package` metadata excluding unrelated `version`)
- resolved non-dev dependency closure in `Cargo.lock` (plus `uniffi_bindgen`
  for bindings generation)
- non-test source/config files inside local crates of that closure
- caller-provided producer scripts
"""
import hashlib
import json
from pathlib import Path
import subprocess
import tomllib

IGNORED_DIRS = {"target", "build", "node_modules", "tests", "benches", "examples"}
SOURCE_SUFFIXES = {".rs", ".toml", ".json", ".cddl"}


def file_sha256(path: Path) -> bytes:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(block)
    return digest.digest()


def _is_ignored_source(rel: Path) -> bool:
    if IGNORED_DIRS.intersection(rel.parts[:-1]):
        return True
    name = rel.name
    return name == "tests.rs" or name.endswith("_tests.rs")


def _closure_ids(metadata: dict, entry_id: str) -> set[str]:
    nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
    visited, pending = set(), [entry_id]
    while pending:
        pkg_id = pending.pop()
        if pkg_id in visited:
            continue
        visited.add(pkg_id)
        for dep in nodes[pkg_id].get("deps", []):
            kinds = dep.get("dep_kinds")
            if not kinds or any(k.get("kind") in (None, "build") for k in kinds):
                pending.append(dep["pkg"])
    return visited


def _list_crate_files(root: Path, crate_dir: Path) -> list[Path]:
    rel_dir = crate_dir.relative_to(root)
    if (root / ".git").exists():
        listed = subprocess.check_output(
            ["git", "ls-files", "--cached", "--others", "--exclude-standard", "--", str(rel_dir)],
            cwd=root,
            text=True,
        ).splitlines()
        candidates = (root / name for name in listed)
    else:
        candidates = crate_dir.rglob("*")
    files = []
    for path in candidates:
        if not path.is_file() or path.suffix not in SOURCE_SUFFIXES:
            continue
        if _is_ignored_source(path.relative_to(crate_dir)):
            continue
        files.append(path)
    return sorted(set(files))


def _canonical_json(value: object) -> bytes:
    return json.dumps(value, sort_keys=True, separators=(",", ":")).encode()


def _filter_profiles(all_profiles: dict, requested: tuple[str, ...], closure_names: set[str]) -> dict:
    selected = {}
    pending = list(requested)
    while pending:
        name = pending.pop()
        if name in selected or name not in all_profiles:
            continue
        table = dict(all_profiles[name])
        inherits = table.get("inherits")
        if isinstance(inherits, str):
            pending.append(inherits)
        if isinstance(table.get("package"), dict):
            filtered = {
                pkg: cfg
                for pkg, cfg in table["package"].items()
                if pkg == "*" or pkg.split(":", 1)[0] in closure_names
            }
            if filtered:
                table["package"] = filtered
            else:
                table.pop("package")
        selected[name] = table
    return selected


def update_mobile_inputs(
    digest: "hashlib._Hash",
    root: Path,
    *,
    features: tuple[str, ...] = (),
    profiles: tuple[str, ...] = ("dev", "mobile"),
    extra_files: tuple[Path, ...] = (),
) -> dict:
    """Hash narrowed dmsg_mobile build inputs into `digest` and return cargo metadata."""
    root = root.resolve()
    cmd = ["cargo", "metadata", "--locked", "--format-version", "1"]
    if features:
        cmd += ["--features", ",".join(f"dmsg_mobile/{f}" for f in features)]
    metadata = json.loads(subprocess.check_output(cmd, cwd=root))
    packages = {pkg["id"]: pkg for pkg in metadata["packages"]}
    entry_id = next(pkg["id"] for pkg in metadata["packages"] if pkg["name"] == "dmsg_mobile")
    closure = _closure_ids(metadata, entry_id)

    local_dirs: list[Path] = []
    closure_keys: set[tuple[str, str, str | None]] = set()
    closure_names: set[str] = set()
    resolved_summary = []
    for pkg_id in sorted(closure):
        pkg = packages[pkg_id]
        source = pkg.get("source")
        closure_keys.add((pkg["name"], pkg["version"], source))
        closure_names.add(pkg["name"])
        resolved_summary.append({
            "name": pkg["name"],
            "version": pkg["version"],
            "source": source,
        })
        if source is None:
            crate_dir = Path(pkg["manifest_path"]).parent.resolve()
            if not crate_dir.is_relative_to(root):
                raise SystemExit(f"A local native dependency is outside the repository: {crate_dir}")
            local_dirs.append(crate_dir)

    lock_data = tomllib.loads((root / "Cargo.lock").read_text())
    lock_entries = [
        pkg
        for pkg in lock_data.get("package", [])
        if (pkg.get("name"), pkg.get("version"), pkg.get("source")) in closure_keys
        or pkg.get("name") == "uniffi_bindgen"
    ]
    lock_entries.sort(key=lambda p: (p.get("name", ""), p.get("version", ""), p.get("source") or ""))

    manifest_data = tomllib.loads((root / "Cargo.toml").read_text())
    ws_pkg = dict(manifest_data.get("workspace", {}).get("package", {}))
    ws_pkg.pop("version", None)
    ws_deps = {
        dep_key: dep_val
        for dep_key, dep_val in manifest_data.get("workspace", {}).get("dependencies", {}).items()
        if dep_key in closure_names
        or (isinstance(dep_val, dict) and dep_val.get("package") in closure_names)
    }
    manifest_summary = {
        "features": sorted(features),
        "workspace_package": ws_pkg,
        "workspace_dependencies": ws_deps,
        "profile": _filter_profiles(manifest_data.get("profile", {}), profiles, closure_names),
        "patch": manifest_data.get("patch", {}),
        "replace": manifest_data.get("replace", {}),
    }

    digest.update(b"mobile-fingerprint-v2\0")
    digest.update(subprocess.check_output(["rustc", "-vV"], cwd=root))
    digest.update(b"\0manifest\0" + _canonical_json(manifest_summary))
    digest.update(b"\0resolve\0" + _canonical_json(resolved_summary))
    digest.update(b"\0lock\0" + _canonical_json(lock_entries))

    tracked_files: set[Path] = {
        root / "rust-toolchain.toml",
        root / "scripts/mobile/cargo-bindgen.py",
        root / "scripts/mobile/fingerprint.py",
    }
    cargo_dir = root / ".cargo"
    if cargo_dir.is_dir():
        tracked_files.update(p for p in cargo_dir.rglob("*") if p.is_file())
    tracked_files.update(Path(p).resolve() for p in extra_files)
    for crate_dir in sorted(set(local_dirs)):
        tracked_files.update(_list_crate_files(root, crate_dir))

    for path in sorted(tracked_files):
        if not path.is_file():
            continue
        digest.update(b"\0file\0" + str(path.relative_to(root)).encode() + b"\0")
        digest.update(file_sha256(path))
    return metadata

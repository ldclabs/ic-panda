#!/usr/bin/env python3
"""Bind generated Swift and native slices to source, toolchain, profile and targets."""
import argparse
import hashlib
import json
import os
import pathlib
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/mobile"))
from fingerprint import update_mobile_inputs  # noqa: E402

BRIDGE = ROOT / "src/dmsg_ios/CoreBridge"
MANIFEST = BRIDGE / "Artifacts/build.json"
TARGET_SLICES = {
    "aarch64-apple-ios": "ios-arm64",
    "aarch64-apple-ios-sim": "ios-arm64-simulator",
}
DEFAULT_TARGETS = ("aarch64-apple-ios", "aarch64-apple-ios-sim")
VALID_LTO = {"thin", "fat", "true", "false", "off"}


def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            h.update(block)
    return h.hexdigest()


def command(*args):
    return subprocess.check_output(args, cwd=ROOT, text=True).strip()


def parse_targets(raw):
    targets = [item.strip() for item in raw.split(",") if item.strip()]
    if not targets or any(t not in TARGET_SLICES for t in targets):
        raise SystemExit("Targets must be aarch64-apple-ios and/or aarch64-apple-ios-sim")
    return list(dict.fromkeys(targets))


def source_hash(profile=None, release_lto=None):
    h = hashlib.sha256()
    profiles = ("dev", "release") if profile in (None, "release") else ("dev",)
    if profile == "release":
        lto = release_lto or os.environ.get("DMSG_IOS_RELEASE_LTO", "thin")
        if lto not in VALID_LTO:
            raise SystemExit("DMSG_IOS_RELEASE_LTO must be thin, fat, true, false, or off")
        h.update(b"release-lto=" + lto.encode() + b"\0")
    update_mobile_inputs(
        h,
        ROOT,
        profiles=profiles,
        extra_files=(ROOT / "scripts/ios/build-core.sh", ROOT / "scripts/ios/artifacts.py"),
    )
    return h.hexdigest()


def artifacts():
    return [
        BRIDGE / "Generated/DMsgCore.swift",
        *sorted((BRIDGE / "Artifacts/DMsgCoreFFI.xcframework").rglob("*.a")),
        *sorted((BRIDGE / "Headers").glob("*")),
    ]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("action", choices=["record", "verify", "fingerprint"])
    parser.add_argument("--profile", choices=["debug", "release"])
    parser.add_argument("--targets", default=None)
    parser.add_argument("--release-lto", default=None)
    parser.add_argument("--source-sha256")
    args = parser.parse_args()
    requested_targets = parse_targets(args.targets) if args.targets else list(DEFAULT_TARGETS)
    if args.action == "fingerprint":
        print(source_hash(profile=args.profile, release_lto=args.release_lto))
        return
    if args.action == "record":
        if not args.profile:
            parser.error("record requires --profile")
        current_source = source_hash(profile=args.profile, release_lto=args.release_lto)
        if args.source_sha256 and args.source_sha256 != current_source:
            parser.exit(os.EX_TEMPFAIL, "Rust build inputs changed during the build; rebuild before recording artifacts\n")
        files = artifacts()
        present_slices = {p.parent.name for p in files if p.suffix == ".a"}
        expected_slices = {TARGET_SLICES[t] for t in requested_targets}
        if present_slices != expected_slices:
            raise SystemExit(
                f"Expected XCFramework slices {sorted(expected_slices)}, found {sorted(present_slices)}"
            )
        value = {
            "schema": 2,
            "commit": command("git", "rev-parse", "HEAD"),
            "source_sha256": current_source,
            "profile": args.profile,
            "targets": requested_targets,
            "rustc": command("rustc", "--version"),
            "xcode": command("xcodebuild", "-version"),
            "artifacts": {str(p.relative_to(ROOT)): digest(p) for p in files},
        }
        if args.profile == "release":
            value["release_lto"] = args.release_lto or os.environ.get("DMSG_IOS_RELEASE_LTO", "thin")
        MANIFEST.write_text(json.dumps(value, indent=2) + "\n")
    else:
        if not MANIFEST.is_file():
            raise SystemExit("Missing native artifact manifest; rebuild the core")
        value = json.loads(MANIFEST.read_text())
        profile = args.profile or value.get("profile")
        if args.profile and value.get("profile") != args.profile:
            raise SystemExit(f"Expected {args.profile} native libraries, found {value.get('profile')}")
        recorded_targets = value.get("targets") or list(DEFAULT_TARGETS)
        if not set(requested_targets).issubset(recorded_targets):
            raise SystemExit(
                f"Expected targets {requested_targets}, found {recorded_targets}; rebuild the core"
            )
        current_source = source_hash(profile=profile, release_lto=args.release_lto)
        if value.get("source_sha256") != current_source:
            raise SystemExit("Rust sources differ from the native artifacts; rebuild the core")
        if value.get("rustc") != command("rustc", "--version"):
            raise SystemExit("Rust compiler version changed; rebuild the core")
        for name, expected in value.get("artifacts", {}).items():
            path = ROOT / name
            if not path.is_file() or digest(path) != expected:
                raise SystemExit(f"Artifact changed: {name}")
        print(f"Verified {value['profile']} native artifacts ({','.join(recorded_targets)}) and source fingerprint")


if __name__ == "__main__":
    main()

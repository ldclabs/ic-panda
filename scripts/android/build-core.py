#!/usr/bin/env python3
"""Build the same fingerprinted mobile core for Kotlin and every requested ABI."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/mobile"))
from fingerprint import update_mobile_inputs  # noqa: E402

APP = ROOT / "src/dmsg_android/app"
GENERATED = APP / "build/generated/dmsg"
BINDGEN_CARGO = ROOT / "scripts/mobile/cargo-bindgen.py"
NDK_VERSION = "28.2.13676358"
TARGETS = {"arm64-v8a": ("aarch64-linux-android", "aarch64-linux-android31"),
           "x86_64": ("x86_64-linux-android", "x86_64-linux-android31")}


def file_hash(path):
    digest = hashlib.sha256()
    with path.open("rb") as source:
        for block in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def library_name(abi):
    return f"jniLibs/{abi}/libdmsg_mobile.so"


def run(args, env=None):
    subprocess.run(args, cwd=ROOT, env=env, check=True)


def ndk_revision(ndk_dir: Path):
    props = ndk_dir / "source.properties"
    if not props.is_file():
        return None
    for line in props.read_text(encoding="utf-8").splitlines():
        key, sep, value = line.partition("=")
        if sep and key.strip() == "Pkg.Revision":
            return value.strip()
    return None


def resolve_ndk(sdk):
    candidates = []
    if sdk:
        candidates.append(Path(sdk) / "ndk" / NDK_VERSION)
    env_ndk = os.environ.get("ANDROID_NDK_HOME")
    if env_ndk:
        candidates.append(Path(env_ndk))
    for candidate in candidates:
        if ndk_revision(candidate) == NDK_VERSION:
            return candidate.resolve()
    if env_ndk:
        found = ndk_revision(Path(env_ndk))
        raise SystemExit(
            f"Android NDK {NDK_VERSION} is required (ANDROID_NDK_HOME points to {found or 'missing NDK'} at {env_ndk})"
        )
    raise SystemExit(f"Install Android NDK {NDK_VERSION} under ANDROID_HOME/ndk/{NDK_VERSION}")


def fingerprint(fixtures=False):
    digest = hashlib.sha256()
    digest.update(b"ui-fixtures" if fixtures else b"production")
    digest.update(NDK_VERSION.encode())
    sdk = os.environ.get("ANDROID_HOME", os.environ.get("ANDROID_SDK_ROOT"))
    if sdk or os.environ.get("ANDROID_NDK_HOME"):
        ndk = resolve_ndk(sdk)
        digest.update((ndk / "source.properties").read_bytes())
    # Only producers affect native bytes. Test runners/package inspectors consume
    # artifacts and must not invalidate every ABI when their checks change.
    metadata = update_mobile_inputs(
        digest,
        ROOT,
        features=("ui-fixtures",) if fixtures else (),
        profiles=("dev", "mobile"),
        extra_files=(ROOT / "scripts/android/build-core.py", ROOT / "scripts/android/build-core.sh"),
    )
    return digest.hexdigest(), metadata


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--bindings-only", action="store_true")
    parser.add_argument("--verify", action="store_true")
    parser.add_argument("--native-only", action="store_true")
    parser.add_argument("--fixtures", action="store_true", help="Isolated QA library; never use for release")
    parser.add_argument("--abis", default=os.environ.get("DMSG_ANDROID_ABIS", "arm64-v8a,x86_64"))
    args = parser.parse_args()
    global GENERATED
    GENERATED = APP / ("build/generated/dmsg-qa" if args.fixtures else "build/generated/dmsg")
    abis = args.abis.split(",")
    if not abis or any(a not in TARGETS for a in abis):
        parser.error("ABIs must be arm64-v8a and/or x86_64")
    build_id, metadata = fingerprint(args.fixtures)
    manifest = GENERATED / "manifest.json"
    state = json.loads(manifest.read_text()) if manifest.exists() else {}
    recorded = state.get("outputs", {})
    matching = state.get("source") == build_id
    def valid(name):
        path = GENERATED / name
        return name in recorded and path.is_file() and file_hash(path) == recorded[name]

    bindings = {str(p.relative_to(GENERATED)) for p in (GENERATED / "kotlin").rglob("*") if p.is_file()}
    required = {"kotlin/net/dmsg/core/BuildIdentity.kt", "kotlin/net/dmsg/core/dmsg_mobile.kt"}
    bindings_valid = (matching and required <= bindings
                      and bindings == {name for name in recorded if name.startswith("kotlin/")}
                      and all(valid(name) for name in bindings))
    if args.bindings_only and not args.verify and bindings_valid:
        print("Reusing verified dMsg core " + build_id)
        return
    built = [abi for abi in TARGETS if matching and abi in state.get("abis", []) and valid(library_name(abi))]
    requested_valid = set(abis).issubset(built)
    recorded_valid = set(state.get("abis", [])) == set(built)
    if args.verify:
        if not matching:
            raise SystemExit("Stale native/Kotlin build: source fingerprint changed")
        if not bindings_valid:
            raise SystemExit("Missing or stale Kotlin bindings")
        if not requested_valid or not recorded_valid:
            raise SystemExit("Missing or stale native ABI")
        print("Verified dMsg core " + build_id)
        return
    if bindings_valid and requested_valid and recorded_valid:
        print("Reusing verified dMsg core " + build_id)
        return
    if args.native_only and not bindings_valid:
        raise SystemExit("Generate current Kotlin bindings before native slices")
    target = Path(metadata["target_directory"])
    if args.fixtures:
        target = target / "ui-fixtures"
    env = dict(os.environ, CARGO_TARGET_DIR=str(target))
    # Fingerprinted per-target settings below are authoritative, including CI.
    env.pop("RUSTFLAGS", None)
    env.pop("CARGO_ENCODED_RUSTFLAGS", None)
    if not bindings_valid:
        features = "bindgen,ui-fixtures" if args.fixtures else "bindgen"
        # DMSG_MOBILE_BUILD_ID is only a runtime return string in build_identity();
        # leaving it unset on host bindgen shares the host binary/dylib cache with iOS.
        bindgen_env = dict(env)
        bindgen_env.pop("DMSG_MOBILE_BUILD_ID", None)
        bindgen_env.setdefault("CARGO_PROFILE_DEV_DEBUG", "0")
        run([sys.executable, str(BINDGEN_CARGO), "build", "--locked", "-p", "dmsg_mobile",
             "--features", features, "--bin", "dmsg-mobile-bindgen"], bindgen_env)
        run([sys.executable, str(BINDGEN_CARGO), "rustc", "--locked", "-p", "dmsg_mobile",
             "--lib", "--crate-type", "cdylib", "--features", features], bindgen_env)
        suffix = "dylib" if platform.system() == "Darwin" else "so"
        GENERATED.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix="bindings-", dir=GENERATED) as temp:
            run([str(target / "debug/dmsg-mobile-bindgen"), "generate", "--library",
                 str(target / ("debug/libdmsg_mobile." + suffix)), "--language", "kotlin",
                 "--no-format", "--out-dir", temp], bindgen_env)
            destination = GENERATED / "kotlin"
            if destination.exists():
                shutil.rmtree(destination)
            shutil.move(temp, destination)
        package = GENERATED / "kotlin/net/dmsg/core"
        (package / "BuildIdentity.kt").write_text(
            'package net.dmsg.core\n\ninternal object BuildIdentity { const val HASH = "' + build_id + '" }\n')
    if not args.bindings_only:
        sdk = os.environ.get("ANDROID_HOME", os.environ.get("ANDROID_SDK_ROOT"))
        if not sdk and not os.environ.get("ANDROID_NDK_HOME"):
            raise SystemExit("Set ANDROID_HOME or ANDROID_NDK_HOME to locate Android NDK " + NDK_VERSION)
        ndk = resolve_ndk(sdk)
        host = "darwin-x86_64" if platform.system() == "Darwin" else "linux-x86_64"
        toolchain = ndk / "toolchains/llvm/prebuilt" / host / "bin"
        cargo_home = Path(env.get("CARGO_HOME") or Path.home() / ".cargo").resolve()
        sysroot = Path(subprocess.check_output(["rustc", "--print", "sysroot"], cwd=ROOT, text=True).strip()).resolve()
        rust_remaps = [
            f"--remap-path-prefix={path}={alias}"
            for path, alias in ((ROOT, "/src"), (cargo_home, "/cargo"), (sysroot, "/rustc"))
            if not any(ch.isspace() for ch in str(path))
        ]
        c_remaps = [
            f"-ffile-prefix-map={path}={alias}"
            for path, alias in ((ROOT, "/src"), (cargo_home, "/cargo"), (ndk, "/ndk"))
            if not any(ch.isspace() for ch in str(path))
        ]
        for abi in abis:
            if abi in built:
                continue
            triple, compiler = TARGETS[abi]
            name = triple.replace("-", "_")
            native_env = dict(env, DMSG_MOBILE_BUILD_ID=build_id)
            rustflags = " ".join([
                "-C", "link-arg=-Wl,-z,max-page-size=16384",
                "-C", "link-arg=-Wl,--build-id=none",
                *rust_remaps,
            ])
            cflags = " ".join(c_remaps)
            native_env.update({f"CC_{name}": str(toolchain / (compiler + "-clang")),
                f"AR_{name}": str(toolchain / "llvm-ar"),
                f"CARGO_TARGET_{name.upper()}_LINKER": str(toolchain / (compiler + "-clang")),
                f"CARGO_TARGET_{name.upper()}_RUSTFLAGS": rustflags})
            if cflags:
                native_env[f"CFLAGS_{name}"] = cflags
                native_env[f"CXXFLAGS_{name}"] = cflags
            run(["cargo", "rustc", "--locked", "-p", "dmsg_mobile", "--lib", "--crate-type", "cdylib",
                 "--target", triple, "--profile", "mobile"]
                + (["--features", "ui-fixtures"] if args.fixtures else []), native_env)
            output = GENERATED / "jniLibs" / abi
            output.mkdir(parents=True, exist_ok=True)
            shutil.copy2(target / triple / "mobile/libdmsg_mobile.so", output / "libdmsg_mobile.so")
            recorded[library_name(abi)] = file_hash(output / "libdmsg_mobile.so")
            built.append(abi)
    if fingerprint(args.fixtures)[0] != build_id:
        raise SystemExit("Sources changed during build; rerun before packaging")
    outputs = {str(p.relative_to(GENERATED)): file_hash(p) for p in (GENERATED / "kotlin").rglob("*") if p.is_file()}
    outputs.update({library_name(abi): recorded[library_name(abi)] for abi in built})
    with tempfile.NamedTemporaryFile(mode="w", dir=GENERATED, delete=False) as draft:
        json.dump({"source": build_id, "fixtures": args.fixtures, "abis": built, "outputs": outputs}, draft, indent=2)
        draft.write("\n")
    os.replace(draft.name, manifest)
    print("Built dMsg core " + build_id + " for " + ",".join(built))


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Build, sign and verify the standalone direct/F-Droid arm64-v8a APK."""
import argparse
import ctypes
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
ANDROID = ROOT / "src/dmsg_android"
BUILD = (ANDROID / "app/build").resolve()
SIGNING_SPEC = ROOT / "scripts/android/direct-signing.json"
DEFAULT_OUTPUT = ROOT / "misc/dmsg-android-direct"


def build_environment():
    env = os.environ.copy()
    if sys.platform == "darwin":
        env.setdefault("ANDROID_HOME", str(Path.home() / "Library/Android/sdk"))
        if "JAVA_HOME" not in env and shutil.which("brew"):
            prefix = subprocess.check_output(["brew", "--prefix", "openjdk@21"], text=True).strip()
            env["JAVA_HOME"] = prefix
    if (BUILD.parent / "tmp").is_dir():
        env.setdefault("TMPDIR", str(BUILD.parent / "tmp"))
    return env


def keychain_password(alias):
    security = ctypes.CDLL("/System/Library/Frameworks/Security.framework/Security")
    service = b"net.dmsg.android.direct-release"
    account = alias.encode()
    size, data = ctypes.c_uint32(), ctypes.c_void_p()
    status = security.SecKeychainFindGenericPassword(
        None, len(service), service, len(account), account, ctypes.byref(size), ctypes.byref(data), None)
    if status:
        sys.exit(f"Cannot read the dMsg direct signing password from Keychain (OSStatus {status}).")
    try:
        return ctypes.string_at(data, size.value).decode()
    finally:
        security.SecKeychainItemFreeContent(None, data)


def signing_environment(env, spec):
    env = env.copy()
    alias = env.get("DMSG_ANDROID_KEY_ALIAS") or spec["keyAlias"]
    if sys.platform == "darwin" and not env.get("DMSG_ANDROID_KEYSTORE"):
        store = Path.home() / "Library/Application Support/dMsg/DirectSigning/net.dmsg.android-direct.p12"
        if not store.is_file():
            sys.exit("Set DMSG_ANDROID_KEYSTORE to the direct release keystore.")
        password = keychain_password(alias)
        env.update(
            DMSG_ANDROID_KEYSTORE=str(store),
            DMSG_ANDROID_KEY_ALIAS=alias,
            DMSG_ANDROID_STORE_PASSWORD=password,
            DMSG_ANDROID_KEY_PASSWORD=password,
        )
    else:
        env.setdefault("DMSG_ANDROID_KEY_ALIAS", alias)
        if env.get("DMSG_ANDROID_STORE_PASSWORD") and not env.get("DMSG_ANDROID_KEY_PASSWORD"):
            env["DMSG_ANDROID_KEY_PASSWORD"] = env["DMSG_ANDROID_STORE_PASSWORD"]
    for name in ("KEYSTORE", "KEY_ALIAS", "STORE_PASSWORD", "KEY_PASSWORD"):
        if not env.get("DMSG_ANDROID_" + name):
            sys.exit("Missing DMSG_ANDROID_" + name)
    env["DMSG_ANDROID_KEYSTORE"] = str(Path(env["DMSG_ANDROID_KEYSTORE"]).resolve(strict=True))
    return env


def sha256_file(path):
    digest = hashlib.sha256()
    with path.open("rb") as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def main():
    spec = json.loads(SIGNING_SPEC.read_text())
    parser = argparse.ArgumentParser(description="Build and verify the signed direct/F-Droid Android APK.")
    parser.add_argument("--output-dir", type=Path, default=DEFAULT_OUTPUT, help="Directory for output APK and checksum")
    parser.add_argument("--foss-only", action="store_true", help="Pass -Pdmsg.fossOnly=true to Gradle")
    parser.add_argument("--no-verification-json", action="store_true", help="Skip writing the verification JSON alongside the APK")
    args = parser.parse_args()

    abi = spec["abi"]
    asset = spec["asset"]
    expected_signer = spec["sha256Hex"]

    env = signing_environment(build_environment(), spec)
    gradle_cmd = [
        str(ANDROID / "gradlew"),
        "--console=plain",
        "--dependency-verification=strict",
        "--max-workers=3",
        f"-Pdmsg.abis={abi}",
    ]
    if args.foss_only:
        gradle_cmd.append("-Pdmsg.fossOnly=true")
    gradle_cmd.append(":app:assembleProductionNoneRelease")
    subprocess.run(gradle_cmd, cwd=ANDROID, env=env, check=True)

    variant = "productionNoneRelease"
    apk = BUILD / "outputs/apk/productionNone/release/app-production-none-release.apk"
    if not apk.is_file():
        sys.exit(f"Expected signed APK at {apk}")
    metadata = BUILD / "intermediates/packaged_manifests" / variant / "processProductionNoneReleaseManifestForPackage/output-metadata.json"
    manifest = json.loads(metadata.read_text())
    if manifest["applicationId"] != spec["packageName"] or manifest["variantName"] != variant:
        sys.exit("Unexpected package or variant in release metadata.")

    output_dir = args.output_dir.resolve()
    output_dir.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output_dir) as tmp:
        tmp_dir = Path(tmp)
        delivery = tmp_dir / asset
        shutil.copyfile(apk, delivery)
        verify_cmd = [
            sys.executable,
            str(ROOT / "scripts/android/verify-package.py"),
            str(delivery),
            "--abis",
            abi,
            "--expected-signer",
            expected_signer,
        ]
        report = tmp_dir / f"{asset}.verification.json"
        if not args.no_verification_json:
            verify_cmd += ["--output", str(report)]
        subprocess.run(verify_cmd, env=env, check=True)

        digest = sha256_file(delivery)
        checksum = tmp_dir / f"{asset}.sha256"
        checksum.write_text(f"{digest}  {asset}\n")

        delivery.replace(output_dir / delivery.name)
        checksum.replace(output_dir / checksum.name)
        if not args.no_verification_json:
            report.replace(output_dir / report.name)

    version, = manifest["elements"]
    print(f"Verified direct APK ({version['versionName']} / {version['versionCode']}): {output_dir / asset}")


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Verify packaged native code; APKs also require uncompressed ZIP page alignment."""
import argparse
import hashlib
import json
import os
import re
import shutil
import struct
import subprocess
import zipfile
from pathlib import Path

DEPENDENCY_INFO_BLOCK_ID = 0x504B4453
APK_SIG_BLOCK_MAGIC = b"APK Sig Block 42"


def normalize_sha256(value):
    cleaned = value.replace(":", "").strip().lower()
    if len(cleaned) != 64 or any(c not in "0123456789abcdef" for c in cleaned):
        raise ValueError("Invalid SHA-256 fingerprint: " + value)
    return cleaned


def inspect_signing_block(raw):
    """Return APK Signing Block pair IDs when present; reject Google Play DependencyInfoBlock."""
    eocd = raw.rfind(b"PK\x05\x06", max(0, len(raw) - 65557))
    if eocd < 0 or eocd + 22 > len(raw):
        raise ValueError("Missing ZIP End of Central Directory")
    cd_offset = struct.unpack_from("<I", raw, eocd + 16)[0]
    if cd_offset < 32 or raw[cd_offset - 16:cd_offset] != APK_SIG_BLOCK_MAGIC:
        return []
    tail_size = struct.unpack_from("<Q", raw, cd_offset - 24)[0]
    block_start = cd_offset - 8 - tail_size
    if block_start < 0 or block_start + 8 > cd_offset - 24:
        raise ValueError("Malformed APK Signing Block bounds")
    head_size = struct.unpack_from("<Q", raw, block_start)[0]
    if head_size != tail_size:
        raise ValueError("Mismatched APK Signing Block sizes")
    ids = []
    pos = block_start + 8
    limit = cd_offset - 24
    while pos < limit:
        if pos + 12 > limit:
            raise ValueError("Truncated APK Signing Block entry")
        pair_len = struct.unpack_from("<Q", raw, pos)[0]
        if pair_len < 4 or pos + 8 + pair_len > limit:
            raise ValueError("Invalid APK Signing Block pair length")
        pair_id = struct.unpack_from("<I", raw, pos + 8)[0]
        ids.append(f"0x{pair_id:08x}")
        if pair_id == DEPENDENCY_INFO_BLOCK_ID:
            raise ValueError("APK contains Google Play DependencyInfoBlock (0x504b4453)")
        pos += 8 + pair_len
    return ids


def find_apksigner():
    direct = shutil.which("apksigner")
    if direct:
        return direct
    sdk = os.environ.get("ANDROID_HOME") or os.environ.get("ANDROID_SDK_ROOT")
    if not sdk:
        default_mac = Path.home() / "Library/Android/sdk"
        if default_mac.is_dir():
            sdk = str(default_mac)
    if sdk:
        build_tools = Path(sdk) / "build-tools"
        if build_tools.is_dir():
            for candidate in sorted(build_tools.glob("*/apksigner"), reverse=True):
                if candidate.is_file():
                    return str(candidate)
    raise ValueError("apksigner not found; set ANDROID_HOME or install Android build-tools")


def verify_apk_signer(path, expected_sha256):
    expected = normalize_sha256(expected_sha256)
    apksigner = find_apksigner()
    env = os.environ.copy()
    if "JAVA_HOME" not in env and shutil.which("brew"):
        try:
            prefix = subprocess.check_output(["brew", "--prefix", "openjdk@21"], text=True).strip()
            env["JAVA_HOME"] = prefix
            env["PATH"] = f"{prefix}/bin:{env.get('PATH', '')}"
        except subprocess.CalledProcessError:
            pass
    output = subprocess.check_output([apksigner, "verify", "--print-certs", str(path)], env=env, text=True)
    certs = [m.group(1).lower() for m in re.finditer(r"certificate SHA-256 digest:\s*([0-9a-fA-F]{64})", output)]
    if not certs:
        raise ValueError("Could not read signer SHA-256 from apksigner output")
    if certs != [expected]:
        raise ValueError(f"APK signer SHA-256 mismatch: expected {expected}, got {certs}")
    return expected


def inspect(path, required, allow_ui_fixtures=False, expected_signer=None):
    bundle = path.suffix.lower() == ".aab"
    raw = path.read_bytes()
    signing_block_ids = [] if bundle else inspect_signing_block(raw)
    signer_sha256 = None
    if expected_signer:
        if bundle:
            raise ValueError("--expected-signer is only supported for APKs")
        signer_sha256 = verify_apk_signer(path, expected_signer)
    libraries = []
    fixture_entries = []
    with zipfile.ZipFile(path) as archive:
        for entry in archive.infolist():
            if entry.filename.endswith((".dex", ".so")):
                data = archive.read(entry)
                if any(marker in data for marker in (b"open_ui_fixture", b"openUiFixture", b"WorkspaceFlowTest",
                                                     b"QaWorkspaceActivity", b"Sample-only password", b"Scale-only secret")):
                    fixture_entries.append(entry.filename)
            parts = entry.filename.split("/")
            native_path = parts[1:] if bundle else parts
            if len(native_path) != 3 or native_path[0] != "lib" or not native_path[-1].endswith(".so"):
                continue
            data = archive.read(entry)
            if data[:6] != b"\x7fELF\x02\x01":
                raise ValueError("Expected 64-bit little-endian ELF: " + entry.filename)
            machine = struct.unpack_from("<H", data, 18)[0]
            if machine != {"arm64-v8a": 183, "x86_64": 62}.get(native_path[1]):
                raise ValueError("ELF machine does not match packaged ABI: " + entry.filename)
            offset = struct.unpack_from("<Q", data, 32)[0]
            size, count = struct.unpack_from("<HH", data, 54)
            aligns = []
            for index in range(count):
                p = offset + size * index
                if struct.unpack_from("<I", data, p)[0] == 1:
                    alignment = struct.unpack_from("<Q", data, p + 48)[0]
                    if alignment < 16384:
                        raise ValueError("ELF LOAD alignment below 16 KiB: " + entry.filename)
                    aligns.append(alignment)
            if not aligns:
                raise ValueError("No loadable segments: " + entry.filename)
            name_length, extra_length = struct.unpack_from("<HH", raw, entry.header_offset + 26)
            data_offset = entry.header_offset + 30 + name_length + extra_length
            if not bundle and (entry.compress_type != zipfile.ZIP_STORED or data_offset % 16384):
                raise ValueError("Expected uncompressed 16 KiB ZIP alignment: " + entry.filename)
            libraries.append({"path": entry.filename, "sha256": hashlib.sha256(data).hexdigest(), "machine": machine, "load_alignment": aligns,
                              "zip_offset": data_offset if not bundle else None})
    observed = {item["path"].split("/")[-2] for item in libraries}
    if not set(required).issubset(observed):
        raise ValueError("Missing requested ABIs: " + ",".join(sorted(set(required) - observed)))
    if fixture_entries and not allow_ui_fixtures:
        raise ValueError("UI fixture code in ordinary package: " + ",".join(fixture_entries))
    return {"bundle" if bundle else "apk": path.name, "sha256": hashlib.sha256(raw).hexdigest(), "bytes": len(raw), "libraries": libraries,
            "signing_block_ids": signing_block_ids, "dependency_info_block_absent": True if not bundle else None,
            "signer_sha256": signer_sha256,
            "ui_fixture_entries": fixture_entries, "ui_fixtures_allowed": allow_ui_fixtures,
            "scope": "Static bundle ELF validation only; generated APK splits need ZIP alignment and runtime checks."
                if bundle else "Static ELF/ZIP/signing-block validation only; runtime, R8 and hardware require separate checks."}


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("package", type=Path, help="APK or AAB")
    parser.add_argument("--abis", default="arm64-v8a,x86_64")
    parser.add_argument("--output", type=Path)
    parser.add_argument("--allow-ui-fixtures", action="store_true", help="Only for an explicitly isolated QA package")
    parser.add_argument("--expected-signer", help="Require APK signature matching this certificate SHA-256")
    args = parser.parse_args()
    report = json.dumps(inspect(args.package, args.abis.split(","), args.allow_ui_fixtures, args.expected_signer), indent=2) + "\n"
    if args.output:
        args.output.write_text(report)
    print(report)

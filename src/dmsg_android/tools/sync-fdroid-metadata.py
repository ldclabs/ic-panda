#!/usr/bin/env python3
"""Sync Fastlane metadata or render the F-Droid recipe for a release commit."""
import argparse
import json
import re
import subprocess
import sys
import tomllib
import xml.etree.ElementTree as ET
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
ANDROID = ROOT / "src/dmsg_android"
RES_DIR = ANDROID / "app/src/main/res"
FASTLANE = ROOT / "fastlane/metadata/android"
ICON_SOURCE = ROOT / "src/dmsg_frontend/static/_assets/dmsg/icon-512.png"
RECIPE = ANDROID / "fdroid/net.dmsg.android.yml.in"
RUST_TOOLCHAIN = ROOT / "rust-toolchain.toml"
BUILD_CORE = ROOT / "scripts/android/build-core.py"
DIRECT_SIGNING = ROOT / "scripts/android/direct-signing.json"
VERIFICATION_METADATA = ANDROID / "gradle/verification-metadata.xml"
GRADLE_LOCKFILE = ANDROID / "app/gradle.lockfile"
CARGO_LOCK = ROOT / "Cargo.lock"
RUSTLS_README = ANDROID / "rustls-platform-verifier/README.md"

PROPRIETARY_MAVEN_PREFIXES = (
    "com.google.firebase:",
    "com.google.android.gms:",
    "com.google.android.play:",
    "com.android.billingclient:",
    "androidx.credentials:credentials-play-services-auth:",
)

LOCALE_MAP = {
    "values": "en-US",
    "values-b+ar": "ar",
    "values-b+bn": "bn",
    "values-b+de": "de-DE",
    "values-b+es": "es-ES",
    "values-b+fil": "fil",
    "values-b+fr": "fr-FR",
    "values-b+hi": "hi-IN",
    "values-in": "id",
    "values-b+it": "it-IT",
    "values-b+ja": "ja-JP",
    "values-b+ko": "ko-KR",
    "values-b+ms": "ms",
    "values-b+nl": "nl-NL",
    "values-b+pl": "pl-PL",
    "values-b+pt+BR": "pt-BR",
    "values-b+ru": "ru-RU",
    "values-b+th": "th",
    "values-b+tr": "tr-TR",
    "values-b+ur": "ur",
    "values-b+vi": "vi",
    "values-b+zh+Hans": "zh-CN",
    "values-b+zh+Hant": "zh-TW",
}

FULL_DESCRIPTIONS = {
    "en-US": """dMsg is a post-quantum, end-to-end encrypted private workspace built by ICPanda DAO.

Key capabilities:
- Post-quantum encrypted vault for passwords, passkeys/TOTP codes, keys, notes, contacts and local files (X-Wing ML-KEM-768 + X25519, AES-256-GCM, Ed25519 + ML-DSA-65).
- Android Autofill service for hardware-protected login filling across apps and verified websites.
- End-to-end encrypted private channels and native dMsg email verified against Internet Computer (ICP) public keys, plus PQMail/1 encrypted external email.
- Expiring encrypted file sharing and browser upload collection links (Plus and above).
- Offline encrypted drafts, hardware-backed Android Keystore unlock, local encrypted backups and QR/browser pairing via connect.dmsg.net.

FOSS edition note:
- Built from open-source code with no Google Play Services, Firebase, ads or analytics SDKs.
- Background sync uses foreground refresh and local notifications rather than Firebase Cloud Messaging.
- Production sync and delivery use open-source Internet Computer canisters together with closed-source relay workers at api.dmsg.net.
""",
    "zh-CN": """dMsg 端密是由 ICPanda DAO 打造的后量子端到端加密私密工作台。

核心功能：
- 后量子加密保险库：集中保管密码、一次性验证码、密钥、笔记、通讯录与本地文件（采用 X-Wing ML-KEM-768 + X25519、AES-256-GCM 与 Ed25519 + ML-DSA-65 混合密码套件）。
- 系统级密码自动填充（Android Autofill）：结合硬件密钥库保护，在应用与受验证网站中安全填充登录凭据。
- 端到端加密私密频道与经 ICP 公钥认证的加密邮件（支持原生 dMsg 邮件与 PQMail/1 加密外部邮件）。
- 限时加密文件分享，Plus 及以上方案支持创建文件收集链接供对方通过浏览器安全上传。
- 离线加密草稿、硬件 Keystore 解锁、本地加密备份与基于 connect.dmsg.net 的跨设备/浏览器安全配对。

开源独立版说明：
- 基于公开源码构建，不含 Google Play 服务、Firebase、广告或统计 SDK。
- 提醒与同步采用前台刷新与本地通知，不依赖 Firebase 推送。
- 生产环境结合开源 ICP canister 与 api.dmsg.net 闭源云端中继服务提供投递与同步。
""",
    "zh-TW": """dMsg 端密是由 ICPanda DAO 打造的後量子端到端加密私密工作台。

核心功能：
- 後量子加密保險庫：集中保管密碼、一次性驗證碼、金鑰、筆記、通訊錄與本地檔案（採用 X-Wing ML-KEM-768 + X25519、AES-256-GCM 與 Ed25519 + ML-DSA-65 混合密碼套件）。
- 系統級密碼自動填入（Android Autofill）：結合硬體金鑰庫保護，在應用程式與受驗證網站中安全填入登入憑證。
- 端到端加密私密頻道與經 ICP 公鑰認證的加密郵件（支援原生 dMsg 郵件與 PQMail/1 加密外部郵件）。
- 限時加密檔案分享，Plus 及以上方案支援建立檔案收集連結供對方透過瀏覽器安全上傳。
- 離線加密草稿、硬體 Keystore 解鎖、本地加密備份與透過 connect.dmsg.net 進行跨裝置/瀏覽器安全配對。

開源獨立版說明：
- 基於公開原始碼建置，不含 Google Play 服務、Firebase、廣告或分析 SDK。
- 提醒與同步採用前景重新整理與本地通知，不依賴 Firebase 推播。
- 正式環境結合開源 ICP canister 與 api.dmsg.net 閉源雲端中繼服務提供投遞與同步。
""",
}


def unescape_android_string(raw: str) -> str:
    text = raw.strip()
    if len(text) >= 2 and text[0] == '"' and text[-1] == '"':
        text = text[1:-1]
    return text.replace(r"\'", "'").replace(r'\"', '"').replace(r"\n", "\n")


def read_strings(values_dir: Path) -> dict[str, str]:
    root = ET.parse(values_dir / "strings.xml").getroot()
    out = {}
    for el in root.findall("string"):
        name = el.attrib.get("name")
        if name in ("app_name", "product_category", "product_summary", "access_workspace_intro"):
            out[name] = unescape_android_string(el.text or "")
    return out


def version_code(gradle: str) -> int:
    match = re.search(r"^\s*versionCode\s*=\s*(\d+)", gradle, re.M)
    if not match:
        raise SystemExit("Cannot find versionCode in app/build.gradle.kts")
    return int(match.group(1))


def verify_recipe_pins(
    template: str,
    settings_text: str,
    rust_toolchain_text: str,
    build_core_text: str,
    signing_json_text: str,
    cargo_lock_text: str,
    rustls_readme_text: str,
) -> None:
    if "maven(" in settings_text or "raw.githubusercontent.com" in settings_text:
        raise SystemExit(
            "settings.gradle.kts must only use Google/Maven Central/Gradle Plugin Portal; build third-party libraries from source."
        )
    if "scanignore:" in template:
        raise SystemExit("F-Droid recipe should not rely on scanignore.")
    rust_channel = tomllib.loads(rust_toolchain_text)["toolchain"]["channel"]
    if f"rustup toolchain install {rust_channel} " not in template or f"RUSTUP_TOOLCHAIN={rust_channel}" not in template:
        raise SystemExit(
            f"F-Droid recipe Rust toolchain does not match rust-toolchain.toml ({rust_channel})."
        )
    ndk_match = re.search(r'^NDK_VERSION\s*=\s*"([^"]+)"', build_core_text, re.M)
    if not ndk_match:
        raise SystemExit("Cannot find NDK_VERSION in scripts/android/build-core.py")
    ndk_version = ndk_match.group(1)
    if not re.search(rf"^\s*ndk:\s*{re.escape(ndk_version)}\s*$", template, re.M):
        raise SystemExit(
            f"F-Droid recipe NDK does not match scripts/android/build-core.py ({ndk_version})."
        )
    signing = json.loads(signing_json_text)
    if not re.search(rf"^AllowedAPKSigningKeys:\s*{re.escape(signing['sha256Hex'])}\s*$", template, re.M):
        raise SystemExit("F-Droid recipe AllowedAPKSigningKeys does not match scripts/android/direct-signing.json.")
    if not re.search(rf"^Binaries:\s*\S+/%v/{re.escape(signing['asset'])}\s*$", template, re.M):
        raise SystemExit("F-Droid recipe Binaries asset does not match scripts/android/direct-signing.json.")

    for crate in ("rustls-platform-verifier", "rustls-platform-verifier-android"):
        crate_match = re.search(rf'name = "{re.escape(crate)}"\s+version = "([^"]+)"', cargo_lock_text)
        if not crate_match:
            raise SystemExit(f"Cargo.lock is missing {crate}.")
        crate_ver = crate_match.group(1)
        if f"`{crate} {crate_ver}`" not in rustls_readme_text:
            raise SystemExit(
                f"rustls-platform-verifier/README.md does not match Cargo.lock ({crate} {crate_ver})."
            )


def verify_gradle_dependencies(verification_xml: str, lockfile_text: str) -> None:
    root = ET.fromstring(verification_xml)
    ns = {"v": "https://schema.gradle.org/dependency-verification"}
    aapt2_count = 0
    for comp in root.findall(".//v:component", ns):
        group = comp.attrib.get("group", "")
        name = comp.attrib.get("name", "")
        version = comp.attrib.get("version", "")
        artifacts = {art.attrib.get("name", ""): art for art in comp.findall("v:artifact", ns)}
        if group == "org.rustls":
            raise SystemExit(
                f"gradle/verification-metadata.xml should not pin prebuilt {group}:{name}:{version}; build :rustls-platform-verifier from source."
            )
        if group == "com.android.tools.build" and name == "aapt2":
            aapt2_count += 1
            for platform in ("osx", "linux"):
                expected_jar = f"aapt2-{version}-{platform}.jar"
                art = artifacts.get(expected_jar)
                sha = art.find("v:sha256", ns) if art is not None else None
                val = sha.attrib.get("value", "") if sha is not None else ""
                if not re.fullmatch(r"[0-9a-f]{64}", val):
                    raise SystemExit(
                        f"gradle/verification-metadata.xml is missing a valid sha256 for {expected_jar} "
                        f"({group}:{name}:{version})."
                    )
        for art_name in artifacts:
            if art_name.endswith("-osx.jar"):
                linux_name = art_name[:-len("-osx.jar")] + "-linux.jar"
                if linux_name not in artifacts:
                    raise SystemExit(
                        f"gradle/verification-metadata.xml lists {art_name} without {linux_name} "
                        f"({group}:{name}:{version})."
                    )
    if aapt2_count == 0:
        raise SystemExit("gradle/verification-metadata.xml is missing com.android.tools.build:aapt2 entries.")

    foss_configs = {"productionNoneReleaseCompileClasspath", "productionNoneReleaseRuntimeClasspath"}
    foss_count = 0
    for line in lockfile_text.splitlines():
        if not line or line.startswith("#") or "=" not in line:
            continue
        coord, configs_raw = line.split("=", 1)
        configs = set(configs_raw.split(","))
        if configs & foss_configs:
            foss_count += 1
            if coord.startswith(PROPRIETARY_MAVEN_PREFIXES):
                raise SystemExit(f"Proprietary dependency leaked into productionNoneRelease lockfile: {coord}")
    if foss_count == 0:
        raise SystemExit("app/gradle.lockfile has no productionNoneRelease classpath entries.")


def release_recipe(revision: str) -> str:
    # A recovery publish can build a newer main commit than the original tag.
    # Read the template and all pinned inputs from the exact APK source.
    def git_bytes(*args: str) -> bytes:
        return subprocess.check_output(["git", *args], cwd=ROOT)

    def git(*args: str) -> str:
        return git_bytes(*args).decode("utf-8")

    commit = git("rev-parse", "--verify", "--end-of-options", f"{revision}^{{commit}}").strip()
    gradle = git("show", f"{commit}:src/dmsg_android/app/build.gradle.kts")
    # A beta tag can have the same Android versionName as its stable release.
    version = tomllib.loads(git("show", f"{commit}:src/dmsg_cli/Cargo.toml"))["package"]["version"]
    if not re.fullmatch(r"(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)", version) or not re.search(
        rf'^\s*versionName\s*=\s*"{re.escape(version)}"', gradle, re.M
    ):
        raise SystemExit("Expected matching stable CLI and Android versions (X.Y.Z)")
    template = git("show", f"{commit}:{RECIPE.relative_to(ROOT).as_posix()}")
    verify_recipe_pins(
        template,
        git("show", f"{commit}:src/dmsg_android/settings.gradle.kts"),
        git("show", f"{commit}:rust-toolchain.toml"),
        git("show", f"{commit}:scripts/android/build-core.py"),
        git("show", f"{commit}:scripts/android/direct-signing.json"),
        git("show", f"{commit}:Cargo.lock"),
        git("show", f"{commit}:src/dmsg_android/rustls-platform-verifier/README.md"),
    )
    verify_gradle_dependencies(
        git("show", f"{commit}:src/dmsg_android/gradle/verification-metadata.xml"),
        git("show", f"{commit}:src/dmsg_android/app/gradle.lockfile"),
    )
    return template.format(version=version, code=version_code(gradle), commit=commit)


def desired_files() -> dict[Path, bytes]:
    files: dict[Path, bytes] = {}
    for res_name, fastlane_locale in LOCALE_MAP.items():
        strings = read_strings(RES_DIR / res_name)
        title = strings["app_name"].strip()
        short_desc = strings["product_category"].strip()
        if len(title) > 50:
            raise SystemExit(f"{fastlane_locale} title exceeds 50 chars: {len(title)}")
        if len(short_desc) > 80:
            raise SystemExit(f"{fastlane_locale} short_description exceeds 80 chars: {len(short_desc)}")
        if fastlane_locale in FULL_DESCRIPTIONS:
            full_desc = FULL_DESCRIPTIONS[fastlane_locale].strip()
        else:
            parts = [strings["product_summary"].strip(), strings["access_workspace_intro"].strip()]
            full_desc = "\n\n".join(p for p in parts if p)
        if len(full_desc) > 4000:
            raise SystemExit(f"{fastlane_locale} full_description exceeds 4000 chars: {len(full_desc)}")

        base = FASTLANE / fastlane_locale
        files[base / "title.txt"] = (title + "\n").encode("utf-8")
        files[base / "short_description.txt"] = (short_desc + "\n").encode("utf-8")
        files[base / "full_description.txt"] = (full_desc + "\n").encode("utf-8")

    files[FASTLANE / "en-US/images/icon.png"] = ICON_SOURCE.read_bytes()
    return files


def check_changelogs(code: int) -> list[str]:
    errors = []
    primary = FASTLANE / f"en-US/changelogs/{code}.txt"
    if not primary.is_file():
        errors.append(f"Missing Fastlane changelog for versionCode {code}: {primary.relative_to(ROOT)}")
    for path in sorted(FASTLANE.glob("*/changelogs/*.txt")):
        text = path.read_text(encoding="utf-8").strip()
        if not text:
            errors.append(f"Empty Fastlane changelog: {path.relative_to(ROOT)}")
        elif len(text) > 500:
            errors.append(f"Fastlane changelog exceeds 500 chars ({len(text)}): {path.relative_to(ROOT)}")
    return errors


def main() -> int:
    parser = argparse.ArgumentParser(description="Sync or check Fastlane metadata for F-Droid.")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--check", action="store_true", help="Verify generated metadata and changelogs without writing")
    mode.add_argument("--recipe", metavar="REV", help="Print the F-Droid recipe for the stable APK's build commit")
    args = parser.parse_args()

    if args.recipe is not None:
        try:
            sys.stdout.write(release_recipe(args.recipe))
        except subprocess.CalledProcessError:
            return 1
        return 0

    expected = desired_files()
    code = version_code((ANDROID / "app/build.gradle.kts").read_text())
    verify_recipe_pins(
        RECIPE.read_text(encoding="utf-8"),
        (ANDROID / "settings.gradle.kts").read_text(encoding="utf-8"),
        RUST_TOOLCHAIN.read_text(encoding="utf-8"),
        BUILD_CORE.read_text(encoding="utf-8"),
        DIRECT_SIGNING.read_text(encoding="utf-8"),
        CARGO_LOCK.read_text(encoding="utf-8"),
        RUSTLS_README.read_text(encoding="utf-8"),
    )
    verify_gradle_dependencies(
        VERIFICATION_METADATA.read_text(encoding="utf-8"),
        GRADLE_LOCKFILE.read_text(encoding="utf-8"),
    )
    if args.check:
        errors = []
        for path, content in sorted(expected.items()):
            if not path.is_file():
                errors.append(f"Missing {path.relative_to(ROOT)}")
            elif path.read_bytes() != content:
                errors.append(f"Out of sync {path.relative_to(ROOT)}")
        errors.extend(check_changelogs(code))
        if errors:
            for err in errors:
                print(err, file=sys.stderr)
            print("Run: python3 src/dmsg_android/tools/sync-fdroid-metadata.py", file=sys.stderr)
            return 1
        print(f"Verified Fastlane metadata for {len(LOCALE_MAP)} locales (versionCode {code}).")
        return 0

    for path, content in sorted(expected.items()):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(content)

    errors = check_changelogs(code)
    if errors:
        for err in errors:
            print(err, file=sys.stderr)
        return 1
    print(f"Synced Fastlane metadata for {len(LOCALE_MAP)} locales (versionCode {code}).")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

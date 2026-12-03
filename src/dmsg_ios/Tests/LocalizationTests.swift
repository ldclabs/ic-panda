import CoreText
import XCTest
@testable import dMsg

final class LocalizationTests: XCTestCase {
    private let languages = ["en", "zh-Hans", "zh-Hant", "fr", "es", "ru", "ar", "hi", "id", "pt-BR", "ja", "de", "ko", "it", "tr", "vi", "th", "fil", "ms", "bn", "ur", "pl", "nl"]

    func testNearbyVerificationCodeKeepsBothGroupsInOrderInArabic() {
        let prefix = "رمز التحقق "
        let code = NearbyShareModel.groupedSas("012345")
        let line = CTLineCreateWithAttributedString(NSAttributedString(string: prefix + code))
        let first = CTLineGetOffsetForStringIndex(line, prefix.utf16.count + 1, nil)
        let second = CTLineGetOffsetForStringIndex(line, prefix.utf16.count + 5, nil)
        XCTAssertLessThan(first, second)
    }

    func testVaultBackupAndImportLabelsResolveInEveryInterfaceLanguage() throws {
        let keys = ["Attachments", "Check status", "Choose a file", "Conflicts",
                    "Continue", "Managed by dMsg", "New items", "Select all"]
        for language in languages {
            let path = try XCTUnwrap(Bundle.main.path(forResource: language, ofType: "lproj"), language)
            let bundle = try XCTUnwrap(Bundle(path: path))
            for key in keys {
                let value = bundle.localizedString(forKey: key, value: "__missing__", table: nil)
                XCTAssertNotEqual(value, "__missing__", "\(language): \(key)")
                XCTAssertFalse(value.isEmpty, "\(language): \(key)")
                if language != "en" { XCTAssertNotEqual(value, key, "\(language): \(key)") }
            }
        }
    }

    func testPlanSelectionAndComparisonAreTranslatedInEveryInterfaceLanguage() throws {
        for language in languages where language != "en" {
            let path = try XCTUnwrap(Bundle.main.path(forResource: language, ofType: "lproj"))
            let bundle = try XCTUnwrap(Bundle(path: path))
            for key in ["Compare all plans", "Current plan", "For large backups and frequent collaboration.", "Subscribe to %@", "Upgrade to %@", "Change plan", "Active devices", "Active file request links", "Price unavailable", "Plan benefits could not be loaded. Try again.", "Every plan includes post-quantum end-to-end encryption, native encrypted email and automatic key rotation on device revocation."] {
                let value = bundle.localizedString(forKey: key, value: nil, table: nil)
                XCTAssertFalse(value.isEmpty, "\(language): \(key)")
                XCTAssertNotEqual(value, key, "\(language): \(key)")
            }
        }
    }

    func testBundleContainsEveryInterfaceLanguageAndOfflinePolicy() throws {
        for language in languages {
            XCTAssertTrue(Bundle.main.localizations.contains(language), language)
            let path = try XCTUnwrap(Bundle.main.path(forResource: language, ofType: "lproj"), language)
            let bundle = try XCTUnwrap(Bundle(path: path), language)
            let label = bundle.localizedString(forKey: "Language", value: nil, table: nil)
            XCTAssertFalse(label.isEmpty, language)
            if language != "en" { XCTAssertNotEqual(label, "Language", language) }
            for key in ["Welcome back.", "Unlock with system authentication", "Authorize this device", "Continue with a passkey", "Create a passkey", "Add a passkey login", "Sign out all devices", "Sign out this passkey’s devices and continue", "This passkey has too many signed-in devices. Sign out its devices to continue. Other passkeys and saved content are not affected.", "Existing login authorizations may remain valid for up to 12 hours. Your content devices stay authorized.", "Use an existing passkey", "Use a login already linked to the account you want to open.", "Each new passkey creates a separate login identity. To add one to your current account, use Add a passkey login in account security.", "This passkey is not registered with dMsg. Choose another passkey. If an earlier creation failed, remove that unused passkey from your password manager before creating a new one.", "Your password manager saved the passkey, but dMsg could not confirm registration. Try signing in with it before creating another passkey."] {
                let value = bundle.localizedString(forKey: key, value: nil, table: nil)
                if language != "en" { XCTAssertNotEqual(value, key, "\(language): \(key)") }
            }
            let policy = language == "zh-Hans" ? "zh" : language
            XCTAssertNotNil(Bundle.main.url(forResource: "privacy-" + policy, withExtension: "md"), language)
        }
        XCTAssertFalse(Bundle.main.localizations.contains("zh-TW"))
        XCTAssertFalse(Bundle.main.localizations.contains("zh-HK"))
    }

    func testSystemMatchesRegionalPreferencesAndTraditionalChinese() {
        let cases = [
            "zh-TW": "zh-Hant", "zh-HK": "zh-Hant", "zh-MO": "zh-Hant",
            "zh-Hant": "zh-Hant", "zh-CN": "zh-Hans", "zh-SG": "zh-Hans",
            "zh-Hans-HK": "zh-Hans", "zh-Hant-CN": "zh-Hant",
            "hi-IN": "hi", "id-ID": "id", "pt-BR": "pt-BR", "pt-PT": "pt-BR",
            "ja-JP": "ja", "de-AT": "de", "ko-KR": "ko", "it-IT": "it", "tr-TR": "tr",
            "vi-VN": "vi", "th-TH": "th", "fil-PH": "fil", "tl-PH": "fil",
            "ms-MY": "ms", "ms-BN": "ms", "bn-BD": "bn", "bn-IN": "bn",
            "ur-PK": "ur", "ur-IN": "ur", "pl-PL": "pl", "nl-NL": "nl", "nl-BE": "nl"
        ]
        for (preference, expected) in cases {
            XCTAssertEqual(Bundle.preferredLocalizations(from: languages, forPreferences: [preference]).first, expected, preference)
        }
        XCTAssertEqual(Bundle.preferredLocalizations(from: languages, forPreferences: ["sv-SE", "ja-JP", "en"]).first, "ja")
        XCTAssertEqual(Bundle.preferredLocalizations(from: languages, forPreferences: ["en", "zh-Hant"]).first, "en")
    }

    func testPluralResourcesFormatCountsWithNativeRules() throws {
        let cases: [(String, Int64, String)] = [
            ("en", 1, "1 download session"), ("en", 2, "2 download sessions"),
            ("ru", 2, "2 сеанса скачивания"), ("ru", 5, "5 сеансов скачивания"),
            ("ar", 0, "لا توجد جلسات تنزيل"), ("ar", 1, "جلسة تنزيل واحدة"),
            ("ar", 2, "جلستا تنزيل")
        ]
        for (language, count, expected) in cases {
            let path = try XCTUnwrap(Bundle.main.path(forResource: language, ofType: "lproj"))
            let bundle = try XCTUnwrap(Bundle(path: path))
            let format = bundle.localizedString(forKey: "%lld download sessions", value: nil, table: nil)
            XCTAssertEqual(String(format: format, locale: Locale(identifier: language), count), expected, language)
        }
        // Exercise the system's cardinal rules, including Polish 1/2/5/12/22
        // and languages whose nouns stay unchanged after a count.
        let expanded: [(String, Int64, String)] = [
            ("pl", 1, "sesja pobierania"), ("pl", 2, "sesje pobierania"),
            ("pl", 5, "sesji pobierania"), ("pl", 12, "sesji pobierania"),
            ("pl", 22, "sesje pobierania"),
            ("nl", 1, "downloadsessie"), ("nl", 2, "downloadsessies"),
            ("vi", 2, "phiên tải xuống"), ("th", 2, "รอบดาวน์โหลด"),
            ("fil", 4, "session ng pag-download"), ("fil", 7, "session ng pag-download"),
            ("ms", 2, "sesi muat turun"), ("bn", 0, "ডাউনলোড সেশন"),
            ("bn", 2, "ডাউনলোড সেশন"), ("ur", 1, "ڈاؤن لوڈ سیشن"),
            ("ur", 2, "ڈاؤن لوڈ سیشن")
        ]
        for (language, count, noun) in expanded {
            let path = try XCTUnwrap(Bundle.main.path(forResource: language, ofType: "lproj"))
            let bundle = try XCTUnwrap(Bundle(path: path))
            let locale = Locale(identifier: language)
            let format = bundle.localizedString(forKey: "%lld download sessions", value: nil, table: nil)
            let number = String(format: "%lld", locale: locale, count)
            XCTAssertEqual(String(format: format, locale: locale, count), "\(number) \(noun)", language)
        }
        let path = try XCTUnwrap(Bundle.main.path(forResource: "en", ofType: "lproj"))
        let bundle = try XCTUnwrap(Bundle(path: path))
        let format = bundle.localizedString(forKey: "%llu days", value: nil, table: nil)
        XCTAssertEqual(String(format: format, locale: Locale(identifier: "en"), UInt64(2)), "2 days")
    }
}

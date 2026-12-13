import XCTest
@preconcurrency import DMsgCore
@testable import dMsg

final class AccountSettingsTests: XCTestCase {
    func testApprovalSummariesUseOnlyTheReviewedTargetAndAction() throws {
        func summary(_ type: String, _ json: String) throws -> String? {
            approvalSummary(type: type, detail: try JSONDecoder().decode(DisplayValue.self, from: Data(json.utf8)))
        }
        let device = try XCTUnwrap(summary("device_pair", #"{"device_id":"test-new-device","role":"Member","capabilities":["VaultUnlock"]}"#))
        let backup = try XCTUnwrap(summary("vault_backup", #"{"items":7,"files":2,"omitted":1,"wallet":true,"plan":"opaque-test-plan"}"#))
        XCTAssertTrue(backup.contains(String(localized: "Items") + " · 7"))
        XCTAssertTrue(backup.contains(String(localized: "Attachments") + " · 2"))
        XCTAssertTrue(backup.contains(String(localized: "Omitted attachments") + " · 1"))
        XCTAssertTrue(backup.contains(String(localized: "Includes secrets saved in wallet items.")))
        XCTAssertFalse(backup.contains("opaque-test-plan"))
        XCTAssertTrue(device.contains("test-new-device")); XCTAssertTrue(device.contains(deviceRoleTitle("Member")))
        let share = try XCTUnwrap(summary("secret_share", #"{"title":"Test item","channel":{"channel_id":"studio","name":"Studio"},"password":false}"#))
        XCTAssertTrue(share.contains("Studio · studio")); XCTAssertTrue(share.contains("Test item"))
        let link = try XCTUnwrap(summary("secret_share", #"{"title":"Private link","channel":null,"password":true,"fields":[{"id":"credential","label":"","section":""}],"input":{"include_notes":false},"max_download_sessions":1,"expires_at":123456789}"#))
        XCTAssertTrue(link.contains(String(localized: "Anyone with the link and password")))
        XCTAssertTrue(link.contains(vaultFieldName("credential")))
        XCTAssertTrue(link.contains(String(localized: "Download sessions")))
        XCTAssertNil(try summary("secret_share", #"{"title":"Unknown destination","channel":{}}"#))
        let wallet = try XCTUnwrap(summary("wallet", #"{"action":"create","name":"Team","price_e8s":"250000000","ledger_fee_e8s":"10000"}"#))
        XCTAssertTrue(wallet.contains("2.5 ICP")); XCTAssertTrue(wallet.contains("0.0001 ICP"))
        let veto = try XCTUnwrap(summary("wallet", #"{"action":"decide","decision":"veto","wallet":"test-wallet","proposal":{"id":42}}"#))
        XCTAssertTrue(veto.contains(String(localized: "Veto proposal"))); XCTAssertTrue(veto.contains("42"))
        let collect = try XCTUnwrap(summary("wallet", #"{"action":"cosign","name":"Team","wallet":"test-wallet","collect_only":true,"proposal":{"id":42}}"#))
        let execute = try XCTUnwrap(summary("wallet", #"{"action":"cosign","name":"Team","wallet":"test-wallet","collect_only":false,"proposal":{"id":42}}"#))
        XCTAssertTrue(collect.contains(String(localized: "Cosign on this device")))
        XCTAssertTrue(collect.contains("test-wallet"))
        XCTAssertFalse(collect.contains(String(localized: "Execute with collected signatures")))
        XCTAssertTrue(execute.contains(String(localized: "Execute with collected signatures")))
        XCTAssertNil(try summary("wallet", #"{"action":"future","wallet":"demo"}"#))
        let grant = try XCTUnwrap(summary("grant", #"{"grantee":"demo-agent","capabilities":["files.read:root","new.type:id"],"days":7}"#))
        XCTAssertTrue(AgentPermissionName.describe("files.read:*").contains(String(localized: "All")))
        XCTAssertEqual(AgentPermissionName.describe("events.endpoint"), String(localized: "Manage event endpoints"))
        XCTAssertTrue(grant.contains("root")); XCTAssertTrue(grant.contains("new.type:id")); XCTAssertTrue(grant.contains("demo-agent"))
    }

    @MainActor
    func testPasskeyFailuresExplainRegistrationAndKeepOtherLoginErrors() {
        let model = SessionModel()
        let missing = MobileError.Failure(code: "NOT_FOUND")
        model.reportLoginFailure(missing, usingPasskey: true, operation: .login)
        XCTAssertEqual(model.error, String(localized: "This passkey is not registered with dMsg. Choose another passkey. If an earlier creation failed, remove that unused passkey from your password manager before creating a new one."))
        XCTAssertFalse(model.canResetPasskeySessions)
        model.reportLoginFailure(missing, usingPasskey: false, operation: .login)
        XCTAssertTrue(model.error?.hasSuffix("(NOT_FOUND)") == true)
        model.reportLoginFailure(MobileError.Failure(code: "EXECUTION_UNKNOWN"), usingPasskey: true, operation: .register, credentialCreated: true)
        XCTAssertEqual(model.error, String(localized: "Your password manager saved the passkey, but dMsg could not confirm registration. Try signing in with it before creating another passkey."))
        model.reportLoginFailure(MobileError.Failure(code: "UNAVAILABLE"), usingPasskey: true, operation: .register)
        XCTAssertNotEqual(model.error, String(localized: "Your password manager saved the passkey, but dMsg could not confirm registration. Try signing in with it before creating another passkey."))
        model.error = nil
        model.reportLoginFailure(CancellationError(), usingPasskey: true, operation: .register, credentialCreated: true)
        XCTAssertNil(model.error)
    }

    @MainActor
    func testOnlyPasskeySessionCapacityOffersSigningOutAllDevices() {
        let model = SessionModel()
        let full = MobileError.Failure(code: "SESSION_LIMIT_EXCEEDED")
        model.reportLoginFailure(full, usingPasskey: true, operation: .login)
        XCTAssertFalse(model.canResetPasskeySessions, "An unknown target must never fall back to the current account")
        model.reportLoginFailure(full, usingPasskey: true, operation: .login, credentialID: Data([22]))
        XCTAssertTrue(model.canResetPasskeySessions)
        XCTAssertEqual(model.passkeySessionLimitCredential, Data([22]))
        model.reportLoginFailure(MobileError.Failure(code: "NETWORK_UNAVAILABLE"), usingPasskey: true, operation: .resetSessions, credentialID: Data([22]))
        XCTAssertEqual(model.passkeySessionLimitCredential, Data([22]), "A failed reset retries only the same credential")
        model.reportLoginFailure(MobileError.Failure(code: "QUOTA_EXCEEDED"), usingPasskey: true, operation: .login)
        XCTAssertFalse(model.canResetPasskeySessions)
        XCTAssertNotNil(model.error)
        model.reportLoginFailure(full, usingPasskey: false, operation: .login)
        XCTAssertFalse(model.canResetPasskeySessions)
        model.reportLoginFailure(full, usingPasskey: true, operation: .register)
        XCTAssertFalse(model.canResetPasskeySessions)
        model.reportLoginFailure(full, usingPasskey: true, operation: .logoutAll)
        XCTAssertFalse(model.canResetPasskeySessions)
    }

    func testMoneyKeepsAllDigitsAndRejectsRoundingOverflowAndExponentNotation() {
        XCTAssertEqual(AtomicAmount.parse("9007199254740993.00000001", decimals: 8, separator: "."), "900719925474099300000001")
        XCTAssertEqual(AtomicAmount.display("900719925474099300000001", decimals: 8), "9007199254740993.00000001")
        XCTAssertEqual(AtomicAmount.parse("١٢٫٣٤", decimals: 2, separator: "٫"), "1234")
        XCTAssertEqual(AtomicAmount.parse("1,25", decimals: 8, separator: ","), "125000000")
        XCTAssertNil(AtomicAmount.parse("1.000000001", decimals: 8, separator: "."))
        XCTAssertNil(AtomicAmount.parse("1e8", decimals: 8))
        XCTAssertNil(AtomicAmount.parse("-1", decimals: 8))
        XCTAssertNil(AtomicAmount.parse("340282366920938463463374607431768211456", decimals: 0))
        XCTAssertEqual(AtomicAmount.parse("340282366920938463463374607431768211455", decimals: 0), "340282366920938463463374607431768211455")
    }

    func testPublicProfileRequiresNamedHttpsLinksAndEnforcesPublishedLimits() {
        var draft = ProfileDraft(name: "Name", about: "About", links: [PublicProfileLink(name: "Website", url: "https://example.com")])
        XCTAssertTrue(draft.valid)
        draft.links[0].url = "javascript:alert(1)"; XCTAssertFalse(draft.valid)
        draft.links[0].url = "https://example.com"; draft.links[0].name = " "; XCTAssertFalse(draft.valid)
        draft.links = []; draft.name = String(repeating: "界", count: 81); XCTAssertFalse(draft.valid)
        draft.name = ""; draft.about = String(repeating: "a", count: 2001); XCTAssertFalse(draft.valid)
    }

    func testDelegationFormRejectsWildcardsDuplicatesPathsAndOversizedScopes() {
        XCTAssertTrue(AgentAuthorityDraft(scopes: "message.read\nmessage.write", audiences: "https://example.com").valid)
        for scopes in ["*", "message. read", "read\nread", String(repeating: "x", count: 65)] {
            XCTAssertFalse(AgentAuthorityDraft(scopes: scopes, audiences: "https://example.com").valid)
        }
        for origin in ["http://example.com", "https://example.com/private", "https://example.com?token=1"] {
            XCTAssertFalse(AgentAuthorityDraft(scopes: "read", audiences: origin).valid)
        }
    }

    func testProfileDraftRetainsExpectedVersionAndOnlyEncodesPublicLinkFields() throws {
        let draft = ProfileDraft(name: "Draft", links: [PublicProfileLink(name: "Website", url: "https://example.com")])
        let record = ProfileDraftRecord(value: draft, expectedVersion: 17)
        let restored = try JSONDecoder().decode(ProfileDraftRecord.self, from: JSONEncoder().encode(record))
        XCTAssertEqual(restored.expectedVersion, 17)
        XCTAssertEqual(restored.value, draft)
        let wire = try XCTUnwrap(JSONSerialization.jsonObject(with: JSONEncoder().encode(draft.links[0])) as? [String: Any])
        XCTAssertEqual(Set(wire.keys), ["name", "url", "rel"])
    }

    func testRecoveryStateDecodesCoreDeadlinesWhileLocked() throws {
        let decoder = JSONDecoder(); decoder.keyDecodingStrategy = .convertFromSnakeCase
        let value = #"{"enabled":true,"ready":false,"member":false,"recovery_delay_ms":259200000,"pending":{"op_id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","execute_after":1800000000000,"expires_at":1800100000000,"this_device":true}}"#
        let state = try decoder.decode(RecoveryView.RecoveryState.self, from: Data(value.utf8))
        XCTAssertEqual(state.recoveryDelayMs, 259200000)
        XCTAssertEqual(state.pending?.executeAfter, 1800000000000)
        XCTAssertEqual(state.pending?.thisDevice, true)
        XCTAssertFalse(state.canComplete(at: Date(timeIntervalSince1970: 1_799_000_000)))
    }

    @MainActor func testApprovalReceiptsReuseARequestUntilItEndsLikeTheDesktop() async throws {
        let receipts = ApprovalReceipts()
        var created = 0
        func make() -> ApprovalView {
            created += 1
            return ApprovalView(id: "request-\(created)", digest: "digest", type: "account", state: "awaiting_user", source: "gui",
                                risk: "high", expiresAt: 0, mobileSupported: true, updatedAt: nil)
        }
        let first = try await receipts.request("recovery.cancel", generation: 1) { make() }
        // Asking again shows the same request instead of creating another.
        let again = try await receipts.request("recovery.cancel", generation: 1) { make() }
        XCTAssertEqual(again.id, first.id); XCTAssertEqual(created, 1)
        _ = try await receipts.request("hardware.policy", generation: 1) { make() }
        XCTAssertEqual(created, 2)
        // Waiting, running and unreadable requests stay kept.
        for state: String? in ["awaiting_user", "executing", "unknown", nil] {
            await receipts.settle(generation: 1) { _ in state }
            XCTAssertEqual(receipts["recovery.cancel"]?.id, first.id)
        }
        // A final state clears only that request's receipt.
        await receipts.settle(generation: 1) { $0 == first.id ? "rejected" : "awaiting_user" }
        XCTAssertNil(receipts["recovery.cancel"]); XCTAssertNotNil(receipts["hardware.policy"])
        // Locking or switching accounts starts empty.
        await receipts.settle(generation: 2) { _ in "awaiting_user" }
        XCTAssertNil(receipts["hardware.policy"])
        for state in ApprovalReceipts.finalStates {
            _ = try await receipts.request("device.revoke", generation: 2) { make() }
            await receipts.settle(generation: 2) { _ in state }
            XCTAssertNil(receipts["device.revoke"], state)
        }
        // A failed creation keeps nothing.
        struct Failure: Error {}
        do { _ = try await receipts.request("pair.token", generation: 2) { throw Failure() }; XCTFail("creation should fail") } catch {}
        XCTAssertNil(receipts["pair.token"])
    }

    func testRecoveryDeadlinesAllowAReplacementAfterExpiryAndCompletionOnlyInItsWindow() {
        let waiting = Date(timeIntervalSince1970: 1000)
        let ready = Date(timeIntervalSince1970: 1100)
        let expired = Date(timeIntervalSince1970: 1200)
        // The core can retain an expired pending record and its ready flag.
        let state = RecoveryView.RecoveryState(enabled: true, ready: true, member: false,
            pending: .init(opId: String(repeating: "a", count: 64), executeAfter: 1_100_000, expiresAt: 1_200_000, thisDevice: true))
        XCTAssertFalse(state.canRequest(at: waiting))
        XCTAssertFalse(state.canComplete(at: waiting))
        XCTAssertFalse(state.canRequest(at: ready))
        XCTAssertTrue(state.canComplete(at: ready))
        XCTAssertTrue(state.canRequest(at: expired))
        XCTAssertFalse(state.canComplete(at: expired))
        let other = RecoveryView.RecoveryState(enabled: true, ready: false, member: false,
            pending: .init(opId: String(repeating: "a", count: 64), executeAfter: 1_100_000, expiresAt: 1_200_000, thisDevice: false))
        XCTAssertFalse(other.canComplete(at: ready))
        XCTAssertFalse(other.canRequest(at: ready))
        XCTAssertTrue(other.canRequest(at: expired))
        let takenOver = RecoveryView.RecoveryState(enabled: true, ready: false, member: true)
        XCTAssertTrue(takenOver.canComplete(at: expired))
        XCTAssertFalse(takenOver.canRequest(at: expired))
        let disabled = RecoveryView.RecoveryState(enabled: false, ready: true, member: false, pending: state.pending)
        XCTAssertFalse(disabled.canRequest(at: expired))
        XCTAssertFalse(disabled.canComplete(at: ready))
    }

    #if DEBUG
    @MainActor func testAccountNamesFillOlderAccountsPreserveOwnProfileAndIgnoreLateReads() async {
        let current = "040g2081040g2081040g", other = "040g2082040g2082040g"
        let model = SessionModel()
        model.installFixtures(SessionSnapshot(generation: 1, sequence: 1, state: "unlocked", account: current, deviceId: "device", pendingSync: 0, conflicts: 0, approvalsWaiting: 0, fastUnlock: false, loginExpiresAtMs: nil, loginRenewable: false, passkeyAvailable: false, setupPending: false, lastSyncAtMs: nil, syncError: nil), items: [])
        let epoch = model.epoch
        model.rememberIdentity(name: "New profile name", avatar: nil)
        model.rememberAccountNames([current: "Older public name", other: "  Personal  "], epoch: epoch)
        XCTAssertEqual(model.accountIdentities[current]?.name, "New profile name")
        XCTAssertEqual(model.accountIdentities[other]?.name, "Personal")
        model.rememberAccountNames([other: "Renamed"], epoch: epoch)
        XCTAssertEqual(model.accountIdentities[other]?.name, "Renamed")
        model.rememberAccountNames([other: nil], epoch: epoch)
        XCTAssertNil(model.accountIdentities[other]?.name)
        await model.lock()
        model.rememberAccountNames([other: "Late result"], epoch: epoch)
        XCTAssertNil(model.accountIdentities[other]?.name)
    }

    @MainActor func testSettingsDraftsSurviveBackgroundButClearOnLockAndIgnoreOldViewWrites() async {
        let model = SessionModel()
        model.installFixtures(SessionSnapshot(generation: 1, sequence: 1, state: "unlocked", account: "040g2081040g2081040g", deviceId: "device", pendingSync: 0, conflicts: 0, approvalsWaiting: 0, fastUnlock: false, loginExpiresAtMs: nil, loginRenewable: false, passkeyAvailable: false, setupPending: false, lastSyncAtMs: nil, syncError: nil), items: [])
        let epoch = model.epoch, generation = model.viewGeneration
        model.keepFormDraft("profile", value: ProfileDraft(name: "Draft"), generation: generation)
        XCTAssertNotNil(model.formDraft("profile", as: ProfileDraft.self))
        model.background()
        XCTAssertNotEqual(model.epoch, epoch)
        XCTAssertEqual(model.viewGeneration, generation)
        XCTAssertEqual(model.formDraft("profile", as: ProfileDraft.self)?.name, "Draft")
        model.keepFormDraft("profile", value: ProfileDraft(name: "Continued draft"), generation: generation)
        XCTAssertEqual(model.formDraft("profile", as: ProfileDraft.self)?.name, "Continued draft")
        await model.lock()
        XCTAssertNil(model.formDraft("profile", as: ProfileDraft.self))
        model.keepFormDraft("profile", value: ProfileDraft(name: "Late result"), generation: generation)
        XCTAssertNil(model.formDraft("profile", as: ProfileDraft.self))
    }
    #endif

    func testIncompleteUsageIsNotPresentedAsZeroAndRemainingCannotUnderflow() throws {
        let decoder = JSONDecoder(); decoder.keyDecodingStrategy = .convertFromSnakeCase
        let result = try decoder.decode(SubscriptionView.Usage.self, from: Data(#"{"cloud":null,"execution":null,"cloud_error":"UNAVAILABLE","execution_error":"AUTH_REQUIRED"}"#.utf8))
        XCTAssertNil(result.cloud); XCTAssertNil(result.execution)
        let cold = SubscriptionView.Usage(cloud: nil, execution: nil, cloudError: "CACHE_MISSING", executionError: "CACHE_MISSING")
        XCTAssertFalse(cold.hasContent)
        XCTAssertFalse(cold.otherFailure)
        XCTAssertTrue(result.otherFailure)
        let full = SubscriptionView.Usage.Cloud(committed: 100, reserved: 50, storageLimit: 120, activeChannels: nil, channelLimit: nil)
        XCTAssertEqual(full.remaining, 0)
    }

    func testInboxRejectsDuplicatesAndInvalidAccountRows() {
        let account = "040g2081040g2081040g"
        XCTAssertTrue(InboxSettingsView.Change(mode: "contacts", allow: [account]).valid)
        XCTAssertFalse(InboxSettingsView.Change(mode: "contacts", allow: [account, account]).valid)
        XCTAssertFalse(InboxSettingsView.Change(mode: "contacts", allow: [""]).valid)
    }
}

extension AccountSettingsTests {
    func testApprovalPermissionsUseTheDeviceSettingsVocabulary() {
        for capability in ["ContentSign", "VaultUnlock", "RootManage", "FormalApprove"] {
            XCTAssertEqual(approvalFieldValue(capability, key: "capabilities"), deviceCapabilityTitle(capability))
        }
        XCTAssertEqual(approvalFieldValue("administrator", key: "role"), deviceRoleTitle("administrator"))
        XCTAssertEqual(approvalFieldValue("OriginalValue", key: "recipient"), "OriginalValue")
    }
}

extension SystemExportsTests {
    func testSnapshotStatusKeepsLegacyHeadersReadableAndReportsNewMetadata() throws {
        let legacy = Data(#"{"id":"794D36D7-3244-42F2-BE9F-203F27AC23DA","purpose":"credentials","accountHash":"one","expires":1}"#.utf8)
        let old = try JSONDecoder().decode(ExportHeader.self, from: legacy)
        XCTAssertNil(old.createdAt); XCTAssertNil(old.count)
        let directory = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: directory) }
        let store = try SystemExports(.credentials, root: directory, keyGroup: "test")
        let prepared = try store.prepareCredentials([CredentialInput(title: "One", username: "user", password: "secret", origin: "https://example.com")], account: "one", expires: UInt64(Date.now.timeIntervalSince1970 * 1000) + 60_000)
        XCTAssertEqual(prepared.header.count, 1)
        XCTAssertNotNil(prepared.header.createdAt)
        XCTAssertLessThan(prepared.header.createdAt!, prepared.header.expires)
        store.discard(prepared)
    }
}

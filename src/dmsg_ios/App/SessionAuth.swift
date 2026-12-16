import Foundation
import Security
import Observation
import SwiftUI
import AuthenticationServices
import FileProvider
@preconcurrency import DMsgCore

extension SessionModel {
    @discardableResult
    func loadBlockedAccounts() async -> Bool {
        if uiTesting { return true }
        let current = epoch
        do {
            guard let values = try await engine?.blockedAccounts(), current == epoch else { return false }
            blockedAccounts = Set(values)
            blockedAccountsEpoch = current
            return true
        } catch { return false }
    }

    @discardableResult
    func blockAccount(_ account: String, blocked: Bool) async -> Bool {
        let current = epoch
        do {
            guard let engine else { return false }
            let accounts = try await engine.setBlockedAccountLocal(account: account, blocked: blocked)
            guard current == epoch else { return false }
            blockedAccounts = Set(accounts)
            await loadChannels()
            await loadEmailCounts()
            await notifications.refresh(self)
            let synced: [String] = try decode(try await engine.syncBlockedAccounts())
            guard current == epoch else { return false }
            if Set(synced) != blockedAccounts {
                blockedAccounts = Set(synced)
                await loadChannels()
                await loadEmailCounts()
                await notifications.refresh(self)
            }
            return true
        } catch { if current == epoch { report(error) }; return false }
    }

    func invalidateSystemExports() {
        autoFillGeneration &+= 1
        autoFillTask?.cancel(); autoFillHeader = nil; autoFillIssue = nil
        let pending = autoFillTask
        for purpose in [ExportPurpose.credentials, .files] {
            do { try SystemExports(purpose).invalidate() } catch { report(error) }
        }
        let previous = integrationReset
        integrationReset = Task {
            await previous?.value
            await pending?.value
            try? await ASCredentialIdentityStore.shared.removeAllCredentialIdentities()
            let domain = NSFileProviderDomain(identifier: NSFileProviderDomainIdentifier("net.dmsg.ios.exports"), displayName: "dMsg")
            try? await NSFileProviderManager.remove(domain)
        }
    }

    /// Serializes catalog and system-index updates across foreground and vault changes.
    @discardableResult
    func refreshAutoFill(force: Bool = false) -> Task<Void, Never> {
        let previous = autoFillTask
        let reset = integrationReset
        let current = epoch
        let generation = autoFillGeneration
        let task = Task {
            await previous?.value
            await reset?.value
            guard current == epoch, generation == autoFillGeneration, !Task.isCancelled,
                  unlocked, !concealed, let account = session?.account, let engine else { return }
            var stage = String(localized: "System integrations")
            do {
                let store = try SystemExports(.credentials)
                var old: ExportHeader?
                do { old = try store.header(checkExpiry: false) }
                catch ExportAccessError.notConfigured { old = nil }
                if let header = old, header.accountHash != IncomingShares.accountHash(account) {
                    try store.invalidate()
                    old = nil
                }
                let enabled = await ASCredentialIdentityStore.shared.state().isEnabled
                if !enabled { files?.setAutoFillIndexedSnapshot(nil) }
                let indexed = files?.autoFillIndexedSnapshot()
                let known = force || (enabled && indexed != old?.id) ? "" : old?.digest ?? ""
                struct Policy: Decodable { let biometryOnly: Bool }
                stage = String(localized: "Vault")
                let policy: Policy = try decode(try await engine.systemExportPolicy())
                let catalog: AutoFillRefresh = try decode(try await engine.autofillCatalog(knownDigest: known, requiresBiometry: policy.biometryOnly))
                guard current == epoch, generation == autoFillGeneration, !Task.isCancelled, unlocked, !concealed else { return }
                guard catalog.changed else { autoFillHeader = old; autoFillIssue = nil; return }
                let header: ExportHeader
                if !force, let old, old.digest == catalog.digest {
                    header = old
                } else {
                    if let previous = old, previous.digest != catalog.digest {
                        try store.withdrawCredentials(ifCurrent: previous)
                        autoFillHeader = nil
                        old = nil
                    }
                    stage = String(localized: "Encrypting on this device…")
                    let prepared = try await Task.detached {
                        let inputs = catalog.entries.map { CredentialInput(title: $0.title, username: $0.username, password: $0.password, origin: AutoFillEntry.origin($0.url), itemID: $0.id, searchKeys: $0.searchKeys) }
                        return try store.prepareCredentials(inputs, account: account, digest: catalog.digest)
                    }.value
                    guard current == epoch, generation == autoFillGeneration, !Task.isCancelled, unlocked, !concealed,
                          (try? store.header(checkExpiry: false).id) == old?.id else { store.discard(prepared); return }
                    try store.publish(prepared, biometryOnly: catalog.biometryOnly)
                    header = prepared.header
                }
                autoFillHeader = header
                if enabled, indexed != header.id {
                    stage = String(localized: "System permission")
                    // Only remembered accounts are advertised to the system. Remove
                    // suggestions from old selections, deleted items and renamed users.
                    let names = Dictionary(uniqueKeysWithValues: catalog.entries.map { (header.accountHash + ":" + $0.id, $0.username) })
                    let saved = await ASCredentialIdentityStore.shared.credentialIdentities()
                    let stale = saved.compactMap { $0 as? ASPasswordCredentialIdentity }.filter { id in
                        guard let reference = id.recordIdentifier else { return true }
                        return names[reference] != id.user
                    }
                    if !stale.isEmpty { try await ASCredentialIdentityStore.shared.removeCredentialIdentities(stale) }
                    files?.setAutoFillIndexedSnapshot(header.id)
                }
                autoFillIssue = nil
            } catch {
                guard current == epoch, generation == autoFillGeneration, !Task.isCancelled, !(error is CancellationError) else { return }
                let reason = error as NSError
                autoFillIssue = String(localized: "Could not update Password AutoFill.") + "\n\(stage) (\(reason.domain) \(reason.code))"
            }
        }
        autoFillTask = task
        return task
    }

    func dismissBackupHint() {
        guard let account = session?.account, backupHintDismissed.insert(account).inserted else { return }
        if let files { try? writePreferences(at: files.root) }
    }

    func removeLocalAccount() async {
        guard let account = session?.account, let engine, let files else { return }
        await cancelBackgroundForAccount(account)
        invalidateSystemExports()
        clearContent(clearClipboard: true)
        do {
            _ = try await engine.removeLocalAccount(account: account)
            try push.forget(account)
            if let incoming = try? IncomingShares() {
                for entry in try incoming.list() where entry.accountHash == IncomingShares.accountHash(account) { try incoming.remove(entry) }
            }
            nearbyDiscoveryAccounts.remove(account)
            try? files.setVaultBackupReceipt(nil, account: account)
            manualSyncAccounts.remove(account); syncIntroduced.remove(account); notificationSetupDismissed.remove(account); backupHintDismissed.remove(account)
            accountIdentities.removeValue(forKey: account)
            deviceLabels = deviceLabels.filter { !$0.key.hasPrefix(account + "/") }
            try writePreferences(at: files.root)
            let staging = files.staging.appending(path: account)
            if FileManager.default.fileExists(atPath: staging.path) { try FileManager.default.removeItem(at: staging) }
            try AppAttestation.removeRecords(root: files.root, account: account)
            clearContent(clearClipboard: true); await updateSession()
        } catch { report(error) }
    }

    @discardableResult
    func login(usingInternetIdentity: Bool = false, passkeyOperation: PasskeyOperation = .login, credentialID: Data? = nil) async -> Bool {
        guard let engine, !busy else { return false }
        let resetting = passkeyOperation == .resetSessions
        let credential = resetting ? passkeySessionLimitCredential : credentialID
        guard !resetting || credential != nil else { return false }
        automaticUnlock.suppress()
        let operation = beginBusyOperation()
        error = nil
        if !resetting { passkeySessionLimitCredential = nil }
        activity()
        authenticationGeneration &+= 1
        let current = authenticationGeneration
        var credentialCreated = false
        var selectedCredential = credential
        let usePasskey = !usingInternetIdentity && (passkeyOperation != .login || session?.passkeyAvailable == true)
        defer { finishBusyOperation(operation) }
        do {
            let state: SessionSnapshot
            if usePasskey {
                let start = try await engine.beginPasskey(operation: passkeyOperation, credentialId: credential)
                let response = try await passkeyLogin.authenticate(start)
                selectedCredential = resetting ? credential : response.credentialId
                credentialCreated = passkeyOperation == .register
                await waitUntilActive()
                guard current == authenticationGeneration else { return false }
                _ = try await engine.resume(expectedGeneration: engine.controlGeneration())
                state = try await engine.completePasskey(state: start.state, response: response)
            } else {
                let start = try await engine.beginLogin()
                guard let url = URL(string: start.url) else { throw CocoaError(.coderInvalidValue) }
                let callback = try await webLogin.authenticate(url: url)
                await waitUntilActive()
                guard current == authenticationGeneration else { return false }
                _ = try await engine.resume(expectedGeneration: engine.controlGeneration())
                state = try await engine.completeLogin(callback: callback.absoluteString)
            }
            guard current == authenticationGeneration else { return false }
            try adopt(state)
            if resetting {
                passkeySessionLimitCredential = nil
                finishBusyOperation(operation)
                return await login(passkeyOperation: .login, credentialID: credential)
            }
            signingIntoAnotherAccount = false; uncoverIfActive()
            if unlocked { await refresh(); requestEmailSync() }
            return true
        } catch {
            guard current == authenticationGeneration else { return false }
            engine.cancelLogin(); await updateSession()
            reportLoginFailure(error, usingPasskey: usePasskey, operation: passkeyOperation, credentialCreated: credentialCreated, credentialID: selectedCredential)
            return false
        }
    }

    func reportLoginFailure(_ failure: Error, usingPasskey: Bool, operation: PasskeyOperation, credentialCreated: Bool = false, credentialID: Data? = nil) {
        if failure is CancellationError || Task.isCancelled { return }
        if let failure = failure as? MobileError, case .Failure(let code) = failure, code == "CANCELLED" || code == "LOCKED" { return }
        report(failure)
        passkeySessionLimitCredential = operation == .resetSessions ? credentialID : nil
        if let failure = failure as? MobileError, case .Failure(let code) = failure {
            if usingPasskey && operation == .login && code == "SESSION_LIMIT_EXCEEDED" {
                passkeySessionLimitCredential = credentialID
                self.error = String(localized: "This passkey has too many signed-in devices. Sign out its devices to continue. Other passkeys and saved content are not affected.")
            }
            if code == "QUOTA_EXCEEDED" {
                self.error = String(localized: "The operation could not be completed. Please try again.")
            }
            if usingPasskey && operation == .login && code == "NOT_FOUND" {
                self.error = String(localized: "This passkey is not registered with dMsg. Choose another passkey. If an earlier creation failed, remove that unused passkey from your password manager before creating a new one.")
            }
        }
        if usingPasskey && operation == .register && credentialCreated {
            self.error = String(localized: "Your password manager saved the passkey, but dMsg could not confirm registration. Try signing in with it before creating another passkey.")
        }
    }

    func waitUntilActive() async {
        guard UIApplication.shared.applicationState != .active else { return }
        for await _ in NotificationCenter.default.notifications(named: UIApplication.didBecomeActiveNotification) {
            if Task.isCancelled || UIApplication.shared.applicationState == .active { return }
        }
    }

    func fastUnlock() async {
        #if DEBUG
        if storePreview { await unlockStorePreview(); return }
        #endif
        guard canUnlockWorkspace, let engine, !busy else { return }
        automaticUnlock.suppress()
        let operation = beginBusyOperation(.unlocking)
        error = nil
        activity()
        let current = epoch
        defer { finishBusyOperation(operation) }
        do {
            let state: SessionSnapshot
            if session?.fastUnlock == true { state = try await engine.unlockFast() }
            else { state = try await engine.refreshAccount() }
            guard current == epoch else { return }
            try adopt(state); await refresh(); requestEmailSync()
        } catch { if current == epoch { await updateSession(); report(error) } }
    }

    func openLocalAccount() async {
        guard !busy else { return }
        if unlocked { await lock() }
        guard !busy, let engine else { return }
        automaticUnlock.suppress()
        let operation = beginBusyOperation(.unlocking), current = epoch
        defer { finishBusyOperation(operation) }
        do {
            await BackgroundTransfers.shared.pause()
            let accounts: [AccountsView.LocalAccount] = try decode(try await engine.accounts())
            guard current == epoch else { return }
            let state: SessionSnapshot
            if let saved = accounts.first(where: { $0.accountKind == "local" }) {
                state = try await engine.switchAccount(account: saved.id)
            } else {
                state = try await engine.createLocalAccount()
            }
            signingIntoAnotherAccount = false
            try adopt(state)
            selectedTab = .vault
            await refresh()
        } catch { if current == epoch { await updateSession(); report(error) } }
    }

    func leaveLocalAccount() async {
        guard localAccount else { return }
        await lock()
        do { _ = try await self.engine?.logout(); await updateSession(); signingIntoAnotherAccount = true }
        catch { report(error) }
    }

    func initializeAccount() async {
        guard !busy, engine != nil || uiTesting else { return }
        automaticUnlock.suppress()
        let operation = beginBusyOperation(.initializingAccount), current = epoch
        error = nil
        activity()
        // Auto-Lock would send the app to the background and suspend the core
        // before a slow network lets setup finish.
        let idleLease = IdleTimerLease.acquire()
        defer { idleLease.release(); finishBusyOperation(operation) }
        do {
            let state = try await initializeAccountState()
            guard current == epoch, !Task.isCancelled else { return }
            try adopt(state)
            if unlocked { await refresh() }
        } catch {
            guard current == epoch, !Task.isCancelled else { return }
            // The core has exhausted its setup retries. Even a failed transition
            // fences the old handle, so adopt the current one for a later tap.
            _ = await updateSession()
            guard current == epoch, !Task.isCancelled else { return }
            if case MobileError.Failure(let code) = error,
               ["UNAVAILABLE", "NETWORK_UNAVAILABLE", "EXECUTION_UNKNOWN", "POLICY_STALE"].contains(code) {
                self.error = String(localized: "Account setup is not confirmed yet. Check your connection and try again to continue the saved setup.")
            } else { report(error) }
        }
    }

    func initializeAccountState() async throws -> SessionSnapshot {
        #if DEBUG
        if uiTesting { return try await initializeAccountFixture() }
        #endif
        guard let engine else { throw MobileError.Failure(code: "LOCKED") }
        return try await engine.initializeAccount()
    }

    func unlockAutomaticallyIfNeeded() async {
        guard isForeground, !concealed, engine != nil, !showingJoinAccount, !signingIntoAnotherAccount,
              UIApplication.shared.applicationState == .active,
              UIApplication.shared.isProtectedDataAvailable,
              automaticUnlock.consume(locked: session?.state == "locked" && session?.setupPending != true,
                                      fastUnlock: session?.fastUnlock == true, busy: busy) else { return }
        await fastUnlock()
    }

    func setFastUnlock(enabled: Bool) async {
        guard let engine, unlocked, !busy else { return }
        let operation = beginBusyOperation(), current = epoch
        activity()
        defer { finishBusyOperation(operation) }
        do {
            let state = try await engine.setFastUnlock(enabled: enabled)
            guard current == epoch else { return }; try adopt(state)
        } catch { if current == epoch { await updateSession(); report(error) } }
    }
}

import Foundation
import Security
import Observation
import SwiftUI
import AuthenticationServices
import FileProvider
@preconcurrency import DMsgCore

extension SessionModel {
    /// The engine decides when a pass is due and says what moved; this keeps
    /// the views current. It belongs to the account session, so navigation
    /// never cancels it.
    func watchContentSync() async {
        guard let engine, let account = session?.account else {
            // Fixtures have no engine; only the status's deadline moves.
            while !Task.isCancelled {
                syncClock = .now
                do { try await Task.sleep(for: .seconds(2)) } catch { return }
            }
            return
        }
        let automatic = automaticSyncEnabled
        if unlockRetryDue {
            unlockRetryDue = false
            if automatic { _ = try? await engine.retrySyncEarly(network: false) }
        }
        if automatic {
            // Due times passed while the app was away; what waits goes now.
            let current = epoch
            Task {
                guard current == epoch, unlocked, !concealed else { return }
                requestMailWork()
                await recoverMessages()
            }
        }
        if automatic && !syncIntroduced.contains(account) {
            // Said once per account, where it first syncs by itself.
            syncIntroduced.insert(account)
            notice = String(localized: "Your vault syncs automatically while dMsg is open.")
            if let files {
                do { try writePreferences(at: files.root) }
                catch { report(error) }
            }
        }
        let (events, continuation) = AsyncStream.makeStream(of: ContentSyncBridge.Event.self)
        let bridge = ContentSyncBridge(continuation)
        let driver = Task { [weak self] in
            // A foreground that is still resuming refuses the first attempt.
            while !Task.isCancelled {
                await self?.runAutomaticSync { try await engine.runContentSync(automatic: automatic, observer: bridge, operation: $0) }
                try? await Task.sleep(for: .seconds(2))
            }
            continuation.finish()
        }
        defer { driver.cancel() }
        let current = epoch
        for await event in events {
            guard current == epoch else { return }
            // Covered views stay as they are; coming back reads the status again.
            if concealed { continue }
            switch event {
            case .status(let status):
                await adoptSyncStatus(status)
            case let .passed(changed, error):
                if let error, error == "DEVICE_NOT_APPROVED" { report(MobileError.Failure(code: error)) }
                if changed { contentRevision &+= 1; await refresh() }
                await readSession()
            }
        }
    }

    /// The pass belongs to the account session, so navigation never cancels it.
    func runAutomaticSync(_ work: @MainActor (OperationToken) async throws -> Void) async {
        guard !automaticPassRunning else { return }
        automaticPassRunning = true
        let operation = OperationToken(), current = epoch
        automaticOperation = operation
        defer { automaticOperation = nil; automaticPassRunning = false }
        do {
            try await withTaskCancellationHandler { try await work(operation) }
                onCancel: { operation.cancel() }
        } catch {
            if current == epoch, let failure = error as? MobileError, case .Failure(let code) = failure,
               code == "DEVICE_NOT_APPROVED" { report(error) }
        }
    }

    func stopAutomaticSync(_ reason: ContentSyncEvent) {
        automaticOperation?.cancel()
        mailDue.cancel()
        messagesDue.cancel()
        ContentSyncLog.record(reason)
    }

    func watchNetwork() async {
        var online = true
        for await satisfied in NetworkPath.updates() {
            if satisfied && !online { await networkReturned() }
            online = satisfied
        }
    }

    /// Polling is a backstop while hints arrive: five times as long, at least five minutes.
    /// Polling is the first thing to give up when the device is short of power or running hot.
    func pollSeconds(_ alone: Int) -> Int {
        let seconds = hintsConnected ? max(alone * 5, 300) : alone
        let device = ProcessInfo.processInfo
        return device.isLowPowerModeEnabled || device.thermalState == .serious || device.thermalState == .critical ? seconds * 3 : seconds
    }

    /// Going back and forth between tabs shows what is there; a recent look need not be repeated.
    func refreshSelectedTab() async {
        if let at = tabRefreshedAt[selectedTab], Date.now.timeIntervalSince(at) < 30 { return }
        tabRefreshedAt[selectedTab] = .now
        await refresh()
    }

    /// A waiting retry starts now; the automatic pass picks it up.
    func networkReturned(redial: Bool = true) async {
        guard cloudAccount else { return }
        guard let engine, unlocked, !concealed else { return }
        async let receipts: Void = purchases.networkReturned(self)
        if redial { engine.reconnectHints() }
        if automaticSyncEnabled {
            let current = epoch
            _ = try? await engine.retrySyncEarly(network: true)
            guard current == epoch, unlocked, !concealed else { return }
            engine.requestContentSync()
            if redial { requestEmailSync() } else { requestMailWork() }
            await recoverMessages()
        }
        await receipts
    }

    func updateSyncStatus() async {
        guard unlocked, !concealed else { return }
        // The deadline must expire even when an otherwise equal status snapshot
        // does not notify Observation, including with automatic sync disabled.
        syncClock = .now
        guard let engine else { return }
        let current = epoch
        do {
            let status = try await engine.contentSyncStatus()
            guard current == epoch, !Task.isCancelled else { return }
            await adoptSyncStatus(status)
        } catch { /* Lifecycle changes invalidate the handle; the next visit reloads it. */ }
    }

    private func adoptSyncStatus(_ status: ContentSyncStatus) async {
        syncClock = .now
        let changed = contentSync?.through != status.through || contentSync?.initialized != status.initialized
        contentSync = status
        // Inbox recovery also applies account content; publish it without
        // waiting for a separate automatic pass to finish. A pass that
        // verified nothing new leaves the views alone.
        if changed { contentRevision &+= 1; await refresh() }
    }

    /// Vault completion is published before any independent service work.
    func syncPass(operation: OperationToken, automatic: Bool) async throws {
        guard let engine, unlocked else { return }
        let current = epoch
        do {
            let value = try await engine.sync(automatic: automatic, operation: operation)
            guard current == epoch, !Task.isCancelled else { throw CancellationError() }
            struct Report: Decodable { let sent: UInt64?; let blocked: UInt64?; let changes: UInt64? }
            let report: Report = try decode(value)
            let revision = contentRevision
            await updateSyncStatus()
            if contentRevision == revision, (report.changes ?? 0) + (report.sent ?? 0) + (report.blocked ?? 0) > 0 {
                contentRevision &+= 1; await refresh()
            }
            await readSession()
        } catch {
            if current == epoch { await updateSyncStatus(); await readSession() }
            throw error
        }
    }

    /// Mailbox/approval work does not own the vault or fetch message bodies.
    func maintenancePass() async {
        guard unlocked, !concealed, let engine else { return }
        let current = epoch
        _ = try? await engine.maintainFiles()
        guard current == epoch, !Task.isCancelled, cloudAccount else { return }
        do { _ = try await coreOperation { try await engine.reconcile(operation: $0) } } catch { }
        guard current == epoch, !Task.isCancelled else { return }
        do { _ = try await coreOperation { try await engine.syncConnect(operation: $0) } } catch { }
        guard current == epoch, !Task.isCancelled else { return }
        _ = try? await engine.syncBlockedAccounts()
        let beforeBlocks = blockedAccounts
        await loadBlockedAccounts()
        if blockedAccounts != beforeBlocks {
            await loadChannels()
            await loadEmailCounts()
            await notifications.refresh(self)
        }
        await loadApprovals()
        requestEmailSync()
    }

    func refresh() async {
        guard unlocked, let engine else { return }
        let current = epoch
        do {
            let state = try await engine.sessionState()
            guard current == epoch else { return }; try adopt(state)
            if localAccount {
                if selectedTab == .vault { await loadVault() }
                if selectedTab == .files { await loadFiles(quiet: true) }
                return
            }
            // The list is local to read, and the Messages tab's badge counts it.
            if selectedTab == .messages || blockedAccountsEpoch != current {
                await loadBlockedAccounts()
            }
            guard current == epoch else { return }
            let result = try await engine.channels()
            guard current == epoch else { return }; if channels != result.items { channels = result.items }
            await loadEmailCounts()
            guard current == epoch else { return }
            switch selectedTab {
            case .vault: await loadVault()
            case .messages: break
            case .files:
                await loadFiles(quiet: true)
                await loadCloudBackups(refresh: false)
            case .account: break
            }
        } catch { if current == epoch { reportBackground(error) } }
    }

    func loadVault(more: Bool = false) async {
        guard unlocked, !more || (!loadingVault && vaultHasMore && vaultQueryIsCurrent) else { return }
        let current = epoch, key = vaultQueryKey, request = UUID()
        let count = more ? 60 : (key == vaultQuery ? max(60, vault.count) : 60)
        let offset = more ? vault.count : 0
        vaultRequest = request; loadingVault = true; vaultFailed = false
        defer { if vaultRequest == request { vaultRequest = nil; loadingVault = false } }
        do {
            #if DEBUG
            if uiTesting {
                if ProcessInfo.processInfo.arguments.contains("--ui-vault-slow-load") {
                    try await Task.sleep(for: .seconds(2))
                } else if ProcessInfo.processInfo.arguments.contains("--ui-vault-async-load") {
                    try await Task.sleep(for: .milliseconds(150))
                }
                guard current == epoch, request == vaultRequest, key == vaultQueryKey, !Task.isCancelled else { return }
                let page = fixtureVaultPage(offset: offset, limit: count)
                if more {
                    let existing = Set(vault.map(\.id))
                    vault += page.items.filter { !existing.contains($0.id) }
                } else {
                    vault = page.items
                }
                vaultCounts = page.counts; vaultHasMore = page.more
                vaultCountsQuery = vaultCountsKey
                vaultLoaded = true; vaultQuery = key
                return
            }
            #endif
            guard let engine else { throw MobileError.Failure(code: "UNAVAILABLE") }
            let result = try await engine.browseVault(request: VaultBrowseRequest(query: search,
                kind: ["all", "favorites"].contains(vaultFilter) ? nil : vaultFilter,
                favorites: vaultFilter == "favorites", tag: vaultTag.isEmpty ? nil : vaultTag,
                sort: vaultSort, offset: UInt32(offset), limit: UInt32(min(count, 10_000)), trash: false))
            guard current == epoch, request == vaultRequest, key == vaultQueryKey, !Task.isCancelled else { return }
            let page: VaultBrowsePage = try await decodeInBackground(result)
            guard current == epoch, request == vaultRequest, key == vaultQueryKey, !Task.isCancelled else { return }
            let next = page.items.map(\.item)
            if more {
                let existing = Set(vault.map(\.id))
                vault += next.filter { !existing.contains($0.id) }
            } else {
                vault = next
            }
            if !more { vaultSearchMeta = [:] }
            for summary in page.items { vaultSearchMeta[summary.id] = summary.searchMeta }
            vaultCounts = VaultCounts(total: page.total, all: page.all, favorites: page.favorites, kinds: page.kinds, tags: page.tags)
            vaultCountsQuery = vaultCountsKey
            vaultHasMore = page.hasMore; vaultLoaded = true; vaultQuery = key
        } catch {
            if current == epoch, request == vaultRequest, !Task.isCancelled { vaultFailed = true }
        }
    }

    func synchronize() async {
        activity(); syncClock = .now
        guard engine != nil, !busy, !syncCoolingDown else { return }
        let operation = beginBusyOperation(.synchronizing), current = epoch
        defer { finishBusyOperation(operation) }
        async let backups: Void = refreshSyncBackups()
        do { try await coreOperation { try await syncPass(operation: $0, automatic: false) } }
        catch { if current == epoch { await updateSession(); report(error) } }
        await backups
    }

    private func refreshSyncBackups() async {
        // An independent result: a catalog failure cannot hide verified vault data.
        do { try await coreOperation { try await fetchCloudBackups(refresh: true, operation: $0) } }
        catch { /* fetchCloudBackups keeps its retryable failure state. */ }
    }

    func loadCloudBackups(refresh: Bool) async {
        #if DEBUG
        if uiTesting { refreshFileCloudFixture(refresh: refresh); return }
        #endif
        // Reading a cache must not replace the identity of an in-flight refresh.
        if !refresh && loadingCloudBackups { return }
        let current = epoch
        do { try await coreOperation { try await fetchCloudBackups(refresh: refresh, operation: $0) } }
        catch { if current == epoch, !Task.isCancelled { cloudBackupsError = fileFailure(error) } }
    }

    private func fetchCloudBackups(refresh: Bool, operation: OperationToken) async throws {
        guard let engine, unlocked else { return }
        let current = epoch, request = UUID()
        cloudBackupRequest = request
        defer { if cloudBackupRequest == request { cloudBackupRequest = nil } }
        do {
            let result = try await engine.cloudBackups(refresh: refresh, operation: operation)
            guard !Task.isCancelled, current == epoch, cloudBackupRequest == request else { return }
            let backups: [CloudBackup] = try await decodeInBackground(result)
            guard !Task.isCancelled, current == epoch, cloudBackupRequest == request else { return }
            cloudBackups = backups
            struct Observation: Decodable { let complete: Bool; let observedAtMs: UInt64? }
            let observation: Observation = try decode(try await engine.cloudBackupStatus())
            guard !Task.isCancelled, current == epoch, cloudBackupRequest == request else { return }
            cloudBackupsKnown = observation.complete || !cloudBackups.isEmpty
            cloudBackupsComplete = observation.complete
            cloudBackupsObservedAt = observation.observedAtMs
            if refresh { cloudBackupsFailed = false; cloudBackupsError = nil }
        } catch {
            if !Task.isCancelled, current == epoch, cloudBackupRequest == request {
                // Inventory pages already committed before a later page failed
                // remain useful offline; keep the failure visible after rereading.
                if let saved = try? await engine.cloudBackups(refresh: false, operation: operation),
                   current == epoch, cloudBackupRequest == request {
                    cloudBackups = (try? decode(saved)) ?? cloudBackups
                }
                guard !Task.isCancelled, current == epoch, cloudBackupRequest == request else { return }
                cloudBackupsFailed = true; cloudBackupsError = fileFailure(error); throw error
            }
        }
    }

    func clearCloudBackups() {
        cloudBackups = []; cloudBackupsFailed = false; cloudBackupsKnown = false; cloudBackupRequest = nil
        cloudBackupsObservedAt = nil; cloudBackupsComplete = false; cloudBackupsError = nil
        cloudCapacity = nil; cloudCapacityRequest = nil; cloudCapacityFailed = false
        cloudStorageBreakdownRevision &+= 1
    }

    @discardableResult
    func loadApprovals(refresh: Bool = false) async -> Bool {
        #if DEBUG
        if uiTesting {
            if refresh, ProcessInfo.processInfo.arguments.contains("--ui-approval-refresh-failure"), !fixtureApprovalRefreshFailed {
                fixtureApprovalRefreshFailed = true
                return false
            }
            return true
        }
        #endif
        guard let engine else { return false }
        let current = epoch
        do {
            if refresh && cloudAccount { _ = try await coreOperation { try await engine.syncConnect(operation: $0) } }
            let result = try await engine.approvals()
            let values: [ApprovalView] = try decode(result)
            guard current == epoch, !Task.isCancelled else { return false }
            approvals = values
            return true
        } catch {
            if current == epoch && !Task.isCancelled { reportBackground(error) }
            return false
        }
    }

    /// Public certified metadata only. It does not unlock content, upload it,
    /// or depend on the account's automatic-content-sync preference.
    func refreshRecoveryWarning(refresh: Bool = true) async {
        guard cloudAccount else { return }
        guard let engine, let account = session?.account else { return }
        let current = epoch, request = UUID(), operation = OperationToken()
        recoveryOperation?.cancel()
        recoveryOperation = operation; recoveryRequest = request; checkingRecovery = true
        defer {
            if recoveryRequest == request {
                recoveryOperation = nil; recoveryRequest = nil; checkingRecovery = false
            }
        }
        do {
            let cached = try await engine.recoveryWarning()
            guard current == epoch, recoveryRequest == request, session?.account == account else { return }
            recordRecoveryObservation(try decode(cached), for: account)
            guard refresh, !concealed, !Task.isCancelled else { return }
            let fresh = try await withTaskCancellationHandler {
                try await engine.refreshRecoveryWarning(operation: operation)
            } onCancel: { operation.cancel() }
            guard current == epoch, recoveryRequest == request, session?.account == account else { return }
            recordRecoveryObservation(try decode(fresh), for: account)
            recoveryRefreshFailed = false
        } catch {
            guard current == epoch, recoveryRequest == request, session?.account == account,
                  !Task.isCancelled else { return }
            if let failure = error as? MobileError, case .Failure(let code) = failure,
               code == "CANCELLED" || code == "LOCKED" { return }
            // Failure never clears a previously verified pending warning.
            recoveryRefreshFailed = true
        }
    }

    func recordRecoveryObservation(_ next: RecoveryObservation?, for account: String) {
        guard session?.account == account else { return }
        guard let next else {
            if recoveryWarning?.account != account { recoveryWarning = nil }
            return
        }
        guard next.account == account else { return }
        if let previous = recoveryWarning, previous.account == account,
           previous.observedAtMs > next.observedAtMs { return }
        recoveryWarning = next
        if next.pending, let digest = next.digest, seenRecoveryDigests[account] != digest {
            seenRecoveryDigests[account] = digest
            notice = String(localized: "An account recovery is pending. Review it in Account recovery.")
        }
    }
}

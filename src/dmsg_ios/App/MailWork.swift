import Foundation
@preconcurrency import DMsgCore

/// Runs work again when its next item is due. An earlier time replaces a later one.
@MainActor final class DueTimer {
    private var at: UInt64?
    private var task: Task<Void, Never>?

    func wait(until due: UInt64?, run: @escaping @MainActor () -> Void) {
        guard let due, at.map({ due < $0 }) ?? true else { return }
        task?.cancel()
        at = due
        task = Task { [weak self] in
            let now = NotificationTime.now
            // A clock that moved must not turn a due time into a busy loop.
            try? await Task.sleep(for: .milliseconds(max(due > now ? due - now : 0, 250)))
            guard !Task.isCancelled else { return }
            self?.at = nil
            run()
        }
    }

    func cancel() {
        task?.cancel()
        task = nil
        at = nil
    }
}

extension SessionModel {
    /// Receive every page. What one page brought shows before the next, also
    /// when a later one fails; then the mailbox's own work runs.
    @discardableResult
    func receiveMail(_ engine: MobileEngine, everything: Bool = false) async throws -> Bool {
        struct Report: Decodable { let changed: Bool?; let more: Bool? }
        let current = epoch
        var changed = false
        defer { if current == epoch { requestMailWork(everything: everything) } }
        do {
            var report: Report
            repeat {
                report = try decode(try await engine.emailsSync())
                guard current == epoch, !Task.isCancelled else { return changed }
                if report.changed == true { changed = true; emailRevision &+= 1 }
            } while report.more == true
        } catch {
            if current == epoch { emailRevision &+= 1 }
            throw error
        }
        return changed
    }

    /// Sends marks, queued mail and Sent copies and fetches recent bodies. While
    /// automatic sync is off, only what the person asked for goes, unless the
    /// person asked for `everything`. Calls may overlap: a lane already running
    /// takes the new request itself.
    func requestMailWork(everything: Bool = false) {
        guard cloudAccount, unlocked, !concealed, !uiTesting, let engine else { return }
        let current = epoch, automatic = automaticSyncEnabled
        Task { [weak self] in
            guard let pass = try? await engine.emailsRun(automatic: automatic || everything), let self, current == epoch else { return }
            if pass.changed {
                emailRevision &+= 1
                await loadEmailCounts()
            }
            if automatic { mailDue.wait(until: pass.due) { [weak self] in self?.requestMailWork() } }
        }
    }

    /// What has not left this device yet or waits for the person, mail first shown in Mail.
    func pendingWork() async throws -> [PendingItem] {
        guard cloudAccount || uiTesting, unlocked, !concealed, let engine = mailContactsEngine else { return [] }
        return try decode(try await engine.pendingWork())
    }
}

/// One entry of the engine's list of pending work.
struct PendingItem: Decodable, Identifiable, Equatable, Sendable {
    enum Kind: String, Decodable, Sendable { case mail, mark, channel, contacts }
    let kind: Kind
    let id: String
    let subject: String
    let state: String
    let error: String?
    /// Only the person can go on.
    let attention: Bool
    let channel: String?
    let emailId: String?
    let folder: String?
    let remoteFolder: String?
    let canEdit: Bool?
    let canResume: Bool?
    let canPause: Bool?
    let canCancel: Bool?
    let canDismiss: Bool?
    let canSettle: Bool?
}

import Foundation
import Observation
@preconcurrency import DMsgCore

/// Session-owned delivery. Views persist the intent first, then hand it here.
/// Channel navigation does not cancel work; a session/lifecycle change does.
@MainActor @Observable
final class MessageSending {
    private var generation: UInt64 = 0
    private var jobs: [String: Task<Bool, Never>] = [:]
    private var tails: [String: (id: String, task: Task<Bool, Never>)] = [:]
    private var pending: [String: [OutgoingMessage]] = [:]
    private var confirmed: [String: [(id: String, message: MessageItem)]] = [:]
    private(set) var active: Set<String> = []
    private(set) var revision: UInt64 = 0
    private(set) var lastConfirmation: (channel: String, at: ContinuousClock.Instant)?

    func contains(_ id: String) -> Bool { jobs[id] != nil }

    func items(channel: String, stored: [OutgoingMessage], received: Set<String> = []) -> [OutgoingMessage] {
        let local = pending[channel] ?? []
        let known = Set(local.map(\.id))
        let completed = Set((confirmed[channel] ?? []).map(\.id)).union(received)
        return (stored.filter { !known.contains($0.id) } + local).filter { !completed.contains($0.id) }
    }

    func messages(channel: String, stored: [MessageItem]) -> [MessageItem] {
        var rows = Dictionary(stored.map { ($0.sequence, $0) }, uniquingKeysWith: { _, next in next })
        for result in confirmed[channel] ?? [] {
            rows[result.message.sequence] = result.message
        }
        return rows.values.sorted { $0.sequence < $1.sequence }
    }

    /// A local snapshot started after the ACK owns these rows again, including
    /// any newer edits. A snapshot started before the ACK cannot replace it.
    func loaded(channel: String, items: [MessageItem], since: UInt64) {
        guard since == revision, let count = confirmed[channel]?.count, count > 0 else { return }
        let sequences = Set(items.map(\.sequence))
        confirmed[channel]?.removeAll { sequences.contains($0.message.sequence) }
        // The same stored page can now display a later edit instead of the ACK.
        if confirmed[channel]?.count != count { revision &+= 1 }
    }

    func start(channel: String, item: OutgoingMessage,
               work: @escaping @MainActor () async throws -> MessageItem,
               finished: @escaping @MainActor (Error?) -> Void = { _ in }) {
        guard jobs[item.id] == nil else { return }
        let current = generation, previous = tails[channel]?.task
        replace(channel: channel, item: item, attempted: item.attempted, error: nil)
        let task = Task<Bool, Never>(priority: .userInitiated) { [weak self] in
            let proceed = await previous?.value ?? true
            guard let self, self.generation == current, !Task.isCancelled else { return false }
            defer {
                if self.generation == current {
                    self.active.remove(item.id)
                    self.jobs.removeValue(forKey: item.id)
                    if self.tails[channel]?.id == item.id { self.tails.removeValue(forKey: channel) }
                }
            }
            // It is still in the encrypted outbox. Never skip over an uncertain predecessor.
            guard proceed else {
                self.pending[channel]?.removeAll { $0.id == item.id }
                self.revision &+= 1
                return false
            }
            self.active.insert(item.id)
            self.replace(channel: channel, item: item, attempted: true, error: nil)
            var failure: Error?
            do {
                let message = try await work()
                guard self.generation == current, !Task.isCancelled else { return false }
                self.lastConfirmation = (channel, .now)
                var results = self.confirmed[channel] ?? []
                results.removeAll { $0.id == item.id || $0.message.sequence == message.sequence }
                results.append((item.id, message))
                self.confirmed[channel] = Array(results.suffix(100))
                self.revision &+= 1
                self.pending[channel]?.removeAll { $0.id == item.id }
            } catch {
                guard self.generation == current, !Task.isCancelled else { return false }
                failure = error
                let code: String
                if let failure = error as? MobileError, case .Failure(let value) = failure { code = value }
                else { code = "UNAVAILABLE" }
                MessageTiming.failure(.send, code: code)
                self.replace(channel: channel, item: item, attempted: true, error: code)
            }
            finished(failure)
            return failure == nil
        }
        jobs[item.id] = task
        tails[channel] = (item.id, task)
    }

    func recovered() {
        // Recovery updates the durable queue directly. Leave active sends under their own tasks.
        for channel in Array(pending.keys) {
            pending[channel]?.removeAll { jobs[$0.id] == nil }
        }
        revision &+= 1
    }

    func reset() {
        generation &+= 1
        revision &+= 1
        for job in jobs.values { job.cancel() }
        jobs = [:]; tails = [:]; pending = [:]; confirmed = [:]; active = []; lastConfirmation = nil
    }

    private func replace(channel: String, item: OutgoingMessage, attempted: Bool, error: String?) {
        let next = OutgoingMessage(id: item.id, text: item.text, attachmentName: item.attachmentName,
                                   attempted: attempted, error: error)
        var rows = pending[channel] ?? []
        if let index = rows.firstIndex(where: { $0.id == item.id }) { rows[index] = next }
        else { rows.append(next) }
        pending[channel] = rows
    }
}

enum MessageFailure {
    static let codes: Set<String> = ["AUTH_REQUIRED", "LOCKED", "CANCELLED", "FORBIDDEN", "DEVICE_NOT_APPROVED",
        "NETWORK_UNAVAILABLE", "UNAVAILABLE", "CLOCK_SKEW", "SYNC_BUSY", "EXECUTION_UNKNOWN", "INTEGRITY_FAILED",
        "LOCAL_STORAGE_UNAVAILABLE", "REKEY_REQUIRED", "RECOVERY_INCOMPLETE", "POLICY_STALE", "VERSION_CONFLICT",
        "QUOTA_EXCEEDED", "EXPIRED", "NOT_FOUND", "IDEMPOTENCY_CONFLICT", "INVALID_INPUT"]

    static func diagnosticCode(_ code: String) -> String { codes.contains(code) ? code : "UNAVAILABLE" }

    static func text(_ code: String) -> String {
        switch code {
        case "NETWORK_UNAVAILABLE": String(localized: "Connection unavailable. Your saved content stays on this device.")
        case "UNAVAILABLE": String(localized: "This operation is temporarily unavailable. Your saved data is kept.")
        case "CLOCK_SKEW": String(localized: "This device’s date or time is off. Set it automatically, then try again.")
        case "SYNC_BUSY": String(localized: "Sync is waiting for the server.")
        case "EXECUTION_UNKNOWN": String(localized: "Waiting for confirmation")
        case "FORBIDDEN", "CANCELLED": String(localized: "The operation was cancelled or is not permitted.")
        case "REKEY_REQUIRED": String(localized: "Publishing is paused while channel keys are updated.")
        case "POLICY_STALE", "VERSION_CONFLICT", "RECOVERY_INCOMPLETE": String(localized: "Sync this channel before sending.")
        case "INTEGRITY_FAILED": String(localized: "A record or device key could not be verified. Your workspace has not been erased.")
        case "LOCAL_STORAGE_UNAVAILABLE": String(localized: "Local storage is unavailable. Unlock this device and try again; do not reset the workspace to recover an interrupted operation.")
        default: String(localized: "The operation could not be completed. Please try again.")
        }
    }
}

/// A retry of the same reviewed input reuses its queue request.
struct ComposerQueue {
    static let batchLimit = 10
    static let maxTextBytes = 16_000
    private let writer = UUID().uuidString.replacingOccurrences(of: "-", with: "").lowercased()
    private var revision: UInt64 = 0
    private var pending: [String: MessageDraft] = [:]

    mutating func prepare(channel: String, text: String, files: [LibraryFile], reply: MessageItem?) -> MessageDraft {
        let attachments = files.map { ComposerAttachment(file: $0.id, version: $0.current, name: $0.name) }
        if let draft = pending[channel], draft.text == text, draft.attachments == attachments,
           draft.replySequence == reply?.sequence, draft.replyDigest == reply?.digest { return draft }
        revision &+= 1
        let draft = MessageDraft(channel: channel, text: text, stamp: MessageDraftStamp(writer: writer, revision: revision),
                                 attachments: attachments, replySequence: reply?.sequence, replyDigest: reply?.digest)
        pending[channel] = draft
        return draft
    }

    mutating func finish(_ draft: MessageDraft) {
        if pending[draft.channel]?.stamp == draft.stamp { pending.removeValue(forKey: draft.channel) }
    }
}

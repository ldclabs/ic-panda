import Foundation
import Observation
@preconcurrency import DMsgCore

/// The active presentation and its contents are restored from the same encrypted account record.
@MainActor @Observable
final class MailEditorStore {
    private struct State: Codable {
        var version = 1
        var active: EmailComposition?
        var drafts: [String: EmailDraft] = [:]
    }

    struct QueuedDraft: Decodable {
        let to: String
        let cc: String?
        let bcc: String?
        let fromAddress: String?
        let subject: String
        let text: String
        let bodyFormat: String?
        let attachments: [EmailComposeLibraryAttachment]
        let inReplyTo: String?
        let threadId: String?
    }

    struct ReturnedDraft: Encodable {
        let key: String
        let active: EmailComposition
        let value: EmailDraft

        init(_ row: QueuedDraft) {
            let cc = row.cc ?? ""
            let from = row.fromAddress ?? ""
            active = EmailComposition(initialTo: row.to, initialCc: cc, initialFrom: from, replyDraftID: row.inReplyTo,
                                      inReplyTo: row.inReplyTo, threadId: row.threadId)
            key = active.id
            value = EmailDraft(fromAddress: EmailDraft.replyIdentity(from), toText: row.to, ccText: cc, bccText: row.bcc ?? "",
                               subject: row.subject, bodyText: row.text,
                               bodyFormat: normalizeEmailBodyFormat(row.bodyFormat), attachments: row.attachments)
        }
    }

    private var state = State()
    private(set) var loaded = false
    private var revision: UInt64 = 0
    private var saved: UInt64 = 0
    private var pendingOpen: EmailComposition?
    private var readNumber = 0
    private var saveTask: Task<Void, Never>?
    /// The oldest edit not on disk yet: typing without a pause saves too.
    private var unsavedSince: ContinuousClock.Instant?
    var active: EmailComposition? { state.active }

    func draft(_ id: String) -> EmailDraft? { state.drafts[id] }

    func reset() {
        saveTask?.cancel()
        state = State(); revision = 0; saved = 0; unsavedSince = nil
        pendingOpen = nil; readNumber += 1; loaded = false
    }

    func load(_ model: SessionModel) async {
        guard model.unlocked, !model.concealed else { return }
        guard !loaded else {
            if saved != revision { do { try await flush(model) } catch { model.reportBackground(error) } }
            return
        }
        let generation = model.viewGeneration
        readNumber += 1
        let read = readNumber
        do {
            let engine = model.mailContactsEngine
            // An immediate or protected-data lock can finish writing its sealed recovery file after the view disappears.
            if let real = model.engine { _ = try await real.restoreEditorDrafts() }
            let checkpoint = try await engine?.emailEditorCheckpoint()
            guard generation == model.viewGeneration, read == readNumber, !Task.isCancelled else { return }
            if let checkpoint {
                let stored = try JSONDecoder().decode(State.self, from: Data(checkpoint.state.utf8))
                guard stored.version == 1 else { throw MobileError.Failure(code: "INTEGRITY_FAILED") }
                state = stored
                revision = checkpoint.revision; saved = revision
            }
            loaded = true
            if let requested = pendingOpen, active == nil { open(requested, model: model) }
            pendingOpen = nil
        } catch {
            if generation == model.viewGeneration, read == readNumber, !Task.isCancelled { model.report(error) }
        }
    }

    func open(_ composition: EmailComposition, model: SessionModel) {
        guard loaded else {
            pendingOpen = composition
            Task { await load(model) }
            return
        }
        guard active != composition else { return }
        state.active = composition
        changed(model)
    }

    func close(_ model: SessionModel) {
        guard active != nil else { return }
        state.active = nil
        changed(model, immediate: true)
    }

    func edit(_ draft: EmailDraft?, id: String, model: SessionModel) {
        guard loaded, active?.id == id, state.drafts[id] != draft else { return }
        state.drafts[id] = draft
        changed(model)
    }

    var pending: EmailEditorCheckpoint? {
        guard loaded, saved != revision else { return nil }
        // Every field is a string, a finite integer, a Boolean or an attachment reference.
        guard let data = try? CoreJSON.encoder(sortedKeys: true).encode(state) else { return nil }
        return EmailEditorCheckpoint(revision: revision, state: String(decoding: data, as: UTF8.self))
    }

    func flush(_ model: SessionModel) async throws {
        guard let checkpoint = pending, let engine = model.mailContactsEngine else { return }
        let generation = model.viewGeneration
        unsavedSince = nil
        let result = try await engine.saveEmailEditorCheckpoint(checkpoint: checkpoint)
        guard generation == model.viewGeneration else { return }
        if result == .saved { saved = max(saved, checkpoint.revision) }
        // A newer edit follows and settles it. Without one, this input is not on disk.
        else if checkpoint.revision == revision { throw MobileError.Failure(code: "VERSION_CONFLICT") }
    }

    func queue(_ model: SessionModel, id: String, input: String) async throws {
        let generation = model.viewGeneration
        let submitted = revision
        guard let engine = model.engine, state.active?.id == id, state.drafts[id] != nil else {
            throw MobileError.Failure(code: "VERSION_CONFLICT")
        }
        saveTask?.cancel()
        try await flush(model)
        guard generation == model.viewGeneration, !model.concealed, submitted == revision else {
            throw MobileError.Failure(code: "CANCELLED")
        }
        _ = try await engine.emailQueue(inputJson: input, draft: id, revision: submitted)
        guard generation == model.viewGeneration, submitted == revision else { return }
        state.active = nil
        state.drafts[id] = nil
        revision += 1
        saved = revision
    }

    func returnToDraft(_ id: String, model: SessionModel) async throws {
        guard let core = model.engine, loaded, state.active == nil else { throw MobileError.Failure(code: "VERSION_CONFLICT") }
        let generation = model.viewGeneration, expected = revision
        saveTask?.cancel()
        try await flush(model)
        let row: QueuedDraft = try model.decode(try await core.emailJobDraft(id: id))
        guard generation == model.viewGeneration, !model.concealed, expected == revision else { return }
        let entry = ReturnedDraft(row)
        let encoded = String(decoding: try JSONEncoder().encode(entry), as: UTF8.self)
        try await core.emailReturnDraft(id: id, revision: expected, draftJson: encoded)
        guard generation == model.viewGeneration, expected == revision else { return }
        state.drafts[entry.key] = entry.value
        revision += 1
        saved = revision
        state.active = entry.active
    }

    private func changed(_ model: SessionModel, immediate: Bool = false) {
        revision += 1
        saveTask?.cancel()
        let since = unsavedSince ?? .now
        unsavedSince = since
        saveTask = Task {
            if !immediate {
                do { try await Task.sleep(until: min(.now + .milliseconds(350), since + .seconds(2)), clock: .continuous) } catch { return }
            }
            guard !Task.isCancelled else { return }
            do { try await flush(model) }
            catch { if !Task.isCancelled, !model.concealed { model.report(error) } }
        }
    }
}

import Foundation
import Observation
@preconcurrency import DMsgCore

struct LetterDraft: Codable, Identifiable, Equatable {
    var id = NativeApple.requestID()
    var recipient = ""
    var text = ""
    var invitation: String?
    var updatedAt: UInt64 = 0
}

@MainActor
func letterSendFailure(_ error: Error) -> String {
    CoreErrorMessage.message(error, context: .letter)
}

/// Read-only access to legacy saved letter drafts so search hits can reopen them
/// in the unified Email composer.
@MainActor @Observable
final class LetterWorkspace {
    var drafts: [String: LetterDraft] = [:]
    private(set) var loading = false
    private(set) var failed = false
    private var reload = false

    var pendingInputs: [LetterDraftInput] { [] }

    func suspend() {
        loading = false
        reload = false
    }

    func reset() {
        drafts = [:]
        loading = false
        failed = false
        reload = false
    }

    func load(_ model: SessionModel) async {
        guard model.unlocked else { return }
        guard !loading else { reload = true; return }
        if model.uiTesting { return }
        guard let engine = model.engine else { return }
        let epoch = model.epoch
        loading = true
        defer {
            if epoch == model.epoch {
                loading = false
                if reload { reload = false; Task { await self.load(model) } }
            }
        }
        do {
            let saved: [LetterDraft] = try model.decode(try await engine.letterDrafts())
            guard epoch == model.epoch, !Task.isCancelled else { return }
            drafts = Dictionary(uniqueKeysWithValues: saved.map { ($0.id, $0) })
            failed = false
        } catch {
            if epoch == model.epoch, !Task.isCancelled { failed = true }
        }
    }
}

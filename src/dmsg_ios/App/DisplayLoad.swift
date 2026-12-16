import SwiftUI
import Observation
@preconcurrency import DMsgCore

/// The view owns values and drafts. Core owns encrypted storage and freshness.
@MainActor @Observable
final class DisplayLoad {
    private(set) var refreshing = false
    private(set) var failed = false
    private(set) var failureText = ""
    private(set) var observed: Date?
    private(set) var stale = false
    private(set) var loaded = false
    private(set) var present = false
    private var request = UUID()
    private var resource = ""

    private struct Snapshot<T: Decodable>: Decodable {
        let state: String
        let data: T?
        let observedAtMs: UInt64?
        let stale: Bool
    }

    func load<T: Decodable>(_ model: SessionModel, kind: String, id: String = "", force: Bool = false,
                            apply: @MainActor (T) -> Void) async {
        guard let engine = model.engine, model.unlocked, !model.concealed else { return }
        let token = UUID(), epoch = model.epoch
        let nextResource = "\(epoch):\(kind):\(id)"
        if resource != nextResource {
            resource = nextResource
            observed = nil
            loaded = false
            present = false
            stale = false
        }
        request = token
        failed = false
        refreshing = true
        func current() -> Bool { token == request && epoch == model.epoch && model.unlocked && !model.concealed && !Task.isCancelled }
        func accept(_ object: ObjectSnapshot) throws -> Bool {
            let next: Snapshot<T> = try model.decode(object)
            guard current() else { return false }
            observed = next.observedAtMs.flatMap { $0 == 0 ? nil : Date(timeIntervalSince1970: Double($0) / 1000) }
            stale = next.stale
            present = next.state == "present" && next.data != nil
            loaded = present || next.state == "absent"
            if present, let data = next.data { apply(data) }
            return next.stale
        }
        defer { if token == request { refreshing = false } }
        do {
            let due = try accept(try await engine.cachedDisplay(kind: kind, id: id))
            guard current(), force || due else { return }
            refreshing = true
            let fresh = try await coreOperation { try await engine.refreshDisplay(kind: kind, id: id, force: force, operation: $0) }
            _ = try accept(fresh)
        } catch {
            guard current() else { return }
            if case MobileError.Failure(let code) = error, code == "LOCKED" || code == "CANCELLED" { return }
            failed = true
            failureText = CoreErrorMessage.message(error)
            if present, observed != nil, case MobileError.Failure(let code) = error, code == "NETWORK_UNAVAILABLE" {
                failureText = String(localized: "Showing saved content. The latest sync did not finish.")
            }
            if case MobileError.Failure(let code) = error, code == "INTEGRITY_FAILED" {
                failureText = String(localized: "A record or device key could not be verified. Your workspace has not been erased.")
            }
            // A verified revocation must still invalidate this account's views.
            if case MobileError.Failure(let code) = error, code == "DEVICE_NOT_APPROVED" { model.report(error) }
        }
    }
}

struct DisplayLoadStatus: View {
    let state: DisplayLoad
    let retry: () -> Void

    var body: some View {
        // Saved values stay on screen without comment while they refresh; their
        // age matters only once a refresh failed.
        if state.refreshing && !state.loaded { ProgressView("Syncing…").controlSize(.small) }
        if state.present, state.stale, state.failed, let observed = state.observed {
            HStack { Text("Saved on this device"); Text(observed, style: .relative) }
                .font(.footnote).foregroundStyle(.secondary)
        }
        if state.failed {
            NoticeBar(text: state.failureText)
            Button("Retry", action: retry).disabled(state.refreshing)
        }
    }
}

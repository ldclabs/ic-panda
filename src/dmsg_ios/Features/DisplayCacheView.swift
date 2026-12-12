import SwiftUI
@preconcurrency import DMsgCore

struct DisplayCacheView: View {
    @Environment(SessionModel.self) private var model
    @State private var bytes: UInt64?
    @State private var clearable: UInt64 = 0
    @State private var cleared: UInt64?
    @State private var automation: MailAutomation?
    @State private var mailBytes: UInt64 = 0
    @State private var working = false
    @State private var failed = false
    private struct Status: Decodable {
        struct Domain: Decodable {
            let kind: String?
            let sealedBytes: UInt64
            let clearableBytes: UInt64?
        }
        let domains: [Domain]
        let automation: MailAutomation?
    }

    var body: some View {
        List {
            Text("Encrypted display data, attachment copies and cloud file lists can be downloaded again. Clearing keeps your vault, messages, library files and unsynced work.")
                .font(.footnote).foregroundStyle(.secondary).accessibilityIdentifier("cache.explanation")
            if let bytes {
                LabeledContent("Total", value: size(bytes))
                LabeledContent("Clearable", value: size(clearable))
                LabeledContent("Protected", value: size(bytes - min(clearable, bytes)))
                if let cleared { LabeledContent("Cleared", value: size(cleared)) }
                if mailBytes > 0 { LabeledContent("Email", value: size(mailBytes)) }
            }
            if working { ProgressView() }
            SettingsAction("Clear cached data") { Task { await clear() } }.accessibilityIdentifier("cache.clear")
                .disabled(model.engine == nil || working || bytes == nil || clearable == 0 || failed)
            if failed { SettingsAction("Retry") { Task { await load() } } }
            if model.cloudAccount, let automation {
                Section("Email") {
                    Toggle("Automatically send queued email", isOn: setting("send", automation.send)).accessibilityIdentifier("cache.send")
                    Toggle("Retry pending email changes", isOn: setting("replay", automation.replay)).accessibilityIdentifier("cache.replay")
                    Toggle("Automatically clear email copies", isOn: setting("evict", automation.evict)).accessibilityIdentifier("cache.evict")
                }.disabled(model.engine == nil || working || failed)
            }
        }.privateScreen().navigationTitle("Cached data").task { await load() }
    }

    private func size(_ bytes: UInt64) -> String {
        ByteCountFormatter.string(fromByteCount: Int64(clamping: bytes), countStyle: .binary)
    }

    private func setting(_ feature: String, _ enabled: Bool) -> Binding<Bool> {
        Binding(get: { enabled }, set: { next in
            guard let engine = model.engine, !working else { return }
            let epoch = model.epoch
            working = true
            Task {
                defer { working = false }
                do {
                    let value = try await engine.setMailAutomation(feature: feature, enabled: next)
                    guard epoch == model.epoch, !model.concealed else { return }
                    automation = try model.decode(value)
                    await model.loadEmailCounts()
                } catch { if epoch == model.epoch { model.report(error) } }
            }
        })
    }

    private func apply(_ status: Status) {
        bytes = status.domains.reduce(0) { $0 + $1.sealedBytes }
        clearable = status.domains.reduce(0) { $0 + ($1.clearableBytes ?? $1.sealedBytes) }
        automation = status.automation
        mailBytes = status.domains.first { $0.kind == "email-bodies" }?.sealedBytes ?? 0
        failed = false
    }

    private func load() async {
        #if DEBUG
        if model.uiTesting, model.engine == nil, ProcessInfo.processInfo.arguments.contains("--ui-cache-preview") {
            apply(Status(domains: [
                .init(kind: "email-bodies", sealedBytes: 12_288, clearableBytes: 4_096),
                .init(kind: "profile", sealedBytes: 1_024, clearableBytes: nil)
            ], automation: MailAutomation(send: false, replay: true, evict: false)))
            return
        }
        #endif
        guard let engine = model.engine else { return }
        let epoch = model.epoch
        working = true
        defer { working = false }
        do {
            let status: Status = try model.decode(try await engine.displayCacheStatus())
            guard epoch == model.epoch, !model.concealed, !Task.isCancelled else { return }
            apply(status)
        } catch {
            if epoch == model.epoch && !Task.isCancelled { failed = true; model.report(error) }
        }
    }

    private func clear() async {
        guard let engine = model.engine, !working else { return }
        working = true
        let before = bytes ?? 0
        let epoch = model.epoch
        cleared = nil
        do {
            try await engine.clearDisplayCache()
            guard epoch == model.epoch else { working = false; return }
            await load()
            if !failed, let bytes, epoch == model.epoch {
                cleared = before - min(before, bytes)
                model.notice = String(localized: "Cached data cleared")
            }
        }
        catch { failed = true; model.report(error) }
        working = false
    }
}

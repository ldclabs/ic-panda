import Foundation
import Observation
@preconcurrency import DMsgCore

/// Account-owned work survives navigation. The scene stops it on lock/background;
/// the Rust journals resume exactly those requested transfers on the next unlock.
@MainActor @Observable
final class FileTransfers {
    private struct Pass: Decodable { let completed: UInt64 }
    struct Backup: Decodable, Identifiable, Equatable {
        let file: String; let version: String; let uploadId: String
        let sent: UInt64; let chunks: UInt64; let stage: String
        let bytes: UInt64; let totalBytes: UInt64; let error: String?; let retryAt: UInt64?
        var name: String? = nil
        var id: String { uploadId }
    }
    struct Download: Decodable, Identifiable, Equatable {
        let uploadId: String; let stage: String; let done: UInt64; let total: UInt64
        let bytes: UInt64; let totalBytes: UInt64; let error: String?; let retryAt: UInt64?
        var name: String? = nil
        var id: String { uploadId }
    }
    private(set) var backups: [Backup] = []
    private(set) var downloads: [Download] = []
    private(set) var loadFailed = false
    var activeCount: Int { backups.count + downloads.filter { $0.stage != "done" }.count }
    private var backupWork: Task<Void, Never>?
    private var downloadWork: Task<Void, Never>?
    private var handingOff = false
    private var generation: UInt64 = 0
    private var wakeContinuation: CheckedContinuation<Void, Never>?
    private var wakePending = false

    func wake() {
        if let continuation = wakeContinuation {
            wakeContinuation = nil
            wakePending = false
            continuation.resume()
        } else {
            wakePending = true
        }
    }

    private func waitForWake(timeout: Duration? = nil) async -> Bool {
        if Task.isCancelled { return false }
        if wakePending {
            wakePending = false
            return true
        }
        var timerTask: Task<Void, Never>?
        if let timeout {
            timerTask = Task { @MainActor [weak self] in
                do { try await Task.sleep(for: timeout) } catch { return }
                self?.wake()
            }
        }
        defer { timerTask?.cancel() }
        await withTaskCancellationHandler {
            await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
                if Task.isCancelled || self.wakePending {
                    self.wakePending = false
                    continuation.resume()
                } else {
                    self.wakeContinuation?.resume()
                    self.wakeContinuation = continuation
                }
            }
        } onCancel: {
            Task { @MainActor [weak self] in self?.wake() }
        }
        return !Task.isCancelled
    }

    func stop() {
        generation &+= 1
        backupWork?.cancel(); downloadWork?.cancel()
        backupWork = nil; downloadWork = nil
        if !backups.isEmpty { backups = [] }
        if !downloads.isEmpty { downloads = [] }
        if loadFailed { loadFailed = false }
        wake()
    }

    func beginHandoff() async {
        handingOff = true
        let a = backupWork, b = downloadWork
        a?.cancel(); b?.cancel()
        await a?.value; await b?.value
        backupWork = nil; downloadWork = nil
    }

    func endHandoff() {
        handingOff = false
        wake()
    }

    static func due(error: String?, retryAt: UInt64?, now: UInt64) -> Bool {
        error == nil || retryAt.map { $0 <= now } == true
    }

    /// Reading the rows also wakes the watcher, so work queued elsewhere starts now.
    func load(_ model: SessionModel) async {
        await read(model)
        if loadFailed || activeCount > 0 { wake() }
    }

    /// The watcher reads here: a wake from its own read would never let it wait.
    private func read(_ model: SessionModel) async {
        guard let engine = model.engine, model.unlocked, !model.concealed, !model.uiTesting else { return }
        let epoch = model.epoch
        do {
            async let a = engine.backupStatus()
            async let b = engine.downloadStatus()
            let (backup, download) = try await (a, b)
            guard epoch == model.epoch, !Task.isCancelled else { return }
            let nextBackups: [Backup] = try model.decode(backup)
            let nextDownloads: [Download] = try model.decode(download)
            if backups != nextBackups { backups = nextBackups }
            if downloads != nextDownloads { downloads = nextDownloads }
            if loadFailed { loadFailed = false }
        } catch {
            if epoch == model.epoch, !Task.isCancelled, !loadFailed { loadFailed = true }
        }
    }

    private func nextWaitDuration(now: UInt64, backgroundActive: Bool) -> Duration? {
        if backupWork != nil || downloadWork != nil { return .seconds(1) }
        var earliestRetry: UInt64?
        for job in backups {
            if let retryAt = job.retryAt, retryAt > now {
                earliestRetry = earliestRetry.map { min($0, retryAt) } ?? retryAt
            } else if job.error == nil, !backgroundActive {
                return .seconds(1)
            }
        }
        for job in downloads where job.stage != "done" {
            if let retryAt = job.retryAt, retryAt > now {
                earliestRetry = earliestRetry.map { min($0, retryAt) } ?? retryAt
            } else if job.error == nil, !backgroundActive {
                return .seconds(1)
            }
        }
        if let earliestRetry {
            let deltaMs = max(1_000, min(60_000, earliestRetry - now))
            return .milliseconds(Int64(deltaMs))
        }
        return nil
    }

    func watch(_ model: SessionModel) async {
        #if DEBUG
        if model.uiTesting {
            if ProcessInfo.processInfo.arguments.contains("--ui-file-transfers") {
                let total: UInt64 = 150 * 1024 * 1024
                backups = [Backup(file: model.library.files.first?.id ?? "preview-file", version: "one", uploadId: "preview-backup", sent: 150, chunks: 150, stage: "committing", bytes: total, totalBytes: total, error: nil, retryAt: nil, name: "Project archive.zip")]
                downloads = [Download(uploadId: "preview-download", stage: "verifying", done: 150, total: 150, bytes: total, totalBytes: total, error: nil, retryAt: nil, name: "Project brief.pdf")]
            }
            return
        }
        #endif
        stop()
        wakePending = false
        let stamp = generation
        let observer = NotificationCenter.default.addObserver(forName: .dmsgCipherTransfer, object: nil, queue: .main) { [weak self] _ in
            Task { @MainActor [weak self] in self?.wake() }
        }
        defer {
            NotificationCenter.default.removeObserver(observer)
            if generation == stamp { stop() }
        }
        while !Task.isCancelled, model.unlocked, generation == stamp {
            // The scene can become active before foreground() finishes resuming
            // the core. Keep the watcher alive until the privacy shield clears.
            if model.concealed {
                do { try await Task.sleep(for: .milliseconds(100)) } catch { return }
                continue
            }
            await read(model)
            guard generation == stamp, let engine = model.engine, !Task.isCancelled else { return }
            if model.concealed { continue }
            // An unreadable journal says nothing about whether the queue is empty.
            if loadFailed {
                guard await waitForWake(timeout: .seconds(1)) else { return }
                continue
            }
            let now = UInt64(Date.now.timeIntervalSince1970 * 1000), epoch = model.epoch
            // An explicitly delegated OS transfer owns its upload until it is
            // finalized or cancelled; do not race it with foreground uploading.
            let backgroundUpload = (try? BackgroundTransfers.shared.store?.snapshot())?.transfer
            if !handingOff, backupWork == nil, backups.contains(where: { Self.due(error: $0.error, retryAt: $0.retryAt, now: now) }), backgroundUpload?.method != "PUT" {
                backupWork = Task {
                    var completed = false
                    do {
                        let result = try await coreOperation { try await engine.runBackups(operation: $0) }
                        let pass: Pass = try model.decode(result); completed = pass.completed > 0
                    }
                    catch { if epoch == model.epoch { _ = model.fileFailureMessage(error) } }
                    guard generation == stamp else { return }
                    backupWork = nil
                    if epoch == model.epoch, !Task.isCancelled {
                        await model.loadFiles()
                        if completed { await model.loadCloudBackups(refresh: true) }
                    }
                }
            }
            if !handingOff, downloadWork == nil, backgroundUpload?.method != "GET", downloads.contains(where: { $0.stage != "done" && Self.due(error: $0.error, retryAt: $0.retryAt, now: now) }) {
                downloadWork = Task {
                    do { _ = try await coreOperation { try await engine.runDownloads(operation: $0) } }
                    catch { if epoch == model.epoch { _ = model.fileFailureMessage(error) } }
                    guard generation == stamp else { return }
                    downloadWork = nil
                    if epoch == model.epoch, !Task.isCancelled { await model.loadCloudBackups(refresh: false); await model.loadFiles() }
                }
            }
            // A running pass already schedules a one-second read. Waking again on
            // completion would immediately repeat a pass that failed before recording progress.
            let timeout = nextWaitDuration(now: now, backgroundActive: backgroundUpload != nil)
            guard await waitForWake(timeout: timeout) else { return }
        }
    }
}

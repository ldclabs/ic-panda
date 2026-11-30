import Foundation
import Observation
@preconcurrency import DMsgCore

/// Tracks app update availability against the configured relay's `/public/client-versions`.
@MainActor @Observable final class AppUpdateModel {
    static let automaticCheckIntervalMs: Int64 = 12 * 60 * 60 * 1000
    static let defaultStoreURL = URL(string: "https://apps.apple.com/app/id6827050680")!

    enum State: Codable, Equatable {
        case idle
        case upToDate
        case available(Update)
    }

    struct Update: Codable, Equatable {
        let version: String
        let required: Bool
        let storeURL: URL
    }

    struct CachedCheck: Codable, Equatable {
        let installedVersion: String
        let checkedAtMs: Int64
        let result: State
    }

    private(set) var checking = false
    private(set) var checkFailed = false
    var prompt: Update?

    private(set) var cachedCheck: CachedCheck?
    private(set) var dismissedVersion: String?
    private var handledRequiredVersion: String?
    private var activeTask: Task<Void, Never>?

    var state: State { cachedCheck?.result ?? .idle }

    var update: Update? {
        if case .available(let update) = state { return update }
        return nil
    }

    func restore(cachedCheck: CachedCheck?, dismissedVersion: String?, currentVersion: String = AppUpdateModel.bundleVersion) {
        self.cachedCheck = cachedCheck?.installedVersion == currentVersion ? cachedCheck : nil
        self.dismissedVersion = dismissedVersion
        prompt = nil
        checkFailed = false
    }

    /// Clears the active prompt after the person chooses "Update" to visit the App Store.
    func acknowledgeOpenStore() {
        if let prompt, prompt.required { handledRequiredVersion = prompt.version }
        prompt = nil
    }

    /// Dismisses the active prompt when the person chooses "Later".
    /// Optional dismissals survive restarts. Required dismissals last for the current session.
    func dismissPrompt(persist: () -> Void) {
        guard let current = prompt else { return }
        prompt = nil
        if current.required {
            handledRequiredVersion = current.version
        } else {
            dismissedVersion = current.version
            persist()
        }
    }

    /// Runs a silent check when the throttle window has elapsed; network failures stay silent.
    func checkAutomaticallyIfDue(
        nowMs: Int64 = Int64(Date.now.timeIntervalSince1970 * 1000),
        currentVersion: String = AppUpdateModel.bundleVersion,
        persist: @escaping () -> Void,
        fetch: @escaping (String) async throws -> AppUpdateInfo
    ) {
        guard !checking else { return }
        if let checkedAtMs = cachedCheck?.checkedAtMs, nowMs >= checkedAtMs,
           nowMs - checkedAtMs < Self.automaticCheckIntervalMs {
            return
        }
        runCheck(manual: false, nowMs: nowMs, currentVersion: currentVersion, persist: persist, fetch: fetch)
    }

    /// Explicit check requested from About dMsg; reports up-to-date, available, or failure.
    func checkManually(
        nowMs: Int64 = Int64(Date.now.timeIntervalSince1970 * 1000),
        currentVersion: String = AppUpdateModel.bundleVersion,
        persist: @escaping () -> Void,
        fetch: @escaping (String) async throws -> AppUpdateInfo
    ) {
        guard !checking else { return }
        runCheck(manual: true, nowMs: nowMs, currentVersion: currentVersion, persist: persist, fetch: fetch)
    }

    func cancel() {
        activeTask?.cancel()
        activeTask = nil
        checking = false
    }

    static var bundleVersion: String {
        (Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "")
            .trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private func runCheck(
        manual: Bool,
        nowMs: Int64,
        currentVersion: String,
        persist: @escaping () -> Void,
        fetch: @escaping (String) async throws -> AppUpdateInfo
    ) {
        checking = true
        checkFailed = false
        activeTask = Task { [weak self] in
            do {
                let info = try await fetch(currentVersion)
                guard !Task.isCancelled, let self else { return }
                self.checking = false
                self.apply(info: info, currentVersion: currentVersion, checkedAtMs: nowMs, manual: manual)
                persist()
            } catch {
                guard !Task.isCancelled, let self else { return }
                self.checking = false
                self.checkFailed = manual
            }
        }
    }

    private func apply(info: AppUpdateInfo, currentVersion: String, checkedAtMs: Int64, manual: Bool) {
        let result: State
        if let version = info.latestVersion, info.status == "available" || info.status == "required" {
            let update = Update(version: version, required: info.status == "required", storeURL: Self.validatedStoreURL(info.storeUrl))
            result = .available(update)
            let handled = update.required ? handledRequiredVersion : dismissedVersion
            prompt = prompt == update || (!manual && update.version != handled) ? update : nil
        } else {
            result = info.status == "up_to_date" && info.latestVersion != nil ? .upToDate : .idle
            prompt = nil
        }
        cachedCheck = CachedCheck(installedVersion: currentVersion, checkedAtMs: checkedAtMs, result: result)
        checkFailed = manual && result == .idle
    }

    static func validatedStoreURL(_ raw: String?) -> URL {
        guard let raw, let url = URL(string: raw),
              url.scheme == "https", url.host == "apps.apple.com",
              url.lastPathComponent == defaultStoreURL.lastPathComponent,
              url.port == nil || url.port == 443,
              url.user == nil, url.password == nil else {
            return defaultStoreURL
        }
        return url
    }
}

import Foundation
@preconcurrency import DMsgCore

/// Tracks app update availability against the configured relay's `/public/client-versions`.
@MainActor @Observable final class AppUpdateModel {
    static let automaticCheckIntervalMs: Int64 = 12 * 60 * 60 * 1000
    static let defaultStoreURL = URL(string: "https://apps.apple.com/app/id6827050680")!

    enum State: Equatable {
        case idle
        case checking
        case upToDate
        case available(version: String, storeURL: URL)
        case required(version: String, storeURL: URL)
        case failed
    }

    struct Prompt: Identifiable, Equatable {
        let id: String
        let version: String
        let required: Bool
        let storeURL: URL
    }

    private(set) var state: State = .idle
    private(set) var checking = false
    var prompt: Prompt?

    private var lastCheckAtMs: Int64 = 0
    private var dismissedVersion: String?
    private var promptedRequiredInSession = false
    private var activeTask: Task<Void, Never>?

    var hasUpdate: Bool {
        switch state {
        case .available, .required: true
        default: false
        }
    }

    var availableVersion: String? {
        switch state {
        case .available(let version, _), .required(let version, _): version
        default: nil
        }
    }

    var isRequired: Bool {
        if case .required = state { return true }
        return false
    }

    var storeURL: URL? {
        switch state {
        case .available(_, let url), .required(_, let url): url
        default: nil
        }
    }

    func restore(lastCheckAtMs: Int64?, dismissedVersion: String?) {
        self.lastCheckAtMs = lastCheckAtMs ?? 0
        self.dismissedVersion = dismissedVersion
    }

    func snapshotPreferences() -> (lastCheckAtMs: Int64?, dismissedVersion: String?) {
        (lastCheckAtMs > 0 ? lastCheckAtMs : nil, dismissedVersion)
    }

    /// Clears the active prompt after the person chooses "Update" to visit the App Store.
    func acknowledgeOpenStore() {
        if prompt?.required == true { promptedRequiredInSession = true }
        prompt = nil
    }

    /// Dismisses the active prompt when the person chooses "Later".
    /// Optional updates stay quiet until a newer version ships; required updates stay quiet for this session.
    func dismissPrompt(persist: () -> Void) {
        guard let current = prompt else { return }
        prompt = nil
        if current.required {
            promptedRequiredInSession = true
        } else if dismissedVersion != current.version {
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
        if lastCheckAtMs > 0, nowMs >= lastCheckAtMs, nowMs - lastCheckAtMs < Self.automaticCheckIntervalMs {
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
        guard !currentVersion.isEmpty else {
            if manual { state = .failed }
            return
        }
        checking = true
        if manual { state = .checking }
        activeTask?.cancel()
        activeTask = Task { [weak self] in
            do {
                let info = try await fetch(currentVersion)
                guard !Task.isCancelled, let self else { return }
                self.checking = false
                self.lastCheckAtMs = nowMs
                self.apply(info: info, manual: manual)
                persist()
            } catch {
                guard !Task.isCancelled, let self else { return }
                self.checking = false
                if manual { state = .failed }
            }
        }
    }

    func apply(info: AppUpdateInfo, manual: Bool) {
        let url = Self.validatedStoreURL(info.storeUrl)
        switch info.status {
        case "required":
            guard let version = info.latestVersion, !version.isEmpty else {
                state = .upToDate
                prompt = nil
                return
            }
            state = .required(version: version, storeURL: url)
            if !manual && !promptedRequiredInSession {
                prompt = Prompt(id: "required:\(version)", version: version, required: true, storeURL: url)
            }
        case "available":
            guard let version = info.latestVersion, !version.isEmpty else {
                state = .upToDate
                prompt = nil
                return
            }
            state = .available(version: version, storeURL: url)
            if !manual && dismissedVersion != version {
                prompt = Prompt(id: "available:\(version)", version: version, required: false, storeURL: url)
            }
        default:
            state = .upToDate
            prompt = nil
        }
    }

    static func validatedStoreURL(_ raw: String?) -> URL {
        guard let raw, let url = URL(string: raw),
              url.scheme == "https", url.host == "apps.apple.com",
              url.user == nil, url.password == nil else {
            return defaultStoreURL
        }
        return url
    }
}

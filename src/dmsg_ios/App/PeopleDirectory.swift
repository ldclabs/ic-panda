import CryptoKit
import SwiftUI
@preconcurrency import DMsgCore

/// Names and avatars of the accounts on screen, shared by every view: a row never
/// starts blank, and a screen full of rows asks once.
@MainActor @Observable
final class PeopleDirectory {
    typealias NameReader = @MainActor ([String], Bool) async throws -> [String: MessagePerson]
    typealias AvatarReader = @MainActor (String, String, Bool) async throws -> Data?

    private struct AvatarRequest {
        let account: String
        let read: AvatarReader
    }

    /// Per-URL observable box so updating one avatar only redraws views displaying
    /// that URL instead of every row observing `PeopleDirectory`.
    @MainActor @Observable
    fileprivate final class AvatarSlot {
        var image: UIImage?
    }

    private static let maxCachedAvatars = 256

    private(set) var people: [String: MessagePerson] = [:]
    @ObservationIgnored private var avatarSlots: [String: AvatarSlot] = [:]
    @ObservationIgnored private var avatarLRU: [String] = []
    @ObservationIgnored private var imageDigests: [String: SHA256.Digest] = [:]
    @ObservationIgnored private var checked: [String: ContinuousClock.Instant] = [:]
    @ObservationIgnored private var waiting: Set<String> = []
    @ObservationIgnored private var worker: Task<Void, Never>?
    @ObservationIgnored private var avatarWaiting: [String: AvatarRequest] = [:]
    @ObservationIgnored private var avatarTasks: [String: Task<Void, Never>] = [:]
    @ObservationIgnored private var avatarAfter: [String: ContinuousClock.Instant] = [:]

    func avatar(_ account: String) -> UIImage? {
        guard let url = people[account]?.avatarUrl else { return nil }
        return slot(for: url).image
    }

    private func slot(for url: String) -> AvatarSlot {
        if let existing = avatarSlots[url] { return existing }
        let created = AvatarSlot()
        avatarSlots[url] = created
        return created
    }

    private func setAvatarImage(_ image: UIImage?, digest: SHA256.Digest?, for url: String) {
        if let image {
            slot(for: url).image = image
            imageDigests[url] = digest
            avatarLRU.removeAll { $0 == url }
            avatarLRU.append(url)
            while avatarLRU.count > Self.maxCachedAvatars {
                let evicted = avatarLRU.removeFirst()
                avatarSlots[evicted]?.image = nil
                avatarSlots.removeValue(forKey: evicted)
                imageDigests.removeValue(forKey: evicted)
                // The next request for its owners reads it again instead of waiting out the ten minutes.
                avatarAfter.removeValue(forKey: evicted)
                for (account, person) in people where person.avatarUrl == evicted { checked.removeValue(forKey: account) }
            }
        } else {
            avatarSlots[url]?.image = nil
            imageDigests.removeValue(forKey: url)
            avatarLRU.removeAll { $0 == url }
        }
    }

    /// Accounts checked in the last ten minutes are left alone.
    func request(_ accounts: some Sequence<String>, model: SessionModel) {
        let epoch = model.epoch
        request(accounts, names: { [weak model] batch, refresh in
            guard let model, model.epoch == epoch, !model.concealed, let engine = model.engine else { throw CancellationError() }
            let snapshot = try await coreOperation { try await engine.channelNames(accounts: batch, refresh: refresh, operation: $0) }
            guard model.epoch == epoch, !model.concealed else { throw CancellationError() }
            return try model.decode(snapshot)
        }, avatar: { [weak model] account, url, refresh in
            guard let model, model.epoch == epoch, !model.concealed, let engine = model.engine else { throw CancellationError() }
            let bytes = try await engine.channelAvatarForUrl(account: account, url: url, refresh: refresh)
            guard model.epoch == epoch, !model.concealed else { throw CancellationError() }
            return bytes
        })
    }

    func request(_ accounts: some Sequence<String>, names readNames: @escaping NameReader, avatar readAvatar: @escaping AvatarReader) {
        request(accounts) { [weak self] batch in
            var completed = false
            for refresh in [false, true] {
                guard !Task.isCancelled else { return false }
                do {
                    let names = try await readNames(batch, refresh)
                    guard let self, !Task.isCancelled else { return false }
                    if names.contains(where: { people[$0.key] != $0.value }) {
                        people.merge(names) { _, fresh in fresh }
                    }
                    enqueueAvatars(names, read: readAvatar)
                    completed = true
                } catch { /* Keep published names available while offline. */ }
            }
            return completed
        }
    }

    func request(_ accounts: some Sequence<String>, read: @escaping @MainActor ([String]) async -> Bool) {
        let now = ContinuousClock.now
        for account in accounts where validMessageAccount(account) {
            if checked[account].map({ $0.duration(to: now) >= .seconds(600) }) ?? true {
                checked[account] = now; waiting.insert(account)
            }
        }
        guard !waiting.isEmpty, worker == nil else { return }
        worker = Task { [weak self] in
            do { try await Task.sleep(for: .milliseconds(80)) } catch { return }
            guard let self else { return }
            while !waiting.isEmpty {
                let batch = Array(waiting.prefix(100))
                waiting.subtract(batch)
                let completed = await read(batch)
                // reset() already released this worker and its queue.
                guard !Task.isCancelled else { return }
                if !completed { for account in batch { checked.removeValue(forKey: account) } }
            }
            worker = nil
        }
    }

    /// A changed profile is read again the next time it is requested.
    func invalidate() { checked = [:]; avatarAfter = [:] }

    func suspend() {
        worker?.cancel(); worker = nil
        avatarTasks.values.forEach { $0.cancel() }
        avatarTasks = [:]; avatarWaiting = [:]
        waiting = []; checked = [:]
    }

    func reset() {
        suspend()
        avatarAfter = [:]; people = [:]
        for slot in avatarSlots.values { slot.image = nil }
        avatarSlots = [:]; avatarLRU = []; imageDigests = [:]
    }

    private func avatarOwner(for url: String, preferred: String) -> String? {
        if people[preferred]?.avatarUrl == url { return preferred }
        return people.first { $0.value.avatarUrl == url }?.key
    }

    private func enqueueAvatars(_ names: [String: MessagePerson], read: @escaping AvatarReader) {
        let now = ContinuousClock.now
        avatarAfter = avatarAfter.filter { $0.value > now }
        for (account, person) in names {
            guard let url = person.avatarUrl, avatarAfter[url] == nil, avatarTasks[url] == nil else { continue }
            avatarWaiting[url] = AvatarRequest(account: account, read: read)
        }
        startAvatars()
    }

    private func startAvatars() {
        while avatarTasks.count < 4, let (url, request) = avatarWaiting.first {
            avatarWaiting.removeValue(forKey: url)
            guard let owner = avatarOwner(for: url, preferred: request.account) else { continue }
            let active = AvatarRequest(account: owner, read: request.read)
            avatarTasks[url] = Task { [weak self] in
                guard let self else { return }
                await loadAvatar(url, request: active)
                guard !Task.isCancelled else { return }
                avatarTasks.removeValue(forKey: url)
                startAvatars()
            }
        }
    }

    private func loadAvatar(_ url: String, request: AvatarRequest) async {
        func activeOwner() -> String? {
            Task.isCancelled ? nil : avatarOwner(for: url, preferred: request.account)
        }
        guard let initialOwner = activeOwner() else { return }
        if avatarSlots[url]?.image == nil {
            let cached: Data?
            do {
                cached = try await request.read(initialOwner, url, false)
            } catch is CancellationError {
                return
            } catch {
                cached = nil
            }
            guard activeOwner() != nil else { return }
            if let cached {
                let decoded = await AvatarImage.decodeWithDigest(cached)
                guard activeOwner() != nil else { return }
                if let image = decoded.image {
                    setAvatarImage(image, digest: decoded.digest, for: url)
                }
            }
        }
        guard let refreshOwner = activeOwner() else { return }
        do {
            let fresh = try await request.read(refreshOwner, url, true)
            guard activeOwner() != nil else { return }
            if let fresh {
                let digest = await AvatarImage.digest(fresh)
                guard activeOwner() != nil else { return }
                if avatarSlots[url]?.image == nil || imageDigests[url] != digest {
                    let image = await AvatarImage.decode(fresh)
                    guard activeOwner() != nil else { return }
                    setAvatarImage(image, digest: image == nil ? nil : digest, for: url)
                }
            } else if avatarSlots[url]?.image != nil {
                setAvatarImage(nil, digest: nil, for: url)
            }
        } catch is CancellationError {
            return
        } catch { /* Keep a decoded image available when the refresh is offline. */ }
        if activeOwner() != nil {
            avatarAfter[url] = ContinuousClock.now.advanced(by: .seconds(avatarSlots[url]?.image == nil ? 60 : 600))
        }
    }
}

extension SessionModel {
    func personName(_ account: String) -> String {
        people.people[account]?.name ?? accountIdentities[account]?.name ?? String(account.prefix(8))
    }
}

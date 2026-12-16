import ImageIO
import SwiftUI
@preconcurrency import DMsgCore

/// Small previews of images in the library, held in memory until the workspace
/// locks. One file is opened at a time, and only for as long as it takes to read.
@MainActor
final class ThumbnailStore {
    private static let maxBytes: UInt64 = 20 * 1024 * 1024
    private static let maxConcurrent = 4
    private let cache: NSCache<NSString, UIImage> = {
        let cache = NSCache<NSString, UIImage>()
        cache.countLimit = 300
        cache.totalCostLimit = 48 * 1024 * 1024
        return cache
    }()
    private var generation: UInt64 = 0
    private var activeWorkers = 0
    private var waiters: [(id: UUID, continuation: CheckedContinuation<Bool, Never>)] = []
    private var inflight: [NSString: Task<UIImage?, Never>] = [:]

    static func supports(_ file: LibraryFile) -> Bool {
        file.canOpen && file.mime.hasPrefix("image/") && file.size <= maxBytes
    }

    func cached(_ file: LibraryFile) -> UIImage? { cache.object(forKey: Self.key(file)) }

    func image(for file: LibraryFile, model: SessionModel) async -> UIImage? {
        let cacheKey = Self.key(file)
        if let hit = cache.object(forKey: cacheKey) { return hit }
        guard Self.supports(file), model.unlocked, !model.concealed else { return nil }
        let current = generation
        // A read whose first viewer left is cancelled: start a new one instead of
        // inheriting its empty result, unless the store was reset for lock/switch.
        if let existing = inflight[cacheKey], !existing.isCancelled {
            let image = await existing.value
            if image != nil || !existing.isCancelled || Task.isCancelled || generation != current { return image }
            return await self.image(for: file, model: model)
        }
        let work = Task<UIImage?, Never> { [weak self] in
            guard let self, await self.acquireSlot() else { return nil }
            defer { self.releaseSlot() }
            guard !Task.isCancelled, self.generation == current else { return nil }
            return await self.read(file, model: model, generation: current)
        }
        inflight[cacheKey] = work
        let image = await withTaskCancellationHandler { await work.value } onCancel: { work.cancel() }
        if inflight[cacheKey] == work { inflight.removeValue(forKey: cacheKey) }
        return image
    }

    func reset() {
        generation &+= 1
        cache.removeAllObjects()
        for task in inflight.values { task.cancel() }
        inflight.removeAll()
        let pending = waiters
        waiters.removeAll()
        for entry in pending { entry.continuation.resume(returning: false) }
    }

    private func acquireSlot() async -> Bool {
        if Task.isCancelled { return false }
        if activeWorkers < Self.maxConcurrent {
            activeWorkers += 1
            return true
        }
        let waiterID = UUID()
        let acquired = await withTaskCancellationHandler {
            await withCheckedContinuation { (continuation: CheckedContinuation<Bool, Never>) in
                if Task.isCancelled {
                    continuation.resume(returning: false)
                } else if activeWorkers < Self.maxConcurrent {
                    activeWorkers += 1
                    continuation.resume(returning: true)
                } else {
                    waiters.append((waiterID, continuation))
                }
            }
        } onCancel: {
            Task { @MainActor [weak self] in
                guard let self, let index = self.waiters.firstIndex(where: { $0.id == waiterID }) else { return }
                let removed = self.waiters.remove(at: index)
                removed.continuation.resume(returning: false)
            }
        }
        if acquired && Task.isCancelled {
            releaseSlot()
            return false
        }
        return acquired
    }

    private func releaseSlot() {
        if !waiters.isEmpty {
            let next = waiters.removeFirst()
            next.continuation.resume(returning: true)
        } else {
            activeWorkers = max(0, activeWorkers - 1)
        }
    }

    private static func imageCost(_ image: UIImage) -> Int {
        guard let cg = image.cgImage else { return 256 * 1024 }
        return max(1, cg.bytesPerRow * cg.height)
    }

    private func read(_ file: LibraryFile, model: SessionModel, generation current: UInt64) async -> UIImage? {
        guard generation == current, model.unlocked, !model.concealed else { return nil }
        if let hit = cached(file) { return hit }
        #if DEBUG
        if model.uiTesting {
            let image = UIGraphicsImageRenderer(size: CGSize(width: 240, height: 160)).image { context in
                NativeTheme.forest.setFill(); context.fill(context.format.bounds)
            }
            cache.setObject(image, forKey: Self.key(file), cost: Self.imageCost(image))
            return image
        }
        #endif
        struct Opened: Decodable { let path: String; let nonce: String }
        guard let engine = model.engine else { return nil }
        let stamp = model.epoch
        guard let result = try? await coreOperation({ try await engine.openFile(id: file.id, version: file.current, operation: $0) }),
              let opened = try? CoreJSON.decode(Opened.self, from: result.json) else { return nil }
        guard generation == current, stamp == model.epoch, model.unlocked, !model.concealed, !Task.isCancelled else {
            try? await engine.closeFile(nonce: opened.nonce)
            return nil
        }
        let image = await Self.downsample(URL(fileURLWithPath: opened.path))
        try? await engine.closeFile(nonce: opened.nonce)
        guard generation == current, stamp == model.epoch, model.unlocked, !model.concealed, let image else { return nil }
        cache.setObject(image, forKey: Self.key(file), cost: Self.imageCost(image))
        return image
    }

    private nonisolated static func downsample(_ url: URL) async -> UIImage? {
        let options: [CFString: Any] = [kCGImageSourceCreateThumbnailFromImageAlways: true,
                                        kCGImageSourceCreateThumbnailWithTransform: true,
                                        kCGImageSourceShouldCacheImmediately: true,
                                        kCGImageSourceThumbnailMaxPixelSize: 640]
        guard let source = CGImageSourceCreateWithURL(url as CFURL, nil),
              let image = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary) else { return nil }
        return UIImage(cgImage: image)
    }

    private static func key(_ file: LibraryFile) -> NSString { "\(file.id):\(file.current)" as NSString }
}

/// The image's preview, or nothing while there is none to show.
struct LibraryThumbnail: View {
    let file: LibraryFile
    var contentMode: ContentMode = .fill
    @Environment(SessionModel.self) private var model
    @State private var image: UIImage?

    var body: some View {
        Group {
            if let image { Image(uiImage: image).resizable().aspectRatio(contentMode: contentMode).accessibilityHidden(true) }
            else { Color.clear }
        }.task(id: "\(file.id):\(file.current):\(model.viewGeneration):\(model.concealed)") {
            guard !model.concealed else { return }
            image = model.thumbnails.cached(file)
            if image == nil { image = await model.thumbnails.image(for: file, model: model) }
        }
    }
}

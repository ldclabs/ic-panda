import Foundation
import ImageIO
import UniformTypeIdentifiers

/// A Photos representation is temporary. A Files share can instead supply a security-scoped URL.
@MainActor
struct IncomingAttachment {
    let provider: NSItemProvider

    struct Details: Sendable {
        let name: String
        var size: Int?
        var image: CGImage?
    }

    private var fileType: UTType? {
        let hasURL = provider.hasItemConformingToTypeIdentifier(UTType.url.identifier)
        return provider.registeredContentTypes.first {
            $0.conforms(to: .data) && !$0.conforms(to: .url) &&
                (!$0.conforms(to: .plainText) || (!hasURL && provider.suggestedName != nil))
        }
    }

    var name: String {
        provider.suggestedName ?? provider.registeredContentTypes.first?.localizedDescription ?? String(localized: "File")
    }

    private var hasFile: Bool { provider.hasItemConformingToTypeIdentifier(UTType.fileURL.identifier) || fileType != nil }

    nonisolated static func fileDetails(_ url: URL, _ name: String) throws -> Details {
        let size = try url.resourceValues(forKeys: [.fileSizeKey]).fileSize
        let type = UTType(filenameExtension: (name as NSString).pathExtension)
        var image: CGImage?
        if type?.conforms(to: .image) == true,
           let source = CGImageSourceCreateWithURL(url as CFURL, [kCGImageSourceShouldCache: false] as CFDictionary) {
            image = CGImageSourceCreateThumbnailAtIndex(source, 0, [
                kCGImageSourceCreateThumbnailFromImageAlways: true,
                kCGImageSourceCreateThumbnailWithTransform: true,
                kCGImageSourceThumbnailMaxPixelSize: 480,
            ] as CFDictionary)
        }
        return Details(name: name, size: size, image: image)
    }

    @discardableResult
    func stage(in storage: IncomingShares, batch: String? = nil, position: Int? = nil) async throws -> IncomingShare {
        if hasFile {
            return try await withFile { try storage.stage($0, name: $1, batch: batch, position: position) }
        } else {
            let type: UTType = provider.hasItemConformingToTypeIdentifier(UTType.url.identifier) ? .url : .plainText
            return try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<IncomingShare, Error>) in
                provider.loadItem(forTypeIdentifier: type.identifier) { value, error in
                    continuation.resume(with: Result {
                        let encoded = (value as? Data).flatMap { data in
                            if type == .url { return URL(dataRepresentation: data, relativeTo: nil)?.absoluteString }
                            return String(data: data, encoding: .utf8)
                        }
                        guard let text = (value as? URL)?.absoluteString ?? (value as? String) ?? encoded else {
                            throw error ?? CocoaError(.fileReadUnknown)
                        }
                        return try storage.stageText(text, batch: batch, position: position)
                    })
                }
            }
        }
    }

    private func withFile<T: Sendable>(_ read: @escaping @Sendable (URL, String) throws -> T) async throws -> T {
        if provider.hasItemConformingToTypeIdentifier(UTType.fileURL.identifier) {
            return try await withCheckedThrowingContinuation { continuation in
                provider.loadItem(forTypeIdentifier: UTType.fileURL.identifier) { value, error in
                    continuation.resume(with: Result {
                        let url = value as? URL ?? (value as? Data).flatMap { URL(dataRepresentation: $0, relativeTo: nil) }
                        guard let url, url.isFileURL else { throw error ?? CocoaError(.fileReadUnknown) }
                        let access = url.startAccessingSecurityScopedResource()
                        defer { if access { url.stopAccessingSecurityScopedResource() } }
                        return try read(url, url.lastPathComponent)
                    })
                }
            }
        }
        guard let type = fileType else { throw CocoaError(.fileReadUnsupportedScheme) }
        let suggested = provider.suggestedName.flatMap { name -> String? in
            guard !name.isEmpty, name == (name as NSString).lastPathComponent, !name.contains("\\"), name != ".", name != ".." else { return nil }
            return name
        }
        return try await withCheckedThrowingContinuation { continuation in
            provider.loadFileRepresentation(forTypeIdentifier: type.identifier) { url, error in
                continuation.resume(with: Result {
                    guard let url else { throw error ?? CocoaError(.fileReadUnknown) }
                    var name = suggested ?? url.lastPathComponent
                    if (name as NSString).pathExtension.isEmpty, let ext = type.preferredFilenameExtension {
                        name += "." + ext
                    }
                    return try read(url, name)
                })
            }
        }
    }
}

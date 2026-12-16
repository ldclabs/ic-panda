import CryptoKit
import ImageIO
import UIKit

/// Decode only the pixels the header can display, off the main actor.
enum AvatarImage {
    static func decode(_ bytes: Data?) async -> UIImage? {
        guard let bytes else { return nil }
        let image = await Task.detached(priority: .utility) { () -> CGImage? in
            decodeCGImage(bytes)
        }.value
        return image.map(UIImage.init(cgImage:))
    }

    static func digest(_ bytes: Data) async -> SHA256.Digest {
        await Task.detached(priority: .utility) { SHA256.hash(data: bytes) }.value
    }

    static func decodeWithDigest(_ bytes: Data) async -> (image: UIImage?, digest: SHA256.Digest) {
        let (cgImage, digest) = await Task.detached(priority: .utility) {
            (decodeCGImage(bytes), SHA256.hash(data: bytes))
        }.value
        return (cgImage.map(UIImage.init(cgImage:)), digest)
    }

    private static func decodeCGImage(_ bytes: Data) -> CGImage? {
        guard let source = CGImageSourceCreateWithData(bytes as CFData, [kCGImageSourceShouldCache: false] as CFDictionary) else { return nil }
        return CGImageSourceCreateThumbnailAtIndex(source, 0, [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: 180,
            kCGImageSourceShouldCacheImmediately: true,
        ] as CFDictionary)
    }
}

extension AvatarImage {
    static func prepare(_ url: URL) async throws -> Data {
        try await Task.detached(priority: .utility) {
            guard let source = CGImageSourceCreateWithURL(url as CFURL, [kCGImageSourceShouldCache: false] as CFDictionary),
                  let image = CGImageSourceCreateThumbnailAtIndex(source, 0, [
                    kCGImageSourceCreateThumbnailFromImageAlways: true,
                    kCGImageSourceCreateThumbnailWithTransform: true,
                    kCGImageSourceThumbnailMaxPixelSize: 512,
                    kCGImageSourceShouldCacheImmediately: true,
                  ] as CFDictionary) else { throw CocoaError(.fileReadCorruptFile) }
            let data = NSMutableData()
            guard let output = CGImageDestinationCreateWithData(data, "public.jpeg" as CFString, 1, nil) else { throw CocoaError(.coderInvalidValue) }
            CGImageDestinationAddImage(output, image, [kCGImageDestinationLossyCompressionQuality: 0.85] as CFDictionary)
            guard CGImageDestinationFinalize(output), data.length <= 512 * 1024 else { throw CocoaError(.fileReadTooLarge) }
            return data as Data
        }.value
    }
}

import Foundation
@preconcurrency import DMsgCore

/// One definition of how the app reads Rust core snapshots (snake_case keys) and
/// encodes its own JSON. Each call returns a fresh coder.
enum CoreJSON {
    static func decoder() -> JSONDecoder {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return decoder
    }

    static func encoder(sortedKeys: Bool = false) -> JSONEncoder {
        let encoder = JSONEncoder()
        if sortedKeys { encoder.outputFormatting = [.sortedKeys] }
        return encoder
    }

    static func decode<T: Decodable>(_ type: T.Type = T.self, from json: String) throws -> T {
        try decoder().decode(T.self, from: Data(json.utf8))
    }

    static func decodeInBackground<T: Decodable & Sendable>(_ type: T.Type = T.self, from json: String) async throws -> T {
        try await Task.detached(priority: .userInitiated) {
            try CoreJSON.decode(T.self, from: json)
        }.value
    }
}

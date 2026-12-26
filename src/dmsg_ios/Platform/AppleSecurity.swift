import CryptoKit
import Foundation
import LocalAuthentication
import Security
@preconcurrency import DMsgCore

/// Wire framing and hybrid combiner for Secure Enclave P-256 + ML-KEM-768 keys.
enum SeHybridCodec {
    static let handleMagic = Data([0x44, 0x53, 0x45, 0x02])
    static let contextVersion: UInt8 = 2
    static let p256PublicBytes = 65
    static let mlkem768CiphertextBytes = 1088
    static let hybridContextBytes = 1 + p256PublicBytes + mlkem768CiphertextBytes
    private static let domain = Data("dmsg/se-hybrid-v1".utf8)

    static func encodeHandle(p256: Data, mlkem: Data) throws -> Data {
        guard !p256.isEmpty, p256.count <= 2048, !mlkem.isEmpty, mlkem.count <= 4096 else {
            throw MobileError.Failure(code: "INTEGRITY_FAILED")
        }
        var out = Data(capacity: 8 + p256.count + mlkem.count)
        out.append(handleMagic)
        var pLen = UInt16(p256.count).bigEndian
        var mLen = UInt16(mlkem.count).bigEndian
        withUnsafeBytes(of: &pLen) { out.append(contentsOf: $0) }
        withUnsafeBytes(of: &mLen) { out.append(contentsOf: $0) }
        out.append(p256)
        out.append(mlkem)
        return out
    }

    static func decodeHandle(_ data: Data) throws -> (p256: Data, mlkem: Data) {
        guard data.count >= 8, data.prefix(4) == handleMagic else {
            throw MobileError.Failure(code: "INTEGRITY_FAILED")
        }
        let base = data.startIndex
        let pLen = Int(UInt16(data[base + 4]) << 8 | UInt16(data[base + 5]))
        let mLen = Int(UInt16(data[base + 6]) << 8 | UInt16(data[base + 7]))
        guard pLen > 0, pLen <= 2048, mLen > 0, mLen <= 4096, data.count == 8 + pLen + mLen else {
            throw MobileError.Failure(code: "INTEGRITY_FAILED")
        }
        let pStart = base + 8
        let mStart = pStart + pLen
        return (Data(data[pStart..<mStart]), Data(data[mStart..<(mStart + mLen)]))
    }

    static func encodeContext(p256Public: Data, mlkemCiphertext: Data) throws -> Data {
        guard p256Public.count == p256PublicBytes, p256Public.first == 4,
              mlkemCiphertext.count == mlkem768CiphertextBytes else {
            throw MobileError.Failure(code: "INTEGRITY_FAILED")
        }
        var out = Data(capacity: hybridContextBytes)
        out.append(contextVersion)
        out.append(p256Public)
        out.append(mlkemCiphertext)
        return out
    }

    static func decodeContext(_ data: Data) throws -> (p256Public: Data, mlkemCiphertext: Data) {
        guard data.count == hybridContextBytes, data.first == contextVersion else {
            throw MobileError.Failure(code: "INTEGRITY_FAILED")
        }
        let pStart = data.startIndex + 1
        let mStart = pStart + p256PublicBytes
        let p256 = Data(data[pStart..<mStart])
        guard p256.first == 4 else { throw MobileError.Failure(code: "INTEGRITY_FAILED") }
        return (p256, Data(data[mStart..<(mStart + mlkem768CiphertextBytes)]))
    }

    static func combine(mlkemSecret: SymmetricKey, p256Secret: SharedSecret,
                        p256Public: Data, mlkemCiphertext: Data) -> Data {
        var hasher = SHA256()
        hasher.update(data: domain)
        mlkemSecret.withUnsafeBytes { hasher.update(bufferPointer: $0) }
        p256Secret.withUnsafeBytes { hasher.update(bufferPointer: $0) }
        hasher.update(data: p256Public)
        hasher.update(data: mlkemCiphertext)
        return Data(hasher.finalize())
    }
}

/// Callbacks run on Rust worker queues. The mutex protects only the active
/// prompt reference; it is never held while waiting for user interaction.
final class AppleSecurity: Platform, @unchecked Sendable {
    /// Remembers only success: a passing enclave failure must not leave new keys on P-256 until a restart.
    private final class HybridProbe: @unchecked Sendable {
        private let lock = NSLock()
        private var verified = false
        func isSupported() -> Bool {
            guard SecureEnclave.isAvailable else { return false }
            if #available(iOS 26.0, *) {
                if lock.withLock({ verified }) { return true }
                if (try? SecureEnclave.MLKEM768.PrivateKey.generate()) != nil {
                    lock.withLock { verified = true }
                    return true
                }
            }
            return false
        }
    }
    private static let hybridProbe = HybridProbe()

    private static func supportsHybrid() -> Bool { hybridProbe.isSupported() }
    private let service: String
    private let notificationWorkspace: URL?
    private let mutex = NSLock()
    private var active: LAContext?
    private var authorization: UInt64?
    private var nextAuthorization: UInt64 = 0
    private final class PreparedSigning {
        let reason: String, only: Bool, handle: Data, message: Data
        let context = LAContext()
        let deadline = DispatchTime.now().uptimeNanoseconds + 90_000_000_000
        var started = false
        init(reason: String, only: Bool, handle: Data, message: Data) {
            self.reason = reason; self.only = only; self.handle = handle; self.message = message
            context.touchIDAuthenticationAllowableReuseDuration = 0
        }
    }
    private var prepared: [UInt64: PreparedSigning] = [:]
    private var cachedNotificationNamespace: String?

    init(installation: String, environment: String = "production", notificationWorkspace: URL? = nil,
         signingPrefix: String? = nil) throws {
        service = "\(Bundle.main.bundleIdentifier ?? "net.dmsg.ios").\(environment).\(installation)"
        self.notificationWorkspace = notificationWorkspace
        let prefix = try signingPrefix ?? KeychainMigration.signingPrefix()
        if prefix == KeychainMigration.originalPrefix {
            try KeychainMigration.move(service: service,
                from: prefix + (Bundle.main.bundleIdentifier ?? "net.dmsg.ios"), to: KeychainMigration.mainGroup)
        }
        // On an in-place update the destination Keychain keeps the receipt
        // written by the bridge. Check it before opening an existing workspace.
        let receipt = "dmsg:keychain:app-group:v1"
        let expected = Data(installation.utf8)
        let saved: Data?
        do { saved = try readRaw(receipt) }
        catch let statusError as KeychainStatusError { throw KeychainMigration.Failure.unavailable(statusError.status) }
        catch { throw KeychainMigration.Failure.unavailable(errSecNotAvailable) }
        if let saved {
            guard saved == expected else { throw KeychainMigration.Failure.preparationMissing }
            return
        }
        if prefix != KeychainMigration.originalPrefix, let notificationWorkspace,
           try !FileManager.default.contentsOfDirectory(atPath: notificationWorkspace.path).isEmpty {
            throw KeychainMigration.Failure.preparationMissing
        }
        // A fresh installation can show the welcome screen without a device passcode.
        do { try writeRaw(receipt, secret: expected, accessibility: kSecAttrAccessibleWhenUnlockedThisDeviceOnly) }
        catch let statusError as KeychainStatusError { throw KeychainMigration.Failure.unavailable(statusError.status) }
        catch { throw KeychainMigration.Failure.unavailable(errSecNotAvailable) }
    }

    private func query(_ name: String) -> [String: Any] {
        [kSecClass as String: kSecClassGenericPassword,
         kSecAttrService as String: service, kSecAttrAccount as String: name,
         kSecAttrAccessGroup as String: KeychainMigration.mainGroup,
         kSecAttrSynchronizable as String: false]
    }

    func get(name: String) throws -> Data? {
        try read(notificationName(name))
    }

    private struct KeychainStatusError: Error { let status: OSStatus }

    private func readRaw(_ name: String) throws -> Data? {
        var query = query(name)
        query[kSecReturnData as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        var result: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        if status == errSecItemNotFound { return nil }
        guard status == errSecSuccess, let data = result as? Data else { throw KeychainStatusError(status: status) }
        return data
    }

    private func read(_ name: String) throws -> Data? {
        do { return try readRaw(name) }
        catch let statusError as KeychainStatusError { throw failure(statusError.status) }
    }

    func set(name: String, secret: Data) throws {
        try write(notificationName(name), secret: secret)
    }

    private func writeRaw(_ name: String, secret: Data, accessibility: CFString = kSecAttrAccessibleWhenPasscodeSetThisDeviceOnly) throws {
        let attributes: [String: Any] = [kSecValueData as String: secret,
            kSecAttrAccessible as String: accessibility]
        let status = SecItemUpdate(query(name) as CFDictionary, attributes as CFDictionary)
        if status == errSecItemNotFound {
            let addStatus = SecItemAdd(query(name).merging(attributes) { _, value in value } as CFDictionary, nil)
            guard addStatus == errSecSuccess else { throw KeychainStatusError(status: addStatus) }
        } else if status != errSecSuccess { throw KeychainStatusError(status: status) }
    }

    private func write(_ name: String, secret: Data, accessibility: CFString = kSecAttrAccessibleWhenPasscodeSetThisDeviceOnly) throws {
        do { try writeRaw(name, secret: secret, accessibility: accessibility) }
        catch let statusError as KeychainStatusError { throw failure(statusError.status) }
    }

    func delete(name: String) throws {
        let status = SecItemDelete(query(try notificationName(name)) as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else { throw failure(status) }
    }

    // The shared core separates desktop workspaces by hashing their absolute
    // paths. iOS moves its container during updates. This Keychain service is
    // already scoped to a persisted installation UUID and deployment, so pin
    // one notification namespace here, including receivers and pending revokes.
    private static let notificationNamespace = "dmsg:notifications:namespace"

    private static func notificationParts(_ name: String) -> (namespace: String, suffix: String)? {
        let parts = name.split(separator: ":", maxSplits: 3, omittingEmptySubsequences: false)
        guard parts.count == 4, parts[0] == "dmsg", parts[1] == "notifications",
              parts[2].count == 64, parts[2].utf8.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) }),
              !parts[3].isEmpty else { return nil }
        return (String(parts[2]), String(parts[3]))
    }

    private func notificationName(_ name: String) throws -> String {
        guard let parts = Self.notificationParts(name) else { return name }
        if let cached = mutex.withLock({ cachedNotificationNamespace }) {
            return "dmsg:notifications:\(cached):\(parts.suffix)"
        }
        let namespace: String
        if let notificationWorkspace {
            namespace = try prepareNotificationStorage(workspace: notificationWorkspace)
        } else {
            namespace = try read(Self.notificationNamespace).flatMap { String(data: $0, encoding: .utf8) } ?? "ios"
        }
        mutex.withLock { cachedNotificationNamespace = namespace }
        return "dmsg:notifications:\(namespace):\(parts.suffix)"
    }

    /// Recover the original key on notification access, even if previous
    /// retries created newer keys in other container namespaces. The saved
    /// installation digest identifies the key the remote APNs owner accepted.
    /// Failure affects notifications only, never opening the local workspace.
    private func prepareNotificationStorage(workspace: URL) throws -> String {
        if let existing = try read(Self.notificationNamespace).flatMap({ String(data: $0, encoding: .utf8) }) {
            return existing
        }
        struct Runtime: Decodable { let installation: String }
        let path = workspace.appending(path: "notification-runtime.json")
        var namespace = "ios"
        if FileManager.default.fileExists(atPath: path.path) {
            let runtime = try JSONDecoder().decode(Runtime.self, from: Data(contentsOf: path))
            if !runtime.installation.isEmpty {
                var lookup = query("")
                lookup.removeValue(forKey: kSecAttrAccount as String)
                lookup[kSecReturnAttributes as String] = true
                lookup[kSecMatchLimit as String] = kSecMatchLimitAll
                var result: CFTypeRef?
                let status = SecItemCopyMatching(lookup as CFDictionary, &result)
                guard status == errSecSuccess || status == errSecItemNotFound else { throw failure(status) }
                for item in result as? [[String: Any]] ?? [] {
                    guard let name = item[kSecAttrAccount as String] as? String,
                          let parts = Self.notificationParts(name), parts.suffix == "installation",
                          let seed = try read(name),
                          let key = try? Curve25519.Signing.PrivateKey(rawRepresentation: seed) else { continue }
                    let digest = SHA256.hash(data: key.publicKey.rawRepresentation).map { String(format: "%02x", $0) }.joined()
                    if digest == runtime.installation { namespace = parts.namespace; break }
                }
            }
        }
        // Pin the namespace without copying keys or exposing them to the UI.
        try write(Self.notificationNamespace, secret: Data(namespace.utf8))
        return namespace
    }

    func presence() -> UInt8 {
        guard SecureEnclave.isAvailable else { return 0 }
        let context = LAContext()
        if context.canEvaluatePolicy(.deviceOwnerAuthenticationWithBiometrics, error: nil) { return 2 }
        return context.canEvaluatePolicy(.deviceOwnerAuthentication, error: nil) ? 1 : 0
    }

    func hardwareTier() -> String? {
        guard presence() != 0 else { return nil }
        return Self.supportsHybrid() ? "se-hybrid-v1" : "se-p256-v1"
    }

    func biometryState() -> Data? {
        let context = LAContext()
        guard context.canEvaluatePolicy(.deviceOwnerAuthenticationWithBiometrics, error: nil),
              let state = context.domainState.biometry.stateHash else { return nil }
        return Data(SHA256.hash(data: state))
    }

    private func access(_ biometryOnly: Bool) throws -> SecAccessControl {
        if biometryOnly && biometryState() == nil { throw MobileError.Failure(code: "HARDWARE_UNAVAILABLE") }
        guard let access = SecAccessControlCreateWithFlags(nil,
            kSecAttrAccessibleWhenPasscodeSetThisDeviceOnly,
            biometryOnly ? [.privateKeyUsage, .biometryCurrentSet] : [.privateKeyUsage, .userPresence], nil)
        else { throw MobileError.Failure(code: "HARDWARE_UNAVAILABLE") }
        return access
    }

    func supportsBiometryOnly() -> Bool { biometryState() != nil }

    func authorizeKeys(reason: String, biometryOnly: Bool, handles: [Data]) throws -> UInt64 {
        guard !handles.isEmpty, handles.count <= 2 else { throw MobileError.Failure(code: "INTEGRITY_FAILED") }
        return try authorize(reason: reason, biometryOnly: biometryOnly)
    }

    func prepareSignature(reason: String, biometryOnly: Bool, handle: Data, message: Data) throws -> UInt64 {
        guard !handle.isEmpty, message.count == 32 else { throw MobileError.Failure(code: "INTEGRITY_FAILED") }
        guard SecureEnclave.isAvailable else { throw MobileError.Failure(code: "HARDWARE_UNAVAILABLE") }
        let now = DispatchTime.now().uptimeNanoseconds
        let item = PreparedSigning(reason: reason, only: biometryOnly, handle: handle, message: message)
        var expiredContexts: [LAContext] = []
        mutex.lock()
        for (key, existing) in prepared where existing.deadline <= now {
            prepared.removeValue(forKey: key)
            expiredContexts.append(existing.context)
        }
        guard prepared.count < 64 else {
            mutex.unlock()
            for context in expiredContexts { context.invalidate() }
            throw MobileError.Failure(code: "QUOTA_EXCEEDED")
        }
        nextAuthorization &+= 1
        prepared[nextAuthorization] = item
        let token = nextAuthorization
        mutex.unlock()
        for context in expiredContexts { context.invalidate() }
        return token
    }

    func signPrepared(preparation token: UInt64) throws -> Data {
        mutex.lock(); let item = prepared[token]; mutex.unlock()
        guard let item else { throw MobileError.Failure(code: "CANCELLED") }
        defer { releasePrepared(preparation: token) }
        do {
            let context = try authenticate(reason: explanation(item.reason), operation: .useKeySign, biometryOnly: item.only, preparation: token)
            let key = try load { try SecureEnclave.P256.Signing.PrivateKey(dataRepresentation: item.handle, authenticationContext: context) }
            let signature = try key.signature(for: item.message).rawRepresentation
            mutex.lock(); let current = prepared[token] === item && active === context && DispatchTime.now().uptimeNanoseconds < item.deadline; mutex.unlock()
            guard current else { throw MobileError.Failure(code: "CANCELLED") }
            return signature
        } catch { throw mapped(error) }
    }

    func releasePrepared(preparation token: UInt64) {
        mutex.lock()
        let item = prepared.removeValue(forKey: token)
        if let item, active === item.context { active = nil; authorization = nil }
        mutex.unlock()
        item?.context.invalidate()
    }

    func createSecret(biometryOnly: Bool) throws -> HardwareSecret {
        guard SecureEnclave.isAvailable else { throw MobileError.Failure(code: "HARDWARE_UNAVAILABLE") }
        let control = try access(biometryOnly)
        if #available(iOS 26.0, *), Self.supportsHybrid() {
            do {
                let mlkem = try SecureEnclave.MLKEM768.PrivateKey(accessControl: control)
                let p256 = try SecureEnclave.P256.KeyAgreement.PrivateKey(accessControl: control)
                let ephemeral = P256.KeyAgreement.PrivateKey()
                let p256Shared = try ephemeral.sharedSecretFromKeyAgreement(with: p256.publicKey)
                let kemResult = try mlkem.publicKey.encapsulate()
                let p256Public = ephemeral.publicKey.x963Representation
                let handle = try SeHybridCodec.encodeHandle(p256: p256.dataRepresentation, mlkem: mlkem.dataRepresentation)
                let context = try SeHybridCodec.encodeContext(p256Public: p256Public, mlkemCiphertext: kemResult.encapsulated)
                let secret = SeHybridCodec.combine(mlkemSecret: kemResult.sharedSecret, p256Secret: p256Shared, p256Public: p256Public, mlkemCiphertext: kemResult.encapsulated)
                return HardwareSecret(handle: handle, context: context, secret: secret)
            } catch {
                throw mapped(error)
            }
        }
        do {
            let key = try SecureEnclave.P256.KeyAgreement.PrivateKey(accessControl: control)
            let peer = P256.KeyAgreement.PrivateKey()
            let shared = try peer.sharedSecretFromKeyAgreement(with: key.publicKey)
            return HardwareSecret(handle: key.dataRepresentation, context: peer.publicKey.x963Representation,
                             secret: shared.withUnsafeBytes { Data($0) })
        } catch { throw mapped(error) }
    }

    func openSecret(handle: Data, context: Data, biometryOnly: Bool) throws -> Data {
        if context.count == SeHybridCodec.hybridContextBytes && context.first == SeHybridCodec.contextVersion {
            guard #available(iOS 26.0, *) else { throw MobileError.Failure(code: "INTEGRITY_FAILED") }
            let (p256Handle, mlkemHandle) = try SeHybridCodec.decodeHandle(handle)
            let (p256Public, mlkemCiphertext) = try SeHybridCodec.decodeContext(context)
            let auth = try authenticate(reason: String(localized: "Unlock your dMsg workspace"), operation: .useKeyKeyExchange, biometryOnly: biometryOnly)
            defer { finish(auth) }
            do {
                let p256Key = try load { try SecureEnclave.P256.KeyAgreement.PrivateKey(dataRepresentation: p256Handle, authenticationContext: auth) }
                let peer = try P256.KeyAgreement.PublicKey(x963Representation: p256Public)
                let p256Shared = try p256Key.sharedSecretFromKeyAgreement(with: peer)
                let mlkemKey = try load { try SecureEnclave.MLKEM768.PrivateKey(dataRepresentation: mlkemHandle, authenticationContext: auth) }
                let mlkemShared = try mlkemKey.decapsulate(mlkemCiphertext)
                return SeHybridCodec.combine(mlkemSecret: mlkemShared, p256Secret: p256Shared, p256Public: p256Public, mlkemCiphertext: mlkemCiphertext)
            } catch { throw mapped(error) }
        }
        let peer = context
        guard !handle.isEmpty, peer.count == 65, peer.first == 4 else { throw MobileError.Failure(code: "INTEGRITY_FAILED") }
        let auth = try authenticate(reason: String(localized: "Unlock your dMsg workspace"), operation: .useKeyKeyExchange, biometryOnly: biometryOnly)
        defer { finish(auth) }
        do {
            let key = try load { try SecureEnclave.P256.KeyAgreement.PrivateKey(dataRepresentation: handle, authenticationContext: auth) }
            let peer = try P256.KeyAgreement.PublicKey(x963Representation: peer)
            return try key.sharedSecretFromKeyAgreement(with: peer).withUnsafeBytes { Data($0) }
        } catch { throw mapped(error) }
    }

    func createSigning(biometryOnly: Bool) throws -> SigningKey {
        guard SecureEnclave.isAvailable else { throw MobileError.Failure(code: "HARDWARE_UNAVAILABLE") }
        do {
            let key = try SecureEnclave.P256.Signing.PrivateKey(accessControl: access(biometryOnly))
            let publicKey = key.publicKey.x963Representation
            guard publicKey.count == 65, publicKey.first == 4, let last = publicKey.last else {
                throw MobileError.Failure(code: "INTEGRITY_FAILED")
            }
            var compressed = Data([2 | (last & 1)])
            compressed.append(publicKey.dropFirst().prefix(32))
            return SigningKey(publicKey: compressed, handle: key.dataRepresentation)
        } catch { throw mapped(error) }
    }

    // CryptoKit's dataRepresentation is the wrapped key itself. There is no
    // separately named Keychain item to delete when the core drops this handle.
    func deleteSigning(handle: Data) throws {}

    /// A key that never asks for the person and works once the iPhone has
    /// been unlocked after it started: it shows only that a workspace still
    /// runs on the iPhone that made it. Requires device authentication to be
    /// configured so passcode-less demo/test devices stay on the login-only
    /// compatibility path instead of creating an anchor they cannot bind.
    func createAnchor() throws -> SigningKey {
        guard SecureEnclave.isAvailable, presence() != 0,
              let access = SecAccessControlCreateWithFlags(nil, kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly, [.privateKeyUsage], nil)
        else { throw MobileError.Failure(code: "HARDWARE_UNAVAILABLE") }
        do {
            let key = try SecureEnclave.P256.Signing.PrivateKey(accessControl: access)
            return SigningKey(publicKey: key.publicKey.x963Representation, handle: key.dataRepresentation)
        } catch { throw MobileError.Failure(code: "HARDWARE_UNAVAILABLE") }
    }

    /// Load a key this iPhone's enclave wrapped. CryptoKit answers alike for a
    /// key of another iPhone and for an enclave that is only busy or locked,
    /// so a key counts as lost only while the enclave makes a new one and
    /// still refuses this one; otherwise it may load later.
    private func load<Key>(_ open: () throws -> Key) throws -> Key {
        if let key = try? open() { return key }
        guard (try? SecureEnclave.P256.Signing.PrivateKey()) != nil else {
            throw MobileError.Failure(code: "HARDWARE_UNAVAILABLE")
        }
        do { return try open() }
        catch let error as LAError { throw mapped(error) }
        catch { throw MobileError.Failure(code: "INTEGRITY_FAILED") }
    }

    /// Sign with an anchor, asking nothing; a handle this iPhone's enclave
    /// cannot open is another iPhone's.
    func signAnchor(handle: Data, message: Data) throws -> Data {
        guard SecureEnclave.isAvailable else { throw MobileError.Failure(code: "HARDWARE_UNAVAILABLE") }
        guard !handle.isEmpty, !message.isEmpty, message.count <= 512 else { throw MobileError.Failure(code: "INTEGRITY_FAILED") }
        let context = LAContext()
        context.interactionNotAllowed = true
        let key = try load { try SecureEnclave.P256.Signing.PrivateKey(dataRepresentation: handle, authenticationContext: context) }
        do { return try key.signature(for: message).rawRepresentation }
        catch { throw MobileError.Failure(code: "HARDWARE_UNAVAILABLE") }
    }

    /// The context belongs to exactly one Rust decision. It stays usable only
    /// until that decision drops its private authorization or the session ends.
    func authorize(reason: String, biometryOnly: Bool) throws -> UInt64 {
        let context = try authenticate(reason: explanation(reason), operation: .useKeySign, biometryOnly: biometryOnly)
        mutex.lock()
        guard active === context else { mutex.unlock(); context.invalidate(); throw MobileError.Failure(code: "CANCELLED") }
        nextAuthorization &+= 1
        let token = nextAuthorization
        authorization = token
        mutex.unlock()
        return token
    }

    func signAuthorized(authorization token: UInt64, handle: Data, message: Data) throws -> Data {
        guard !handle.isEmpty, message.count == 32 else { throw MobileError.Failure(code: "INTEGRITY_FAILED") }
        mutex.lock()
        let context = authorization == token ? active : nil
        mutex.unlock()
        guard let context else { throw MobileError.Failure(code: "CANCELLED") }
        do {
            let key = try load { try SecureEnclave.P256.Signing.PrivateKey(dataRepresentation: handle, authenticationContext: context) }
            // H is the domain-separated message, not a prehashed digest.
            let signature = try key.signature(for: message).rawRepresentation
            mutex.lock(); let current = active === context && authorization == token; mutex.unlock()
            guard current else { throw MobileError.Failure(code: "CANCELLED") }
            return signature
        } catch { throw mapped(error) }
    }

    func releaseAuthorization(authorization token: UInt64) {
        mutex.lock()
        let context = authorization == token ? active : nil
        if context != nil { active = nil; authorization = nil }
        mutex.unlock()
        context?.invalidate()
    }

    func confirm(requestId: String, digest: String, reason: String) throws {
        guard !requestId.isEmpty, digest.count == 64 else { throw MobileError.Failure(code: "INTEGRITY_FAILED") }
        let context = try authenticate(reason: explanation(reason))
        finish(context)
    }

    private func explanation(_ reason: String) -> String {
        switch reason {
        case "autofill_export": String(localized: "Password AutoFill")
        case "account_deletion": String(localized: "Permanently delete the dMsg service account you reviewed")
        case "wallet": String(localized: "Approve the wallet transaction plan you reviewed")
        case "device_pair": String(localized: "Approve this device and distribute new content keys")
        case "device_revoke": String(localized: "Revoke this device and rotate content keys")
        case "account", "device_capabilities", "account_control", "device_control", "principal_control": String(localized: "Confirm this account security change")
        case "approval_key": String(localized: "Authorize this device's approval key")
        case "attest", "attestation": String(localized: "Sign the statement you reviewed")
        default: String(localized: "Confirm the dMsg request you reviewed")
        }
    }

    func cancelPresence() {
        mutex.lock(); let context = active; let items = Array(prepared.values); prepared.removeAll(); active = nil; authorization = nil; mutex.unlock()
        context?.invalidate()
        for item in items { item.context.invalidate() }
    }

    private func finish(_ context: LAContext) {
        mutex.lock(); if active === context { active = nil; authorization = nil }; mutex.unlock()
        context.invalidate()
    }

    private final class Answer: @unchecked Sendable {
        var error: Error?
        var success = false
    }

    private func authenticate(reason: String, operation: LAAccessControlOperation? = nil, biometryOnly: Bool = false, preparation: UInt64? = nil) throws -> LAContext {
        precondition(!Thread.isMainThread)
        let accessControl = try operation.map { _ in try access(biometryOnly) }
        mutex.lock()
        guard active == nil else { mutex.unlock(); throw MobileError.Failure(code: "HARDWARE_UNAVAILABLE") }
        let context: LAContext
        if let preparation {
            guard let item = prepared[preparation], !item.started, DispatchTime.now().uptimeNanoseconds < item.deadline else {
                mutex.unlock(); throw MobileError.Failure(code: "CANCELLED")
            }
            item.started = true; context = item.context
        } else {
            context = LAContext(); context.touchIDAuthenticationAllowableReuseDuration = 0
        }
        active = context
        mutex.unlock()
        let answer = Answer(), semaphore = DispatchSemaphore(value: 0)
        let reply: @Sendable (Bool, Error?) -> Void = { success, error in
            answer.success = success; answer.error = error; semaphore.signal()
        }
        if let operation, let accessControl {
            context.evaluateAccessControl(accessControl, operation: operation, localizedReason: reason, reply: reply)
        } else {
            context.evaluatePolicy(.deviceOwnerAuthentication, localizedReason: reason, reply: reply)
        }
        if semaphore.wait(timeout: .now() + 60) == .timedOut {
            finish(context)
            throw MobileError.Failure(code: "CANCELLED")
        }
        mutex.lock(); let current = active === context; mutex.unlock()
        guard current else { context.invalidate(); throw MobileError.Failure(code: "CANCELLED") }
        guard answer.success else {
            finish(context)
            throw answer.error.map(mapped) ?? MobileError.Failure(code: "HARDWARE_UNAVAILABLE")
        }
        return context
    }

    private func mapped(_ error: Error) -> MobileError {
        if let error = error as? MobileError { return error }
        if let error = error as? CryptoKitError {
            switch error {
            case .incorrectParameterSize, .incorrectKeySize: return MobileError.Failure(code: "INTEGRITY_FAILED")
            default: break
            }
        }
        if let error = error as? LAError,
           [.userCancel, .appCancel, .systemCancel, .authenticationFailed, .userFallback, .invalidContext].contains(error.code) {
            return MobileError.Failure(code: "CANCELLED")
        }
        let error = error as NSError
        if error.domain == NSOSStatusErrorDomain,
           [errSecItemNotFound, errSecDecode].contains(OSStatus(error.code)) {
            return MobileError.Failure(code: "INTEGRITY_FAILED")
        }
        return MobileError.Failure(code: "HARDWARE_UNAVAILABLE")
    }

    private func failure(_ status: OSStatus) -> MobileError {
        MobileError.Failure(code: [errSecItemNotFound, errSecDecode].contains(status) ? "INTEGRITY_FAILED" : "UNAVAILABLE")
    }
}

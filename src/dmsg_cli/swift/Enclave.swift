// Secure Enclave keys of the dmsg daemon (macOS), through CryptoKit, for
// `src/enclave.rs`. A key leaves CryptoKit only as its `dataRepresentation`,
// an opaque blob that just this Mac's enclave opens, so the keys need no
// keychain item and no entitlement. Every use of a key first asks for the
// person: Touch ID, or the login password; a biometry-only key takes only
// the fingerprints enrolled when it was made.
//
// Results: 0 done, 1 unavailable, 2 the person declined, 3 the key is
// unusable here, 4 the person cannot be asked now (no Touch ID keyboard,
// locked out, not interactive); a negative result preserves an OSStatus
// failure.

import CryptoKit
import Foundation
import IOKit
import LocalAuthentication
import Security

private let done: Int32 = 0
private let unavailable: Int32 = 1
private let declined: Int32 = 2
private let unusable: Int32 = 3
private let notNow: Int32 = 4

/// The platform UUID is stable across a normal system migration and is
/// different on the destination Mac, including Macs without an enclave.
@_cdecl("dmsg_platform_identity")
public func dmsgPlatformIdentity(_ output: UnsafeMutablePointer<UInt8>) -> Int32 {
    // The default IOKit port (also supported by the macOS 11 deployment).
    let service = IOServiceGetMatchingService(0, IOServiceMatching("IOPlatformExpertDevice"))
    guard service != 0 else { return unavailable }
    defer { IOObjectRelease(service) }
    guard let property = IORegistryEntryCreateCFProperty(service, "IOPlatformUUID" as CFString, kCFAllocatorDefault, 0),
          let uuid = property.takeRetainedValue() as? String else { return unavailable }
    return copy(Data(SHA256.hash(data: Data(uuid.utf8))), output, 32) ? done : unavailable
}

/// LAError codes of a person who cannot answer now, as raw values: passcode
/// not set, biometry not available, not enrolled, locked out, not paired,
/// disconnected, and not interactive.
private let notNowCodes: Set<Int> = [-5, -6, -7, -8, -12, -13, -1004]

/// Preserve native status codes without exposing error descriptions or userInfo.
/// Other error domains cannot use the reserved bridge results (0 through 4).
private func systemFailure(_ error: Error) -> Int32 {
    let error = error as NSError
    guard error.domain == NSOSStatusErrorDomain,
        let status = Int32(exactly: error.code), status < 0
    else { return unavailable }
    return status
}

/// Load a key this Mac's enclave wrapped, or say why not. CryptoKit answers
/// alike for a key of another Mac and for an enclave that is only busy or
/// locked, so a refusal is `unusable` only while the enclave makes a new key
/// and still refuses this one; otherwise it may load later.
private func load<Key>(_ open: () throws -> Key) -> (Key?, Int32) {
    if let key = try? open() { return (key, done) }
    guard (try? SecureEnclave.P256.Signing.PrivateKey()) != nil else { return (nil, unavailable) }
    do {
        return (try open(), done)
    } catch let error as LAError {
        // The answer was withdrawn, which says nothing about the key.
        return (nil, notNowCodes.contains(error.code.rawValue) ? notNow : declined)
    } catch {
        return (nil, unusable)
    }
}

/// The answer of an evaluation, set on another queue.
private final class Outcome: @unchecked Sendable {
    var code = unavailable
}

/// A key the person must be present to use; a biometry-only one takes
/// only the fingerprints enrolled now, never the login password.
private func access(_ biometryOnly: Int32 = 0) -> SecAccessControl? {
    SecAccessControlCreateWithFlags(
        nil, kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
        biometryOnly != 0 ? [.privateKeyUsage, .biometryCurrentSet] : [.privateKeyUsage, .userPresence],
        nil)
}

/// How long a question waits for the person; the daemon waits with it.
private let patience: DispatchTimeInterval = .seconds(60)

/// Ask for the person before `operation`; the context then carries the
/// answer to the key, so the key does not ask again. A question left
/// unanswered is withdrawn and counts as declined.
private func present(
    _ operation: LAAccessControlOperation, _ reason: UnsafePointer<CChar>, _ biometryOnly: Int32 = 0
) -> (LAContext?, Int32) {
    guard let access = access(biometryOnly) else { return (nil, unavailable) }
    let context = LAContext()
    let outcome = Outcome()
    let answered = DispatchSemaphore(value: 0)
    context.evaluateAccessControl(
        access, operation: operation, localizedReason: String(cString: reason)
    ) { success, error in
        if success {
            outcome.code = done
        } else if let error = error as? LAError,
            [
                .userCancel, .appCancel, .systemCancel, .authenticationFailed, .userFallback,
                .invalidContext,
            ].contains(error.code)
        {
            outcome.code = declined
        } else if let error = error as? LAError, notNowCodes.contains(error.code.rawValue) {
            outcome.code = notNow
        }
        answered.signal()
    }
    if answered.wait(timeout: .now() + patience) == .timedOut {
        context.invalidate()
        answered.wait()
    }
    return outcome.code == done ? (context, done) : (nil, outcome.code)
}

private func copy(_ data: Data, _ to: UnsafeMutablePointer<UInt8>, _ count: Int) -> Bool {
    guard data.count == count else { return false }
    data.copyBytes(to: to, count: count)
    return true
}

private func write(
    _ data: Data, _ to: UnsafeMutablePointer<UInt8>, _ capacity: Int,
    _ length: UnsafeMutablePointer<Int>
) -> Bool {
    guard data.count <= capacity else { return false }
    data.copyBytes(to: to, count: data.count)
    length.pointee = data.count
    return true
}

private let seHybridMagic = Data([0x44, 0x53, 0x45, 0x02])
private let seHybridContextVersion: UInt8 = 2
private let seHybridP256Bytes = 65
private let seHybridKemBytes = 1088
private let seHybridContextBytes = 1 + seHybridP256Bytes + seHybridKemBytes
private let seHybridDomain = Data("dmsg/se-hybrid-v1".utf8)

/// Whether this enclave makes ML-KEM keys. Only a yes is kept: one failed
/// probe must not make the Mac look like an older one until the daemon
/// restarts.
private final class HybridProbe: @unchecked Sendable {
    private let lock = NSLock()
    private var verified = false

    func isSupported() -> Bool {
        guard SecureEnclave.isAvailable else { return false }
        if #available(macOS 26.0, *) {
            lock.lock()
            defer { lock.unlock() }
            if !verified {
                verified = (try? SecureEnclave.MLKEM768.PrivateKey.generate()) != nil
            }
            return verified
        }
        return false
    }
}

private let hybridProbe = HybridProbe()

private func encodeHybridHandle(_ p256: Data, _ mlkem: Data) -> Data? {
    guard !p256.isEmpty, p256.count <= 2048, !mlkem.isEmpty, mlkem.count <= 4096 else {
        return nil
    }
    var out = Data(capacity: 8 + p256.count + mlkem.count)
    out.append(seHybridMagic)
    var pLen = UInt16(p256.count).bigEndian
    var mLen = UInt16(mlkem.count).bigEndian
    withUnsafeBytes(of: &pLen) { out.append(contentsOf: $0) }
    withUnsafeBytes(of: &mLen) { out.append(contentsOf: $0) }
    out.append(p256)
    out.append(mlkem)
    return out
}

private func decodeHybridHandle(_ data: Data) -> (Data, Data)? {
    guard data.count >= 8, data.prefix(4) == seHybridMagic else { return nil }
    let base = data.startIndex
    let pLen = Int(UInt16(data[base + 4]) << 8 | UInt16(data[base + 5]))
    let mLen = Int(UInt16(data[base + 6]) << 8 | UInt16(data[base + 7]))
    guard pLen > 0, pLen <= 2048, mLen > 0, mLen <= 4096, data.count == 8 + pLen + mLen else {
        return nil
    }
    let pStart = base + 8
    let mStart = pStart + pLen
    return (Data(data[pStart..<mStart]), Data(data[mStart..<(mStart + mLen)]))
}

private func encodeHybridPeer(_ p256Public: Data, _ mlkemCiphertext: Data) -> Data? {
    guard p256Public.count == seHybridP256Bytes, p256Public.first == 4,
        mlkemCiphertext.count == seHybridKemBytes
    else { return nil }
    var out = Data(capacity: seHybridContextBytes)
    out.append(seHybridContextVersion)
    out.append(p256Public)
    out.append(mlkemCiphertext)
    return out
}

private func decodeHybridPeer(_ data: Data) -> (Data, Data)? {
    guard data.count == seHybridContextBytes, data.first == seHybridContextVersion else {
        return nil
    }
    let pStart = data.startIndex + 1
    let mStart = pStart + seHybridP256Bytes
    let p256 = Data(data[pStart..<mStart])
    guard p256.first == 4 else { return nil }
    return (p256, Data(data[mStart..<(mStart + seHybridKemBytes)]))
}

private func combineHybridSecret(
    _ mlkemSecret: SymmetricKey, _ p256Secret: SharedSecret,
    _ p256Public: Data, _ mlkemCiphertext: Data
) -> Data {
    var hasher = SHA256()
    hasher.update(data: seHybridDomain)
    mlkemSecret.withUnsafeBytes { hasher.update(bufferPointer: $0) }
    p256Secret.withUnsafeBytes { hasher.update(bufferPointer: $0) }
    hasher.update(data: p256Public)
    hasher.update(data: mlkemCiphertext)
    return Data(hasher.finalize())
}

/// 2 with Touch ID, 1 with the login password only, 0 without a usable enclave.
@_cdecl("dmsg_se_presence")
public func dmsgSePresence() -> Int32 {
    guard SecureEnclave.isAvailable else { return 0 }
    let context = LAContext()
    if context.canEvaluatePolicy(.deviceOwnerAuthenticationWithBiometrics, error: nil) {
        return 2
    }
    return context.canEvaluatePolicy(.deviceOwnerAuthentication, error: nil) ? 1 : 0
}

/// 2 for SEP ML-KEM-768 + P-256 (`se-hybrid-v1`), 1 for SEP P-256 (`se-p256-v1`),
/// 0 when Secure Enclave presence is unavailable.
@_cdecl("dmsg_se_presence_tier")
public func dmsgSePresenceTier() -> Int32 {
    guard dmsgSePresence() != 0 else { return 0 }
    return hybridProbe.isSupported() ? 2 : 1
}

/// A digest of the enrolled fingerprints (32 bytes), which changes when
/// they do: 0 done, 1 without biometry.
@_cdecl("dmsg_se_biometry_state")
public func dmsgSeBiometryState(_ state: UnsafeMutablePointer<UInt8>) -> Int32 {
    let context = LAContext()
    guard context.canEvaluatePolicy(.deviceOwnerAuthenticationWithBiometrics, error: nil),
        let domain = context.evaluatedPolicyDomainState
    else { return unavailable }
    return copy(Data(SHA256.hash(data: domain)), state, 32) ? done : unavailable
}

/// A new key-agreement key and the secret it shares with a software peer
/// key, which only the enclave key can recover. Uses `se-hybrid-v1`
/// (SEP ML-KEM-768 + P-256, 1154-byte peer) on macOS 26+ hardware that
/// supports SEP ML-KEM-768, falling back to classic P-256 (65-byte peer).
/// Asks nothing.
@_cdecl("dmsg_se_agreement_create")
public func dmsgSeAgreementCreate(
    _ handle: UnsafeMutablePointer<UInt8>, _ capacity: Int, _ length: UnsafeMutablePointer<Int>,
    _ peer: UnsafeMutablePointer<UInt8>, _ peerCapacity: Int, _ peerLength: UnsafeMutablePointer<Int>,
    _ secret: UnsafeMutablePointer<UInt8>, _ biometryOnly: Int32
) -> Int32 {
    guard let access = access(biometryOnly) else { return unavailable }
    if #available(macOS 26.0, *), hybridProbe.isSupported() {
        do {
            let mlkem = try SecureEnclave.MLKEM768.PrivateKey(accessControl: access)
            let p256 = try SecureEnclave.P256.KeyAgreement.PrivateKey(accessControl: access)
            let ephemeral = P256.KeyAgreement.PrivateKey()
            let p256Shared = try ephemeral.sharedSecretFromKeyAgreement(with: p256.publicKey)
            let kemResult = try mlkem.publicKey.encapsulate()
            let p256Pub = ephemeral.publicKey.x963Representation
            let combined = combineHybridSecret(
                kemResult.sharedSecret, p256Shared, p256Pub, kemResult.encapsulated)
            guard let hybridHandle = encodeHybridHandle(p256.dataRepresentation, mlkem.dataRepresentation),
                let hybridPeer = encodeHybridPeer(p256Pub, kemResult.encapsulated),
                write(hybridHandle, handle, capacity, length),
                write(hybridPeer, peer, peerCapacity, peerLength),
                copy(combined, secret, 32)
            else { return unavailable }
            return done
        } catch {
            // Fall through to classic P-256; if the session itself is locked,
            // P-256 surfaces the same OSStatus error.
        }
    }
    do {
        let key = try SecureEnclave.P256.KeyAgreement.PrivateKey(accessControl: access)
        let ephemeral = P256.KeyAgreement.PrivateKey()
        let shared = try ephemeral.sharedSecretFromKeyAgreement(with: key.publicKey)
        let bytes = shared.withUnsafeBytes { Data($0) }
        guard write(key.dataRepresentation, handle, capacity, length),
            write(ephemeral.publicKey.x963Representation, peer, peerCapacity, peerLength),
            copy(bytes, secret, 32)
        else { return unavailable }
        return done
    } catch {
        return systemFailure(error)
    }
}

/// Recover the secret of `dmsg_se_agreement_create`, with the person present.
/// Supports both `se-hybrid-v1` (reusing a single `LAContext` across P-256
/// and ML-KEM-768) and legacy `se-p256-v1` slots.
@_cdecl("dmsg_se_agreement_open")
public func dmsgSeAgreementOpen(
    _ handle: UnsafePointer<UInt8>, _ length: Int,
    _ peer: UnsafePointer<UInt8>, _ peerLength: Int,
    _ reason: UnsafePointer<CChar>, _ secret: UnsafeMutablePointer<UInt8>, _ biometryOnly: Int32
) -> Int32 {
    guard length > 0, length <= 6144, peerLength > 0, peerLength <= 2048 else { return unusable }
    let handleData = Data(bytes: handle, count: length)
    let peerData = Data(bytes: peer, count: peerLength)
    if peerLength == seHybridContextBytes && peerData.first == seHybridContextVersion {
        guard #available(macOS 26.0, *),
            let (p256Handle, mlkemHandle) = decodeHybridHandle(handleData),
            let (p256Public, mlkemCiphertext) = decodeHybridPeer(peerData)
        else { return unusable }
        let (context, outcome) = present(.useKeyKeyExchange, reason, biometryOnly)
        guard let context else { return outcome }
        defer { context.invalidate() }
        guard let other = try? P256.KeyAgreement.PublicKey(x963Representation: p256Public) else {
            return unusable
        }
        let (keys, loaded) = load {
            (
                try SecureEnclave.P256.KeyAgreement.PrivateKey(
                    dataRepresentation: p256Handle, authenticationContext: context),
                try SecureEnclave.MLKEM768.PrivateKey(
                    dataRepresentation: mlkemHandle, authenticationContext: context)
            )
        }
        guard let (p256Key, mlkemKey) = keys else { return loaded }
        do {
            let p256Shared = try p256Key.sharedSecretFromKeyAgreement(with: other)
            let mlkemShared = try mlkemKey.decapsulate(mlkemCiphertext)
            let combined = combineHybridSecret(mlkemShared, p256Shared, p256Public, mlkemCiphertext)
            return copy(combined, secret, 32) ? done : unavailable
        } catch {
            return systemFailure(error)
        }
    }
    guard peerLength == seHybridP256Bytes, peerData.first == 4 else { return unusable }
    let (context, outcome) = present(.useKeyKeyExchange, reason, biometryOnly)
    guard let context else { return outcome }
    defer { context.invalidate() }
    guard let other = try? P256.KeyAgreement.PublicKey(x963Representation: peerData) else {
        return unusable
    }
    let (key, loaded) = load {
        try SecureEnclave.P256.KeyAgreement.PrivateKey(
            dataRepresentation: handleData, authenticationContext: context)
    }
    guard let key else { return loaded }
    do {
        let shared = try key.sharedSecretFromKeyAgreement(with: other)
        return copy(shared.withUnsafeBytes { Data($0) }, secret, 32) ? done : unavailable
    } catch {
        return systemFailure(error)
    }
}

/// A new signing key: its handle and its X9.63 public key (65 bytes). Asks nothing.
@_cdecl("dmsg_se_signing_create")
public func dmsgSeSigningCreate(
    _ handle: UnsafeMutablePointer<UInt8>, _ capacity: Int, _ length: UnsafeMutablePointer<Int>,
    _ publicKey: UnsafeMutablePointer<UInt8>, _ biometryOnly: Int32
) -> Int32 {
    guard let access = access(biometryOnly) else { return unavailable }
    do {
        let key = try SecureEnclave.P256.Signing.PrivateKey(accessControl: access)
        guard write(key.dataRepresentation, handle, capacity, length),
            copy(key.publicKey.x963Representation, publicKey, 65)
        else { return unavailable }
        return done
    } catch {
        return systemFailure(error)
    }
}

/// A new hardware anchor: a signing key that never asks for the person and
/// works once the Mac has been unlocked after it started. It shows only that
/// a workspace still runs on the Mac that made it: its handle and its X9.63
/// public key (65 bytes).
@_cdecl("dmsg_se_anchor_create")
public func dmsgSeAnchorCreate(
    _ handle: UnsafeMutablePointer<UInt8>, _ capacity: Int, _ length: UnsafeMutablePointer<Int>,
    _ publicKey: UnsafeMutablePointer<UInt8>
) -> Int32 {
    guard SecureEnclave.isAvailable,
        let access = SecAccessControlCreateWithFlags(
            nil, kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly, [.privateKeyUsage], nil)
    else { return unavailable }
    do {
        let key = try SecureEnclave.P256.Signing.PrivateKey(accessControl: access)
        guard write(key.dataRepresentation, handle, capacity, length),
            copy(key.publicKey.x963Representation, publicKey, 65)
        else { return unavailable }
        return done
    } catch {
        return systemFailure(error)
    }
}

/// Sign one 32-byte message as `r || s` with an anchor, asking nothing: 3
/// when this Mac's enclave cannot open the handle.
@_cdecl("dmsg_se_anchor_sign")
public func dmsgSeAnchorSign(
    _ handle: UnsafePointer<UInt8>, _ length: Int, _ message: UnsafePointer<UInt8>,
    _ signature: UnsafeMutablePointer<UInt8>
) -> Int32 {
    dmsgSeLoginSign(handle, length, message, 32, signature)
}

/// IC ingress and delegation signatures with an independent silent login key.
@_cdecl("dmsg_se_login_sign")
public func dmsgSeLoginSign(
    _ handle: UnsafePointer<UInt8>, _ length: Int, _ message: UnsafePointer<UInt8>,
    _ messageLength: Int, _ signature: UnsafeMutablePointer<UInt8>
) -> Int32 {
    guard SecureEnclave.isAvailable else { return unavailable }
    guard length > 0, length <= 4096, messageLength > 0, messageLength <= 512 else { return unusable }
    let context = LAContext()
    context.interactionNotAllowed = true
    let (key, loaded) = load {
        try SecureEnclave.P256.Signing.PrivateKey(
            dataRepresentation: Data(bytes: handle, count: length), authenticationContext: context)
    }
    guard let key else { return loaded }
    do {
        let signed = try key.signature(for: Data(bytes: message, count: messageLength))
        return copy(signed.rawRepresentation, signature, 64) ? done : unavailable
    } catch {
        return systemFailure(error)
    }
}

/// Sign a batch of 32-byte messages as `r || s` (64 bytes each), with one
/// presence check and one key/context scoped to this batch.
@_cdecl("dmsg_se_sign_batch")
public func dmsgSeSignBatch(
    _ handle: UnsafePointer<UInt8>, _ length: Int, _ message: UnsafePointer<UInt8>,
    _ messageCount: Int, _ reason: UnsafePointer<CChar>, _ signature: UnsafeMutablePointer<UInt8>
) -> Int32 {
    guard messageCount > 0 && messageCount <= 32 else { return unusable }
    let (context, outcome) = present(.useKeySign, reason)
    guard let context else { return outcome }
    defer { context.invalidate() }
    let (key, loaded) = load {
        try SecureEnclave.P256.Signing.PrivateKey(
            dataRepresentation: Data(bytes: handle, count: length), authenticationContext: context)
    }
    guard let key else { return loaded }
    do {
        for index in 0..<messageCount {
            let signed = try key.signature(for: Data(bytes: message.advanced(by: index * 32), count: 32))
            guard copy(signed.rawRepresentation, signature.advanced(by: index * 64), 64) else { return unavailable }
        }
        return done
    } catch {
        return systemFailure(error)
    }
}

/// Ask the person once about an approval; the answer, an evaluated
/// context, then signs with approval keys (`dmsg_se_sign_with`) until
/// `dmsg_se_release` withdraws it.
@_cdecl("dmsg_se_authorize")
public func dmsgSeAuthorize(
    _ reason: UnsafePointer<CChar>, _ biometryOnly: Int32,
    _ answer: UnsafeMutablePointer<UnsafeMutableRawPointer?>
) -> Int32 {
    let (context, outcome) = present(.useKeySign, reason, biometryOnly)
    guard let context else { return outcome }
    answer.pointee = Unmanaged.passRetained(context).toOpaque()
    return done
}

/// Sign one 32-byte message as `r || s` with the key `handle`, under the
/// person's answer from `dmsg_se_authorize`.
@_cdecl("dmsg_se_sign_with")
public func dmsgSeSignWith(
    _ answer: UnsafeMutableRawPointer, _ handle: UnsafePointer<UInt8>, _ length: Int,
    _ message: UnsafePointer<UInt8>, _ signature: UnsafeMutablePointer<UInt8>
) -> Int32 {
    let context = Unmanaged<LAContext>.fromOpaque(answer).takeUnretainedValue()
    let (key, loaded) = load {
        try SecureEnclave.P256.Signing.PrivateKey(
            dataRepresentation: Data(bytes: handle, count: length), authenticationContext: context)
    }
    guard let key else { return loaded }
    do {
        let signed = try key.signature(for: Data(bytes: message, count: 32))
        return copy(signed.rawRepresentation, signature, 64) ? done : unavailable
    } catch {
        return systemFailure(error)
    }
}

/// Withdraw an answer of `dmsg_se_authorize`.
@_cdecl("dmsg_se_release")
public func dmsgSeRelease(_ answer: UnsafeMutableRawPointer) {
    let context = Unmanaged<LAContext>.fromOpaque(answer).takeRetainedValue()
    context.invalidate()
}

/// Ask the person to confirm an approval, with Touch ID or the login
/// password: 0 confirmed, 2 declined, 1 no way to ask. A question left
/// unanswered is withdrawn and counts as declined.
@_cdecl("dmsg_se_confirm")
public func dmsgSeConfirm(_ reason: UnsafePointer<CChar>) -> Int32 {
    let context = LAContext()
    guard context.canEvaluatePolicy(.deviceOwnerAuthentication, error: nil) else {
        return unavailable
    }
    let outcome = Outcome()
    let answered = DispatchSemaphore(value: 0)
    context.evaluatePolicy(
        .deviceOwnerAuthentication, localizedReason: String(cString: reason)
    ) { success, error in
        if success {
            outcome.code = done
        } else if let error = error as? LAError,
            [
                .userCancel, .appCancel, .systemCancel, .authenticationFailed, .userFallback,
                .invalidContext,
            ].contains(error.code)
        {
            outcome.code = declined
        }
        answered.signal()
    }
    if answered.wait(timeout: .now() + patience) == .timedOut {
        context.invalidate()
        answered.wait()
    }
    return outcome.code
}

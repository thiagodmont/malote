// Locks a small secret so that only this Mac, with a touch or the Mac's password, can open it.
// build.rs compiles this into malote; src/touch.rs calls it.
//
// The private key is made inside the Secure Enclave, the Mac's security chip, and never leaves it. What
// we get is a handle that is useless on any other Mac. The chip itself refuses to use the key without a
// touch or password.
import CryptoKit
import Foundation
import LocalAuthentication

struct Locked: Codable {
    let handle: Data  // the Secure Enclave key, usable only on this Mac
    let sender: Data  // public half of the key pair made for this one message
    let sealed: Data
}

struct Refused: LocalizedError {
    let errorDescription: String?
}

let waitSeconds = 60.0

func messageKey(_ secret: SharedSecret, _ sender: Data) -> SymmetricKey {
    secret.hkdfDerivedSymmetricKey(
        using: SHA256.self, salt: sender, sharedInfo: Data("malote touch id 1".utf8), outputByteCount: 32)
}

func available() throws -> Data {
    guard SecureEnclave.isAvailable else { throw CocoaError(.featureUnsupported) }
    var why: NSError?
    guard LAContext().canEvaluatePolicy(.deviceOwnerAuthentication, error: &why) else {
        throw why ?? CocoaError(.featureUnsupported)
    }
    return Data()
}

/// Asks nothing.
func lock(_ secret: Data) throws -> Data {
    guard let rule = SecAccessControlCreateWithFlags(
        nil, kSecAttrAccessibleWhenUnlockedThisDeviceOnly, [.privateKeyUsage, .userPresence], nil)
    else { throw CocoaError(.featureUnsupported) }
    let chip = try SecureEnclave.P256.KeyAgreement.PrivateKey(accessControl: rule)
    let sender = P256.KeyAgreement.PrivateKey()
    let senderPublic = sender.publicKey.rawRepresentation
    let key = messageKey(try sender.sharedSecretFromKeyAgreement(with: chip.publicKey), senderPublic)
    let sealed = try AES.GCM.seal(secret, using: key).combined!
    return try JSONEncoder().encode(Locked(handle: chip.dataRepresentation, sender: senderPublic, sealed: sealed))
}

/// Shows the Touch ID window.
func open(_ input: Data) throws -> Data {
    let locked = try JSONDecoder().decode(Locked.self, from: input)
    let context = LAContext()
    context.localizedReason = "open your saved mail"
    let chip = try SecureEnclave.P256.KeyAgreement.PrivateKey(
        dataRepresentation: locked.handle, authenticationContext: context)
    let sender = try P256.KeyAgreement.PublicKey(rawRepresentation: locked.sender)
    // The key agreement waits for the person. Scripts must not wait forever.
    let timeout = DispatchWorkItem { context.invalidate() }
    DispatchQueue.global().asyncAfter(deadline: .now() + waitSeconds, execute: timeout)
    defer { timeout.cancel() }
    let secret: SharedSecret
    do { secret = try chip.sharedSecretFromKeyAgreement(with: sender) } catch {
        throw Refused(errorDescription: "Touch ID did not open the vault, or nobody answered: \(error.localizedDescription)")
    }
    return try AES.GCM.open(AES.GCM.SealedBox(combined: locked.sealed), using: messageKey(secret, locked.sender))
}

/// Writes the answer, or on failure the reason, to `output`, and its length to `length`.
/// Returns 0 when done, 1 when it failed, 3 when it was refused or nobody answered.
@_cdecl("malote_touch_id")
public func maloteTouchID(
    _ command: Int32, _ input: UnsafePointer<UInt8>, _ inputLength: Int,
    _ output: UnsafeMutablePointer<UInt8>, _ capacity: Int, _ length: UnsafeMutablePointer<Int>
) -> Int32 {
    let data = Data(bytes: input, count: inputLength)
    var code: Int32 = 0
    var answer: Data
    do {
        switch command {
        case 0: answer = try available()
        case 1: answer = try lock(data)
        default: answer = try open(data)
        }
        if answer.count > capacity { throw CocoaError(.fileWriteOutOfSpace) }
    } catch {
        code = error is Refused ? 3 : 1
        answer = Data(error.localizedDescription.utf8.prefix(capacity))
    }
    answer.copyBytes(to: output, count: answer.count)
    length.pointee = answer.count
    return code
}

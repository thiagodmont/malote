// The Touch ID helper: locks a small secret so that only this Mac, with a touch or the Mac's password,
// can open it. malote runs it for 'vault touch-id'; it is not meant to be used by hand. It is installed as
// libexec/malote, because macOS shows the file name: "malote" is trying to open your saved mail.
//
//   available      exit code 0 if this Mac can do it
//   lock           secret on stdin -> locked secret, as JSON, on stdout. Asks nothing
//   open           locked secret on stdin -> secret on stdout. Shows the Touch ID window
//
// The private key is made inside the Secure Enclave, the Mac's security chip, and never leaves it. What
// we get is a handle that is useless on any other Mac. The chip itself refuses to use the key without a
// touch or password, so changing this program does not get around the question.
//
// Exit codes: 0 done, 1 failed, 3 refused or nobody answered.
import CryptoKit
import Foundation
import LocalAuthentication

struct Locked: Codable {
    let handle: Data  // the Secure Enclave key, usable only on this Mac
    let sender: Data  // public half of the key pair made for this one message
    let sealed: Data
}

let waitSeconds = 60.0

func stop(_ code: Int32, _ message: String) -> Never {
    FileHandle.standardError.write(Data((message + "\n").utf8))
    exit(code)
}

func messageKey(_ secret: SharedSecret, _ sender: Data) -> SymmetricKey {
    secret.hkdfDerivedSymmetricKey(
        using: SHA256.self, salt: sender, sharedInfo: Data("malote touch id 1".utf8), outputByteCount: 32)
}

func lock(_ secret: Data) throws -> Data {
    guard let rule = SecAccessControlCreateWithFlags(
        nil, kSecAttrAccessibleWhenUnlockedThisDeviceOnly, [.privateKeyUsage, .userPresence], nil)
    else { stop(1, "this Mac cannot protect a key with Touch ID") }
    let chip = try SecureEnclave.P256.KeyAgreement.PrivateKey(accessControl: rule)
    let sender = P256.KeyAgreement.PrivateKey()
    let senderPublic = sender.publicKey.rawRepresentation
    let key = messageKey(try sender.sharedSecretFromKeyAgreement(with: chip.publicKey), senderPublic)
    let sealed = try AES.GCM.seal(secret, using: key).combined!
    return try JSONEncoder().encode(Locked(handle: chip.dataRepresentation, sender: senderPublic, sealed: sealed))
}

func open(_ input: Data) throws -> Data {
    let locked = try JSONDecoder().decode(Locked.self, from: input)
    let context = LAContext()
    context.localizedReason = "open your saved mail"
    let chip = try SecureEnclave.P256.KeyAgreement.PrivateKey(
        dataRepresentation: locked.handle, authenticationContext: context)
    // The next call waits for the person. Scripts must not wait forever.
    DispatchQueue.global().asyncAfter(deadline: .now() + waitSeconds) {
        context.invalidate()
        stop(3, "nobody answered the Touch ID window")
    }
    let sender = try P256.KeyAgreement.PublicKey(rawRepresentation: locked.sender)
    let secret: SharedSecret
    do { secret = try chip.sharedSecretFromKeyAgreement(with: sender) } catch {
        stop(3, "Touch ID did not open the vault: \(error.localizedDescription)")
    }
    return try AES.GCM.open(AES.GCM.SealedBox(combined: locked.sealed), using: messageKey(secret, locked.sender))
}

do {
    switch CommandLine.arguments.dropFirst().first {
    case "available":
        var why: NSError?
        guard SecureEnclave.isAvailable else { stop(1, "this Mac has no Secure Enclave") }
        guard LAContext().canEvaluatePolicy(.deviceOwnerAuthentication, error: &why) else {
            stop(1, why?.localizedDescription ?? "this Mac has no Touch ID and no password")
        }
    case "lock": FileHandle.standardOutput.write(try lock(FileHandle.standardInput.readDataToEndOfFile()))
    case "open": FileHandle.standardOutput.write(try open(FileHandle.standardInput.readDataToEndOfFile()))
    default: stop(1, "malote runs this program. See 'malote help vault touch-id'")
    }
} catch {
    stop(1, "\(error.localizedDescription)")
}

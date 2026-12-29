// check-signature.swift <file> <signature> <public key>: fails unless the key signed the file.
import CryptoKit
import Foundation

let arguments = CommandLine.arguments
guard arguments.count == 4,
    let file = FileManager.default.contents(atPath: arguments[1]),
    let signature = Data(base64Encoded: arguments[2]),
    let keyData = Data(base64Encoded: arguments[3]),
    let key = try? Curve25519.Signing.PublicKey(rawRepresentation: keyData),
    key.isValidSignature(signature, for: file)
else {
    FileHandle.standardError.write(Data("The update key does not match the public key in Info.plist.\n".utf8))
    exit(1)
}

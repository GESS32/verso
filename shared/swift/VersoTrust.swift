import CryptoKit
import Foundation
import Security

/// Identity of a Verso server: SHA-256 of the certificate's SubjectPublicKeyInfo, written as
/// `sha256:` and 64 hex digits — the form `verso-station --listen-https` prints. The certificate
/// may be reissued on every start, the key may not, so the app pins the key, not the certificate.
enum VersoFingerprint {
    /// Normalize what the user pasted: case, `sha256:` prefix, spaces and colons are optional.
    /// nil when it is not 32 bytes of hex.
    static func normalize(_ text: String) -> String? {
        var hex = text.lowercased().trimmingCharacters(in: .whitespacesAndNewlines)
        if hex.hasPrefix("sha256:") { hex.removeFirst("sha256:".count) }
        hex.removeAll { $0 == ":" || $0 == " " }
        guard hex.count == 64, hex.allSatisfy(\.isHexDigit) else { return nil }
        return "sha256:" + hex
    }

    /// Fingerprint of a DER-encoded SubjectPublicKeyInfo.
    static func of(spki: Data) -> String {
        "sha256:" + SHA256.hash(data: spki).map { String(format: "%02x", $0) }.joined()
    }

    /// Fingerprint of the server's leaf certificate; nil for key types the app does not know.
    static func of(trust: SecTrust) -> String? {
        guard let leaf = (SecTrustCopyCertificateChain(trust) as? [SecCertificate])?.first,
              let key = SecCertificateCopyKey(leaf),
              let raw = SecKeyCopyExternalRepresentation(key, nil) as Data?,
              let attributes = SecKeyCopyAttributes(key) as? [CFString: Any],
              let type = attributes[kSecAttrKeyType] as? String,
              let bits = (attributes[kSecAttrKeySizeInBits] as? NSNumber)?.intValue,
              let info = spki(keyType: type, bits: bits, raw: raw) else { return nil }
        return of(spki: info)
    }

    /// SubjectPublicKeyInfo for a key exported by `SecKeyCopyExternalRepresentation`:
    /// an uncompressed point for EC, PKCS#1 RSAPublicKey for RSA. Security.framework has no SPKI export.
    static func spki(keyType: String, bits: Int, raw: Data) -> Data? {
        if keyType == kSecAttrKeyTypeECSECPrimeRandom as String {
            switch bits {
            case 256: return p256Header + raw
            case 384: return p384Header + raw
            default: return nil
            }
        }
        if keyType == kSecAttrKeyTypeRSA as String {
            return der(0x30, rsaAlgorithm + der(0x03, Data([0]) + raw))
        }
        return nil
    }

    /// Groups of four digits to compare by eye with what the server printed.
    static func display(_ fingerprint: String) -> String {
        let hex = Array(fingerprint.dropFirst("sha256:".count))
        return stride(from: 0, to: hex.count, by: 4)
            .map { String(hex[$0..<min($0 + 4, hex.count)]) }
            .joined(separator: " ")
    }

    // SEQUENCE { SEQUENCE { id-ecPublicKey, prime256v1 }, BIT STRING header } — openssl-verified.
    private static let p256Header = Data([
        0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01,
        0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
    ])
    private static let p384Header = Data([
        0x30, 0x76, 0x30, 0x10, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01,
        0x06, 0x05, 0x2b, 0x81, 0x04, 0x00, 0x22, 0x03, 0x62, 0x00,
    ])
    // SEQUENCE { rsaEncryption, NULL }
    private static let rsaAlgorithm = Data([
        0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01, 0x05, 0x00,
    ])

    /// DER tag-length-value.
    private static func der(_ tag: UInt8, _ content: Data) -> Data {
        var out = Data([tag])
        if content.count < 0x80 {
            out.append(UInt8(content.count))
        } else {
            let length = withUnsafeBytes(of: UInt32(content.count).bigEndian, Array.init).drop { $0 == 0 }
            out.append(0x80 | UInt8(length.count))
            out.append(contentsOf: length)
        }
        return out + content
    }
}

/// Trusts exactly one server key. With `pinned == nil` it trusts nothing and only records the key the
/// server presented, so the app can show it for comparison. The TLS handshake fails before any HTTP
/// request is sent, so the token never reaches a server with another key.
///
/// Both challenge callbacks are needed: `data(for:)` asks the session-level one, but the streamed `bytes(for:)`
/// (chat answers) asks only the task-level one — without it URLSession falls back to the system check, which never
/// trusts the station's self-signed certificate (URLError -1202). Checked on macOS 26 against a live station.
final class VersoTrustDelegate: NSObject, URLSessionTaskDelegate {
    let pinned: String?
    private let lock = NSLock()
    private var lastPresented: String?
    private var lastRejected = false
    private var refusals = 0

    init(pinned: String?) {
        self.pinned = pinned
    }

    /// Fingerprint from the latest handshake of this session (nil — none yet or an unknown key type).
    var presented: String? { lock.withLock { lastPresented } }
    /// The latest handshake was refused: another key, or a key type the app cannot read.
    var rejected: Bool { lock.withLock { lastRejected } }
    /// Handshakes refused so far. A request compares it before and after: `rejected` stays set until the next
    /// handshake, which a resumed TLS session may never make, so it cannot tell whether this request was refused.
    var refusalCount: Int { lock.withLock { refusals } }

    func urlSession(_ session: URLSession, didReceive challenge: URLAuthenticationChallenge)
        async -> (URLSession.AuthChallengeDisposition, URLCredential?) {
        evaluate(challenge)
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didReceive challenge: URLAuthenticationChallenge)
        async -> (URLSession.AuthChallengeDisposition, URLCredential?) {
        evaluate(challenge)
    }

    private func evaluate(_ challenge: URLAuthenticationChallenge)
        -> (URLSession.AuthChallengeDisposition, URLCredential?) {
        guard challenge.protectionSpace.authenticationMethod == NSURLAuthenticationMethodServerTrust,
              let trust = challenge.protectionSpace.serverTrust else {
            return (.performDefaultHandling, nil)
        }
        let seen = VersoFingerprint.of(trust: trust)
        let accepted = seen != nil && seen == pinned
        lock.withLock {
            lastPresented = seen
            lastRejected = !accepted
            if !accepted { refusals += 1 }
        }
        if accepted {
            return (.useCredential, URLCredential(trust: trust))
        }
        return (.cancelAuthenticationChallenge, nil)
    }
}

/// Upload progress for one task (the session delegate still handles server trust).
final class VersoUploadProgress: NSObject, URLSessionTaskDelegate {
    private let onProgress: @Sendable (Double) -> Void

    init(_ onProgress: @escaping @Sendable (Double) -> Void) {
        self.onProgress = onProgress
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didSendBodyData bytesSent: Int64,
                    totalBytesSent: Int64, totalBytesExpectedToSend: Int64) {
        guard totalBytesExpectedToSend > 0 else { return }
        onProgress(Double(totalBytesSent) / Double(totalBytesExpectedToSend))
    }
}

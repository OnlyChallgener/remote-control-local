import Foundation

/// Only accept bare Remote Control codes, never a URL or an instruction embedded in a QR.
/// The Rust importer remains authoritative for checksums, versions and payload fields.
enum PairingQR {
    static func candidate(_ raw: String) -> String? {
        let code = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let prefix = ["rc1", "rcr1"].first(where: { code.hasPrefix($0) }) else { return nil }
        let body = code.utf8.dropFirst(prefix.utf8.count)
        let alphabet = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz".utf8
        guard !body.isEmpty, body.allSatisfy({ alphabet.contains($0) }) else { return nil }
        return code
    }
}

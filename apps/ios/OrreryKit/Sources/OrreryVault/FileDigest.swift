// SHA-256 of a whole file, read through an open descriptor a part at a time. CryptoKit on the
// phone; the plain Swift one of SHA256.swift on Linux, where the tests run.

import Foundation
#if canImport(CryptoKit)
import CryptoKit
#endif

enum FileDigest {
    private static let part = 256 * 1024

    /// Lowercase hex of the SHA-256 of everything in `descriptor`, or nil when it cannot be read.
    /// It reads by position and leaves the descriptor's own position alone.
    static func hex(of descriptor: Int32) -> String? {
        #if canImport(CryptoKit)
        var state = SHA256()
        #else
        var state = OrrerySHA256.State()
        #endif
        var offset = 0
        var buffer = [UInt8](repeating: 0, count: part)
        while true {
            let count = pread(descriptor, &buffer, part, off_t(offset))
            if count < 0 {
                if errno == EINTR { continue }
                return nil
            }
            if count == 0 { break }
            #if canImport(CryptoKit)
            state.update(data: buffer[..<count])
            #else
            state.update(Array(buffer[..<count]))
            #endif
            offset += count
        }
        #if canImport(CryptoKit)
        let digest = Array(state.finalize())
        #else
        let digest = state.finish()
        #endif
        return digest.map { String($0, radix: 16).leftPadded(to: 2) }.joined()
    }
}

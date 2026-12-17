// A live session as the screens' snapshot: the packets the reducer holds, the connection the
// transport reports, and the one failure or block that decides what may be shown.

import Foundation
import OrrerySession
import OrreryTransport
import OrreryWire

extension CompanionSnapshot {
    public init(view: SessionView) {
        self.init(
            session: view.session, runs: view.runs, attention: view.attention,
            artifacts: view.artifact.map { [$0.data.artifactId: $0] } ?? [:],
            connection: view.connection, failure: Self.failure(view.state), isSynthetic: false)
    }

    /// A block wins over any read failure: it is what the session is waiting on.
    static func failure(_ state: SessionState) -> ReadFailure? {
        switch state.block {
        case .revoked?: return ReadFailure(code: .revoked, retryable: false)
        case .identityMismatch?: return ReadFailure(code: .identityMismatch, retryable: false)
        case .versionMismatch?: return ReadFailure(code: .protocolMismatch, retryable: false)
        case nil: break
        }
        switch state.lastFailure {
        case .read(let failure)?: return failure
        case .refused(let reason)?:
            return ReadFailure(code: reason == .tooLarge || reason == .textTooLarge ? .tooLarge : .malformed, retryable: false)
        case nil: return nil
        }
    }
}

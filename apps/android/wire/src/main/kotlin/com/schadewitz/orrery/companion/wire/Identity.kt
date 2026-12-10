// Whether an accepted packet belongs to the enrollment this phone trusts.
package com.schadewitz.orrery.companion.wire

/** The enrollment the app was given at pairing, and holds in protected storage. */
public data class TrustedEnrollment(val workspaceId: String, val principalId: String, val enrollmentId: String)

public enum class IdentityVerdict {
    /** Same workspace, person, enrollment, daemon boot and policy as the current session. */
    MATCH,

    /** Same identity, new daemon boot: reset cursors, rediscover, read snapshots again. */
    NEW_BOOT,

    /** Same identity, new policy: what may be read changed, so cached pages are not current. */
    POLICY_CHANGED,

    /** Another workspace, person or enrollment: block before display and quarantine the cache. */
    MISMATCH,

    /** The packet names nobody (an error before identity was verified): drop protected content. */
    UNVERIFIED,
}

/**
 * Decoding says a packet is well formed; this says whose it is. A packet for another workspace,
 * principal or enrollment decodes perfectly and must never reach the screen, so every read
 * passes through here before it is rendered or cached.
 *
 * @param session the context of the session packet currently in force, or null before one is.
 */
public fun checkIdentity(trusted: TrustedEnrollment, session: PacketContext?, packet: PacketContext?): IdentityVerdict {
    if (packet == null) return IdentityVerdict.UNVERIFIED
    if (packet.workspaceId != trusted.workspaceId ||
        packet.principalId != trusted.principalId ||
        packet.enrollmentId != trusted.enrollmentId
    ) {
        return IdentityVerdict.MISMATCH
    }
    if (session == null) return IdentityVerdict.MATCH
    if (packet.instanceId != session.instanceId) return IdentityVerdict.NEW_BOOT
    if (packet.policyRevision != session.policyRevision) return IdentityVerdict.POLICY_CHANGED
    return IdentityVerdict.MATCH
}

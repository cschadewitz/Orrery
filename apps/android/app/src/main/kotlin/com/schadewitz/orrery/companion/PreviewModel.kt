// What the shell shows: built from decoded packets, and only from ones that pass the identity check.
package com.schadewitz.orrery.companion

import com.schadewitz.orrery.companion.wire.ApprovalStatus
import com.schadewitz.orrery.companion.wire.ApprovalSummary
import com.schadewitz.orrery.companion.wire.ApprovalsPage
import com.schadewitz.orrery.companion.wire.ConnectionData
import com.schadewitz.orrery.companion.wire.Decoded
import com.schadewitz.orrery.companion.wire.IdentityVerdict
import com.schadewitz.orrery.companion.wire.Packet
import com.schadewitz.orrery.companion.wire.PacketContext
import com.schadewitz.orrery.companion.wire.RunSummary
import com.schadewitz.orrery.companion.wire.RunsPage
import com.schadewitz.orrery.companion.wire.SessionData
import com.schadewitz.orrery.companion.wire.TrustedEnrollment
import com.schadewitz.orrery.companion.wire.Version
import com.schadewitz.orrery.companion.wire.checkIdentity

/** The read-only state the three destinations render. There is no write state to hold. */
data class PreviewModel(
    val schema: Version,
    val protocol: Version,
    val runs: List<RunSummary>,
    val pending: List<ApprovalSummary>,
    val connection: ConnectionData?,
)

/**
 * Builds the model from a fixture bundle (the shared `packets.json`). The same two gates a
 * connected client will use apply here: a packet that was refused contributes nothing, and a
 * packet whose identity is not the session's contributes nothing either. Returns null when the
 * bundle holds no accepted session, in which case there is nothing that may be shown.
 */
fun previewModel(bundle: Map<String, Decoded>): PreviewModel? {
    fun accepted(name: String): Packet? = (bundle[name] as? Decoded.Accepted)?.packet

    val sessionPacket = accepted("session") ?: return null
    val session = sessionPacket.data as? SessionData ?: return null
    val context: PacketContext = sessionPacket.context ?: return null
    // In fixture playback the session itself stands in for the pairing record.
    val trusted = TrustedEnrollment(context.workspaceId, context.principalId, context.enrollmentId)

    fun shown(name: String): Packet? =
        accepted(name)?.takeIf { checkIdentity(trusted, context, it.context) == IdentityVerdict.MATCH }

    return PreviewModel(
        schema = sessionPacket.schema,
        protocol = session.protocol,
        runs = (shown("runs")?.data as? RunsPage)?.items.orEmpty(),
        pending = (shown("approvals")?.data as? ApprovalsPage)?.items.orEmpty().filter { it.status == ApprovalStatus.PENDING },
        connection = shown("connected")?.data as? ConnectionData,
    )
}

// How a delivered packet, or a change in the app's lifecycle, changes what the screens may show.
package com.schadewitz.orrery.companion.state

import com.schadewitz.orrery.companion.wire.ApprovalsPage
import com.schadewitz.orrery.companion.wire.ArtifactData
import com.schadewitz.orrery.companion.wire.ArtifactRef
import com.schadewitz.orrery.companion.wire.ConnectionData
import com.schadewitz.orrery.companion.wire.Decoded
import com.schadewitz.orrery.companion.wire.ErrorCode
import com.schadewitz.orrery.companion.wire.ErrorData
import com.schadewitz.orrery.companion.wire.IdentityVerdict
import com.schadewitz.orrery.companion.wire.InvalidatedCollection
import com.schadewitz.orrery.companion.wire.InvalidationData
import com.schadewitz.orrery.companion.wire.Packet
import com.schadewitz.orrery.companion.wire.PacketKind
import com.schadewitz.orrery.companion.wire.ReadCapability
import com.schadewitz.orrery.companion.wire.RunSummary
import com.schadewitz.orrery.companion.wire.RunsPage
import com.schadewitz.orrery.companion.wire.SessionData
import com.schadewitz.orrery.companion.wire.WireRejection
import com.schadewitz.orrery.companion.wire.checkIdentity

/**
 * Applies one answer to a read. The order of the gates is the contract's (contract.md, "Recovery
 * and cache algorithm"):
 *
 * 1. An answer from an older [generation] than the current one is late: it is dropped, so a
 *    response that arrives after a revocation, a new boot or a newer read can restore nothing.
 * 2. A refused packet changes no data; it records a sanitized failure.
 * 3. A packet for another workspace, person or enrollment purges everything shown and blocks.
 *    A packet from a new daemon boot or policy is not shown until a session rediscovers it.
 *    A reply that reports a new policy also clears the old policy's rows and artifact bodies at
 *    once and closes the current generation: nothing but a session read is applied until a new
 *    session verifies, so a late answer from the old policy cannot show its data again.
 * 4. Only then is the packet's content applied, and never over newer state of the same run from
 *    the same daemon boot.
 */
fun CompanionState.deliver(decoded: Decoded, generation: Long): CompanionState {
    if (generation < this.generation) return this
    val trusted = trusted ?: return this
    val packet =
        when (decoded) {
            is Decoded.Rejected -> return copy(failure = failureOf(decoded.reason))
            is Decoded.Accepted -> decoded.packet
        }
    val verdict = checkIdentity(trusted, session?.context, packet.context)
    if (verdict == IdentityVerdict.MISMATCH) return purged(Access.IDENTITY_MISMATCH)
    if (verdict == IdentityVerdict.UNVERIFIED) {
        // Only an error can name nobody. Whatever it says, protected content goes first.
        val error = packet.data as? ErrorData
        return if (error == null) purged(access) else purged(access).error(error)
    }
    if (packet.kind == PacketKind.SESSION) return session(packet, verdict)
    // Waiting for a session under the new policy: every other answer is from the closed scope.
    if (rediscovering) return late(packet)
    // Same identity, but a new policy: the old policy's data goes now, not when a session says so.
    if (verdict == IdentityVerdict.POLICY_CHANGED) return policyChanged()
    // Same identity, but a new boot: rediscover before showing anything it says.
    if (verdict != IdentityVerdict.MATCH) return invalidatedAll()
    // Revoked, denied or blocked: nothing but a new session reopens the screens.
    if (access != Access.OPEN) return this
    return when (val data = packet.data) {
        is RunsPage -> if (can(ReadCapability.RUNS)) runs(packet, data) else this
        is ApprovalsPage -> if (can(ReadCapability.APPROVALS)) approvals(packet, data) else this
        is ArtifactData -> if (can(ReadCapability.ARTIFACTS)) artifact(data) else this
        is ConnectionData -> copy(connection = data)
        is InvalidationData -> invalidation(packet, data)
        is ErrorData -> error(data)
        is SessionData -> this
    }
}

/** The client starts a read in [generation]; anything older is now late. */
fun CompanionState.beginRead(generation: Long): CompanionState = copy(generation = maxOf(this.generation, generation))

/**
 * The app left the foreground. Artifact bodies are memory-only and go now; what remains is no
 * longer current, whatever the transport says, until a read after returning replaces it.
 */
fun CompanionState.background(): CompanionState = invalidatedAll().copy(artifacts = emptyMap())

/** The app returned: a new generation of reads, and nothing held counts as current. */
fun CompanionState.foreground(generation: Long): CompanionState = beginRead(generation).invalidatedAll()

/** The monotonic clock moved on. Summaries past their lifetime are gone, not stale. */
fun CompanionState.advance(seconds: Long): CompanionState {
    val later = now + seconds
    fun <T> Section<T>.live(): Section<T>? = takeIf { later - it.receivedAt < SUMMARY_TTL_SECONDS }
    val runs = runs?.live()
    val approvals = approvals?.live()
    return copy(
        now = later,
        runs = runs,
        approvals = approvals,
        // Evidence is reachable only through a summary that refers to it.
        artifacts = if (runs == null && approvals == null) emptyMap() else artifacts,
    )
}

/**
 * Hints arrived while reads were pending. Past the buffer, which hints they were is lost: cancel
 * the outstanding reads and treat both collections as needing a full read.
 */
fun CompanionState.hints(count: Long): CompanionState =
    when {
        count <= 0 -> this
        count > HINT_BUFFER -> invalidatedAll().copy(generation = generation + 1)
        else -> copy(runs = runs?.copy(invalidated = true), approvals = approvals?.copy(invalidated = true))
    }

private fun CompanionState.can(capability: ReadCapability): Boolean = session?.capabilities?.contains(capability) ?: true

private fun CompanionState.session(packet: Packet, verdict: IdentityVerdict): CompanionState {
    val data = packet.data as? SessionData ?: return this
    val context = packet.context ?: return this
    val view = SessionView(context, packet.schema, data.protocol, data.capabilities, data.visibility, packet.asOf)
    val previous = session?.context
    // A new boot can come with a new policy; the identity check names only the boot then.
    val newPolicy = verdict == IdentityVerdict.POLICY_CHANGED || (previous != null && previous.policyRevision != context.policyRevision)
    val newBoot = verdict == IdentityVerdict.NEW_BOOT
    var next = this
    // A new policy changes what may be read: the old scope's pages and bodies are discarded, and
    // other answers still in flight from this generation are late. When a reply already reported
    // the change, that was done then, and this session is the read that verifies the new scope.
    if (newPolicy && !rediscovering) next = next.policyChanged()
    // A new boot resets cursors and per-run sequences; held rows are last observed only, and are
    // never compared with the new boot's sequences (see [Section.instanceId]).
    if (newBoot) next = next.invalidatedAll().copy(hintedSeq = emptyMap())
    return next.copy(session = view, access = Access.OPEN, failure = null, rediscovering = false)
}

/**
 * A reply reported a policy the verified session does not hold. What the old policy allowed may
 * no longer be allowed, so its rows and artifact bodies go now rather than waiting, marked stale,
 * for rediscovery; the generation closes so every answer still in flight is late; and until a
 * session read verifies the new scope, nothing else is applied.
 */
private fun CompanionState.policyChanged(): CompanionState =
    copy(
        generation = generation + 1,
        runs = null,
        approvals = null,
        artifacts = emptyMap(),
        hintedSeq = emptyMap(),
        rediscovering = true,
    )

/** An answer from a closed scope: only an error that removes content may still act. */
private fun CompanionState.late(packet: Packet): CompanionState {
    val error = packet.data as? ErrorData ?: return this
    return when (error.code) {
        ErrorCode.REVOKED, ErrorCode.DENIED, ErrorCode.IDENTITY_MISMATCH -> error(error)
        else -> this
    }
}

private fun CompanionState.runs(packet: Packet, page: RunsPage): CompanionState {
    // A changed revision under a cursor: discard the pages and read page one again.
    if (page.restartRequired) return copy(runs = null)
    val boot = packet.context?.instanceId
    // Sequences restart with each boot: rows held from another boot are replaced, never compared.
    val held = runs?.takeIf { it.instanceId == boot }?.items.orEmpty().associateBy { it.id }
    // Never overwrite newer state of a run with an older observation of it in the same boot.
    val items = page.items.map { incoming -> held[incoming.id]?.takeIf { it.observedSeq > incoming.observedSeq } ?: incoming }
    val behind = items.any { run -> (hintedSeq[run.id] ?: Long.MIN_VALUE) > run.observedSeq }
    return copy(
        runs = Section(items, packet.asOf, now, partial = page.truncated || page.nextCursor != null, invalidated = behind, instanceId = boot),
        failure = null,
    )
}

private fun CompanionState.approvals(packet: Packet, page: ApprovalsPage): CompanionState {
    if (page.restartRequired) return copy(approvals = null)
    return copy(
        approvals = Section(page.items, packet.asOf, now, partial = page.truncated || page.nextCursor != null),
        failure = null,
    )
}

/**
 * Evidence is kept only when a run or decision this phone was allowed to read refers to it, so
 * an artifact bound to another run cannot stand in for the one that was asked for.
 */
private fun CompanionState.artifact(data: ArtifactData): CompanionState {
    val ref = ArtifactRef(data.runId, data.stepRunId, data.artifactId)
    val referenced =
        runs?.items.orEmpty().any { ref in it.artifacts } || approvals?.items.orEmpty().any { ref in it.artifacts }
    return if (referenced) copy(artifacts = artifacts + (ref to data)) else this
}

private fun CompanionState.invalidation(packet: Packet, hint: InvalidationData): CompanionState {
    val runId = hint.runId
    val seq = hint.seq
    return when (hint.collection) {
        InvalidatedCollection.APPROVALS -> copy(approvals = approvals?.copy(invalidated = true))
        InvalidatedCollection.RUNS -> {
            if (runId == null || seq == null) return copy(runs = runs?.copy(invalidated = true))
            // Only a row from the hint's own boot can already cover it.
            val held: RunSummary? =
                runs?.takeIf { it.instanceId == packet.context?.instanceId }?.items?.firstOrNull { it.id == runId }
            // A hint the snapshot already covers changes nothing.
            if (held != null && held.observedSeq >= seq) return this
            // A gap forces a fresh run read and a fresh approval read.
            copy(
                hintedSeq = hintedSeq + (runId to maxOf(seq, hintedSeq[runId] ?: seq)),
                runs = runs?.copy(invalidated = true),
                approvals = approvals?.copy(invalidated = true),
            )
        }
    }
}

private fun CompanionState.error(error: ErrorData): CompanionState =
    when (error.code) {
        ErrorCode.REVOKED -> purged(Access.REVOKED)
        ErrorCode.DENIED -> purged(Access.DENIED)
        ErrorCode.IDENTITY_MISMATCH -> purged(Access.IDENTITY_MISMATCH)
        ErrorCode.UNAVAILABLE -> copy(failure = Failure(FailureKind.UNAVAILABLE, error.retryable))
        ErrorCode.CAPABILITY_MISSING -> copy(failure = Failure(FailureKind.CAPABILITY_MISSING, error.retryable))
        ErrorCode.MALFORMED -> copy(failure = Failure(FailureKind.MALFORMED, error.retryable))
        ErrorCode.TOO_LARGE -> copy(failure = Failure(FailureKind.TOO_LARGE, error.retryable))
        ErrorCode.PROTOCOL_MISMATCH -> copy(failure = Failure(FailureKind.INCOMPATIBLE, retryable = false))
    }

/** Removes every protected row, cancels outstanding reads and records why. */
private fun CompanionState.purged(access: Access): CompanionState =
    copy(
        access = access,
        generation = generation + 1,
        runs = null,
        approvals = null,
        artifacts = emptyMap(),
        hintedSeq = emptyMap(),
        failure = null,
        rediscovering = false,
    )

private fun CompanionState.invalidatedAll(): CompanionState =
    copy(runs = runs?.copy(invalidated = true), approvals = approvals?.copy(invalidated = true))

private fun failureOf(reason: WireRejection): Failure =
    when (reason) {
        WireRejection.INCOMPATIBLE_SCHEMA, WireRejection.INCOMPATIBLE_PROTOCOL, WireRejection.NOT_READ_ONLY ->
            Failure(FailureKind.INCOMPATIBLE, retryable = false)
        WireRejection.TOO_LARGE -> Failure(FailureKind.TOO_LARGE, retryable = true)
        else -> Failure(FailureKind.MALFORMED, retryable = true)
    }

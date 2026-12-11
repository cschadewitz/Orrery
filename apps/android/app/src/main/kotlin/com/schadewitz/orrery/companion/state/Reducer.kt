// How a delivery, or a change in the app's lifecycle, changes what the screens may show.
package com.schadewitz.orrery.companion.state

import com.schadewitz.orrery.companion.wire.ArtifactData
import com.schadewitz.orrery.companion.wire.AttentionItem
import com.schadewitz.orrery.companion.wire.AttentionPage
import com.schadewitz.orrery.companion.wire.Capability
import com.schadewitz.orrery.companion.wire.ConnectionData
import com.schadewitz.orrery.companion.wire.Decoded
import com.schadewitz.orrery.companion.wire.Delivery
import com.schadewitz.orrery.companion.wire.ErrorCode
import com.schadewitz.orrery.companion.wire.ErrorData
import com.schadewitz.orrery.companion.wire.IdentityVerdict
import com.schadewitz.orrery.companion.wire.InvalidatedCollection
import com.schadewitz.orrery.companion.wire.Invalidation
import com.schadewitz.orrery.companion.wire.Packet
import com.schadewitz.orrery.companion.wire.PacketKind
import com.schadewitz.orrery.companion.wire.ReadResource
import com.schadewitz.orrery.companion.wire.RunSummary
import com.schadewitz.orrery.companion.wire.RunsPage
import com.schadewitz.orrery.companion.wire.SessionData
import com.schadewitz.orrery.companion.wire.WireRejection
import com.schadewitz.orrery.companion.wire.checkIdentity

/**
 * Applies one delivery: a reply to a `mobile.*` read, a `mobile.invalidated` notification, or
 * something the client's own transport reports. The order of the gates is the recovery algorithm
 * of the read contract:
 *
 * 1. A delivery from an older [generation] than the current one is late: it is dropped, so an
 *    answer that arrives after a revocation, a new boot or a newer read can restore nothing.
 * 2. A refused reply changes no data; it records a sanitized failure. A refused notification is
 *    still a reason to read again: everything held is marked stale.
 * 3. A reply for another workspace, person or enrollment purges everything shown and blocks.
 *    A reply from a new daemon boot or policy is not shown until a session rediscovers it, and
 *    a new boot discards every artifact body at once: ids can repeat across boots, so a body
 *    read under the old boot must never sit beside a row read under the new one.
 *    A reply that reports a new policy also clears the old policy's rows and artifact bodies at
 *    once and closes the current generation: nothing but a session read is applied until a new
 *    session verifies, so a late answer from the old policy cannot show its data again.
 * 4. Only then is the reply's content applied, and never over newer state of the same run from
 *    the same daemon boot.
 *
 * This applies a reply without matching it to a read; a read client delivers replies through the
 * ticketed overload, which first checks that the reply answers a read still outstanding.
 */
fun CompanionState.deliver(delivery: Delivery, generation: Long): CompanionState {
    if (generation < this.generation) return this
    if (trusted == null) return this
    return when (delivery) {
        is Delivery.Reply -> reply(delivery.decoded)
        is Delivery.Notification -> notification(delivery.decoded)
        is Delivery.Local ->
            when (val event = delivery.event) {
                is ConnectionData -> copy(connection = event)
                is ErrorData -> error(event)
            }
    }
}

private fun CompanionState.reply(decoded: Decoded<Packet>): CompanionState {
    val packet =
        when (decoded) {
            is Decoded.Rejected -> return copy(failure = failureOf(decoded.reason))
            is Decoded.Accepted -> decoded.value
        }
    val trusted = trusted ?: return this
    val verdict = checkIdentity(trusted, session?.context, packet.context)
    if (verdict == IdentityVerdict.MISMATCH) return purged(Access.IDENTITY_MISMATCH)
    if (packet.kind == PacketKind.SESSION) return session(packet, verdict)
    // Waiting for a session under the new policy: every other answer is from the closed scope.
    if (rediscovering) return this
    // Same identity, but a new policy: the old policy's data goes now, not when a session says so.
    if (verdict == IdentityVerdict.POLICY_CHANGED) return policyChanged()
    // Same identity, but a new boot: rediscover before showing anything it says. Bodies read
    // under the old boot go now; the rows stay, marked last observed.
    if (verdict != IdentityVerdict.MATCH) return invalidatedAll().copy(artifacts = emptyMap())
    // Revoked, denied or blocked: nothing but a new session reopens the screens.
    if (access != Access.OPEN) return this
    return when (val data = packet.data) {
        is RunsPage -> if (can(Capability.RUNS)) runs(packet, data) else this
        is AttentionPage -> if (can(Capability.ATTENTION)) attention(packet, data) else this
        is ArtifactData -> if (can(Capability.ARTIFACT)) artifact(packet, data) else this
        is SessionData -> this
    }
}

/**
 * Applies a delivery that arrived on [ticket]. A reply, or a read's sanitized failure, needs an
 * outstanding read on that ticket for the resource it answers: a duplicate on an answered ticket,
 * a reply on a ticket never issued or cancelled, and a reply for another resource are dropped
 * before any state changes, and in the last case the ticket stays open for its own reply. A
 * refused reply or a failure names no resource, so it answers whichever read the ticket began.
 * Notifications and connection events answer no read and need no ticket.
 */
fun CompanionState.deliver(delivery: Delivery, generation: Long, ticket: String): CompanionState {
    if (generation < this.generation || trusted == null) return this
    if (!answersARead(delivery)) return deliver(delivery, generation)
    val open = outstanding[ticket] ?: return this
    val answers = resourceOf(delivery)
    if (answers != null && answers != open) return this
    return copy(outstanding = outstanding - ticket).deliver(delivery, generation)
}

/** Whether [delivery] is the answer to a read, which a ticket must match. */
fun answersARead(delivery: Delivery): Boolean =
    when (delivery) {
        is Delivery.Reply -> true
        is Delivery.Notification -> false
        is Delivery.Local -> delivery.event is ErrorData
    }

/** The resource a reply answers, or null when it names none (a refused reply, a failure, or not a reply). */
fun resourceOf(delivery: Delivery): ReadResource? =
    ((delivery as? Delivery.Reply)?.decoded as? Decoded.Accepted<Packet>)?.value?.kind?.let(ReadResource::of)

/** The client starts a read in [generation]; anything older is now late, and its reads are cancelled. */
fun CompanionState.beginRead(generation: Long): CompanionState =
    if (generation > this.generation) copy(generation = generation, outstanding = emptyMap()) else this

/**
 * The client starts a read of [resource] on [ticket] in [generation]. A read from a generation
 * that has already closed starts nothing: its reply would be late.
 */
fun CompanionState.beginRead(ticket: String, resource: ReadResource, generation: Long): CompanionState {
    if (generation < this.generation) return this
    val next = beginRead(generation)
    return next.copy(outstanding = next.outstanding + (ticket to resource))
}

/**
 * The app left the foreground. Artifact bodies are memory-only and go now; what remains is no
 * longer current, whatever the transport says, until a read after returning replaces it.
 */
fun CompanionState.background(): CompanionState = invalidatedAll().copy(artifacts = emptyMap(), foregrounded = false)

/** The app returned: a new generation of reads, and nothing held counts as current. */
fun CompanionState.foreground(generation: Long): CompanionState = beginRead(generation).invalidatedAll().copy(foregrounded = true)

/**
 * The monotonic clock moved on. Summaries past their lifetime are gone, not stale. While the app
 * is foregrounded with a verified session, a summary held [PERIODIC_REREAD_SECONDS] or longer is
 * marked due for a reread (#2112), the same mark a notification leaves, so a change whose
 * notification the daemon dropped is still picked up. The next successful read clears it.
 */
fun CompanionState.advance(seconds: Long): CompanionState {
    val later = now + seconds
    val periodic = periodicRereadApplies()
    fun <T> Section<T>.live(): Section<T>? =
        takeIf { later - it.receivedAt < SUMMARY_TTL_SECONDS }
            ?.let { if (periodic && later - it.receivedAt >= PERIODIC_REREAD_SECONDS) it.copy(invalidated = true) else it }
    val runs = runs?.live()
    val attention = attention?.live()
    return copy(
        now = later,
        runs = runs,
        attention = attention,
        // Evidence is reachable only through a summary that refers to it.
        artifacts = if (runs == null && attention == null) emptyMap() else artifacts,
    )
}

/**
 * Whether the periodic reread runs: foregrounded, paired, with a verified session that is open and
 * not rediscovering a new policy. A revocation, a denial or an identity mismatch stops it, and so
 * does a policy change until a new session verifies.
 */
private fun CompanionState.periodicRereadApplies(): Boolean =
    foregrounded && trusted != null && session != null && access == Access.OPEN && !rediscovering

/**
 * The collections a read client should read again now: each held one marked not current, by a
 * notification or by the periodic reread, that the verified session still offers. Empty when the
 * periodic reread does not apply ([periodicRereadApplies]); a client then reads only on its own
 * lifecycle (foreground, rediscovery). Reads nothing itself.
 */
fun CompanionState.rereadsDue(): Set<ReadResource> {
    if (!periodicRereadApplies()) return emptySet()
    val due = LinkedHashSet<ReadResource>()
    if (runs?.invalidated == true && can(Capability.RUNS)) due += ReadResource.RUNS
    if (attention?.invalidated == true && can(Capability.ATTENTION)) due += ReadResource.ATTENTION
    return due
}

/**
 * Hints arrived while reads were pending. Past the buffer, which hints they were is lost: cancel
 * the outstanding reads and treat both collections as needing a full read.
 */
fun CompanionState.hints(count: Long): CompanionState =
    when {
        count <= 0 -> this
        count > HINT_BUFFER -> invalidatedAll().copy(generation = generation + 1, outstanding = emptyMap())
        else -> invalidatedAll()
    }

/** Before a session says otherwise (fixture playback), every read is assumed offered. */
private fun CompanionState.can(capability: Capability): Boolean = session?.capabilities?.contains(capability) ?: true

private fun CompanionState.session(packet: Packet, verdict: IdentityVerdict): CompanionState {
    val data = packet.data as? SessionData ?: return this
    val context = packet.context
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
    // A new boot resets cursors, per-run sequences and live asks; held rows are last observed
    // only, and are never compared with the new boot's sequences (see [Section.instanceId]).
    // Artifact bodies go: the new boot may reuse their run, step and artifact ids, and no body
    // has been read under it yet.
    if (newBoot) next = next.invalidatedAll().copy(hintedSeq = emptyMap(), artifacts = emptyMap())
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
        attention = null,
        artifacts = emptyMap(),
        hintedSeq = emptyMap(),
        rediscovering = true,
        outstanding = emptyMap(),
    )

private fun CompanionState.runs(packet: Packet, page: RunsPage): CompanionState {
    // A changed revision under a cursor: discard the pages and read page one again.
    if (page.restartRequired) return copy(runs = null)
    val boot = packet.context.instanceId
    // Sequences restart with each boot: rows held from another boot are replaced, never compared.
    val held = runs?.takeIf { it.instanceId == boot }?.items.orEmpty().associateBy { it.runId }
    // Never overwrite newer state of a run with an older observation of it in the same boot.
    val items = page.items.map { incoming -> held[incoming.runId]?.takeIf { it.observedSeq > incoming.observedSeq } ?: incoming }
    val behind = items.any { run -> (hintedSeq[run.runId] ?: Long.MIN_VALUE) > run.observedSeq }
    return copy(
        runs = Section(items, packet.asOf, now, partial = page.truncated || page.nextCursor != null, invalidated = behind, instanceId = boot),
        failure = null,
    )
}

private fun CompanionState.attention(packet: Packet, page: AttentionPage): CompanionState =
    copy(
        attention =
            Section(page.items, packet.asOf, now, partial = page.truncated || page.nextCursor != null, instanceId = packet.context.instanceId),
        failure = null,
    )

/**
 * Evidence is kept only when a run or an attention item this phone was allowed to read, in the
 * same daemon boot, refers to it, so an artifact bound to another run, or a row from another
 * boot that happens to share its ids, cannot stand in for the one that was asked for. The body
 * is held with the boot it was read under.
 */
private fun CompanionState.artifact(packet: Packet, data: ArtifactData): CompanionState {
    val boot = packet.context.instanceId
    val key = ArtifactKey(data.runId, data.stepRunId, data.artifactId)
    val byRun =
        runs?.takeIf { it.instanceId == boot }?.items.orEmpty().any { run ->
            run.runId == data.runId && run.artifacts.any { it.artifactId == data.artifactId && it.stepRunId == data.stepRunId }
        }
    val byAttention =
        attention?.takeIf { it.instanceId == boot }?.items.orEmpty().filterIsInstance<AttentionItem>().any { item ->
            item.runId == data.runId &&
                data.artifactId in item.evidenceArtifactIds &&
                (item.stepRunId == null || item.stepRunId == data.stepRunId)
        }
    return if (byRun || byAttention) copy(artifacts = artifacts + (key to HeldArtifact(data, boot))) else this
}

/**
 * A `mobile.invalidated` hint: read again. It carries no content and no identity, so it can only
 * mark what is held as not current; it never shows or removes anything by itself.
 */
private fun CompanionState.notification(decoded: Decoded<Invalidation>): CompanionState {
    // A closed scope, or nothing that may be shown: there is nothing a hint could mark.
    if (rediscovering || access != Access.OPEN) return this
    // A hint this build cannot read still says something changed: read everything again.
    val hint =
        when (decoded) {
            is Decoded.Rejected -> return invalidatedAll()
            is Decoded.Accepted -> decoded.value
        }
    val runId = hint.runId
    val seq = hint.seq
    return when (hint.collection) {
        InvalidatedCollection.SESSION -> invalidatedAll()
        InvalidatedCollection.ATTENTION -> copy(attention = attention?.copy(invalidated = true))
        InvalidatedCollection.RUNS -> {
            if (runId == null || seq == null) return copy(runs = runs?.copy(invalidated = true))
            // A notification arrives on the session's connection, so it speaks for that boot.
            // Only a row from that boot can already cover it.
            val boot = session?.context?.instanceId ?: runs?.instanceId
            val held: RunSummary? = runs?.takeIf { it.instanceId == boot }?.items?.firstOrNull { it.runId == runId }
            // A hint the snapshot already covers changes nothing.
            if (held != null && held.observedSeq >= seq) return this
            // A gap forces a fresh run read and a fresh attention read.
            copy(
                hintedSeq = hintedSeq + (runId to maxOf(seq, hintedSeq[runId] ?: seq)),
                runs = runs?.copy(invalidated = true),
                attention = attention?.copy(invalidated = true),
            )
        }
    }
}

/**
 * A read failed, and the client's transport sanitized it to a code. A revocation, a denial or an
 * identity mismatch removes everything, whatever state the screens are in, a closed scope
 * included. Any other failure is recorded only while the screens are open.
 */
private fun CompanionState.error(error: ErrorData): CompanionState =
    when (error.code) {
        ErrorCode.REVOKED -> purged(Access.REVOKED)
        ErrorCode.DENIED -> purged(Access.DENIED)
        ErrorCode.IDENTITY_MISMATCH -> purged(Access.IDENTITY_MISMATCH)
        else ->
            if (rediscovering || access != Access.OPEN) {
                this
            } else {
                copy(failure = failureOf(error))
            }
    }

private fun failureOf(error: ErrorData): Failure =
    when (error.code) {
        ErrorCode.CAPABILITY_MISSING -> Failure(FailureKind.CAPABILITY_MISSING, error.retryable)
        ErrorCode.MALFORMED -> Failure(FailureKind.MALFORMED, error.retryable)
        ErrorCode.TOO_LARGE -> Failure(FailureKind.TOO_LARGE, error.retryable)
        ErrorCode.PROTOCOL_MISMATCH -> Failure(FailureKind.INCOMPATIBLE, retryable = false)
        else -> Failure(FailureKind.UNAVAILABLE, error.retryable)
    }

/** Removes every protected row, cancels outstanding reads and records why. */
private fun CompanionState.purged(access: Access): CompanionState =
    copy(
        access = access,
        generation = generation + 1,
        runs = null,
        attention = null,
        artifacts = emptyMap(),
        hintedSeq = emptyMap(),
        failure = null,
        rediscovering = false,
        outstanding = emptyMap(),
    )

private fun CompanionState.invalidatedAll(): CompanionState =
    copy(runs = runs?.copy(invalidated = true), attention = attention?.copy(invalidated = true))

private fun failureOf(reason: WireRejection): Failure =
    when (reason) {
        WireRejection.SCHEMA_MAJOR, WireRejection.PROTOCOL_MAJOR -> Failure(FailureKind.INCOMPATIBLE, retryable = false)
        WireRejection.TOO_LARGE, WireRejection.TEXT_TOO_LARGE -> Failure(FailureKind.TOO_LARGE, retryable = true)
        else -> Failure(FailureKind.MALFORMED, retryable = true)
    }

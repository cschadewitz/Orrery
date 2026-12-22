// Which camera scan is current, so a decode that finishes after the scan ended is thrown away.
package com.schadewitz.orrery.companion.client

/**
 * Owns the pairing screen's scans, one at a time. A decoder runs off the main thread and reports
 * later; by then the person may have pressed Stop scanning, left the screen, or started another
 * scan. Each scan therefore gets a [ScanTicket] from [start], and every decoded frame comes back
 * with the ticket it was decoded under. [offer] passes a frame to the scan's own [PairingScanGate]
 * only while that ticket is still current; a stale frame never reaches a gate, and so never the
 * pairing model.
 *
 * A ticket stops being current, synchronously, when:
 * - [stop] is called (the Stop button, or the screen going away),
 * - [end] is called with it (the scanner view being disposed),
 * - [start] begins a newer scan, or
 * - its gate accepts a payload (one scan starts at most one pairing).
 *
 * Safe to call from any thread.
 */
public class ScanSession(private val clock: TransportClock = TransportClock.SYSTEM) {
    private var epoch = 0L
    private var gate: PairingScanGate? = null

    /** Begins a new scan with a fresh gate. Any earlier ticket is stale from now on. */
    @Synchronized
    public fun start(): ScanTicket {
        epoch += 1
        gate = PairingScanGate(clock)
        return ScanTicket(epoch)
    }

    /** Ends whatever scan is current. Every ticket handed out so far is stale from now on. */
    @Synchronized
    public fun stop() {
        epoch += 1
        gate = null
    }

    /** Ends the scan [ticket] belongs to, if it is still current; a newer scan is left alone. */
    @Synchronized
    public fun end(ticket: ScanTicket) {
        if (ticket.epoch == epoch) stop()
    }

    /** Whether frames decoded under [ticket] would still be looked at. */
    @Synchronized
    public fun isCurrent(ticket: ScanTicket): Boolean = gate != null && ticket.epoch == epoch

    /**
     * The texts decoded from one frame under [ticket]. A stale ticket is [ScanVerdict.Ignored]
     * without reaching any gate. An accepted payload ends the scan.
     */
    @Synchronized
    public fun offer(ticket: ScanTicket, texts: List<String?>): ScanVerdict {
        val current = gate
        if (current == null || ticket.epoch != epoch) return ScanVerdict.Ignored
        val verdict = current.offer(texts)
        if (verdict is ScanVerdict.Accepted) stop()
        return verdict
    }
}

/** One scan's identity, carried by every frame decoded for it. */
public class ScanTicket internal constructor(internal val epoch: Long) {
    override fun toString(): String = "ScanTicket($epoch)"
}

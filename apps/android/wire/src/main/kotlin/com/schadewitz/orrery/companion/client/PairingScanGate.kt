// What the app's QR scanner does with the texts it decodes, frame after frame.
package com.schadewitz.orrery.companion.client

import java.security.MessageDigest

/**
 * Stands between the camera's decoder and the pairing model. A scanner reports the same code many
 * times a second, and may see other codes too; the person should see one answer:
 *
 * - The first text that is a valid [PairingPayload] wins. Every later offer is [ScanVerdict.Ignored],
 *   so one scan starts at most one pairing.
 * - A text that is not a usable payload is [ScanVerdict.Refused] once, with a fixed reason and none
 *   of its text; the same text seen again is ignored until a different one is refused.
 * - Blank texts are ignored.
 *
 * It keeps the winning text only to hand it on, and of a refused text only a digest, so a payload
 * that was refused (an expired one, say) is not held in memory. Safe to call from any thread.
 */
public class PairingScanGate(private val clock: TransportClock = TransportClock.SYSTEM) {
    private var done = false
    private var lastRefused: ByteArray? = null

    /** True once a payload was accepted: the scanner should stop. */
    @get:Synchronized
    public val finished: Boolean
        get() = done

    /** The texts decoded from one frame, in the decoder's order. */
    @Synchronized
    public fun offer(texts: List<String?>): ScanVerdict {
        if (done) return ScanVerdict.Ignored
        var firstRefusal: Pair<String, PairingPayloadError>? = null
        for (text in texts) {
            if (text.isNullOrBlank()) continue
            when (val parsed = PairingPayload.parse(text, clock.wallMillis())) {
                is PairingParse.Parsed -> {
                    done = true
                    lastRefused = null
                    return ScanVerdict.Accepted(text)
                }
                is PairingParse.Refused -> if (firstRefusal == null) firstRefusal = text to parsed.error
            }
        }
        val (text, error) = firstRefusal ?: return ScanVerdict.Ignored
        val digest = digest(text)
        if (lastRefused?.let { MessageDigest.isEqual(it, digest) } == true) return ScanVerdict.Ignored
        lastRefused = digest
        return ScanVerdict.Refused(error)
    }

    /** One decoded text. */
    public fun offer(text: String?): ScanVerdict = offer(listOf(text))

    private fun digest(text: String): ByteArray = MessageDigest.getInstance("SHA-256").digest(text.toByteArray(Charsets.UTF_8))
}

/** What one frame's texts mean for the scanner. */
public sealed interface ScanVerdict {
    /** Nothing new: keep scanning (or, once [PairingScanGate.finished], stay stopped). */
    public data object Ignored : ScanVerdict

    /** A valid payload's text, for the pairing model. Stop scanning. Never printed. */
    public class Accepted(public val text: String) : ScanVerdict {
        override fun toString(): String = "Accepted(<redacted>)"
    }

    /** A code that is not a usable payload. Show the reason's fixed words and keep scanning. */
    public data class Refused(public val error: PairingPayloadError) : ScanVerdict
}

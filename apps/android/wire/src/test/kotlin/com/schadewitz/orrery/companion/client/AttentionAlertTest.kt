// Data-only FCM messages, exactly as the daemon writes them, read against the two fixed templates;
// anything else shows nothing.
package com.schadewitz.orrery.companion.client

import com.schadewitz.orrery.companion.wire.JsonValue
import com.schadewitz.orrery.companion.wire.StrictJson
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertNull

class AttentionAlertTest {
    private val hint = "a-_9AAAAAAAAAAAAAAAAAA"

    // The daemon's own output, copied verbatim: `mobilePushFcmData(mobilePushPayload(template))` in
    // packages/protocol/src/mobile-push.ts, printed with JSON.stringify by tsx for
    //   { kind: "attention-waiting", waiting: 2, hint }
    //   { kind: "attention-waiting", waiting: 5000000, hint }   (clamped to 999999)
    //   { kind: "attention-failed", hint }
    private val daemonWaiting =
        """{"locKey":"ATTENTION_WAITING","count":"2","badge":"2","threadId":"attention","category":"ORRERY_ATTENTION","h":"a-_9AAAAAAAAAAAAAAAAAA"}"""
    private val daemonWaitingMax =
        """{"locKey":"ATTENTION_WAITING","count":"999999","badge":"999999","threadId":"attention","category":"ORRERY_ATTENTION","h":"a-_9AAAAAAAAAAAAAAAAAA"}"""
    private val daemonFailed =
        """{"locKey":"ATTENTION_FAILED","badge":"0","threadId":"attention","category":"ORRERY_ATTENTION","h":"a-_9AAAAAAAAAAAAAAAAAA"}"""

    /** A flat JSON object of strings, as RemoteMessage.getData() would hold it. */
    private fun data(json: String): Map<String, String> {
        val root = StrictJson.parse(json.toByteArray()) as JsonValue.Obj
        return root.members.mapValues { (it.value as JsonValue.Str).value }
    }

    private fun waiting(vararg changes: Pair<String, String>) = data(daemonWaiting) + changes

    private fun failed(vararg changes: Pair<String, String>) = data(daemonFailed) + changes

    @Test
    fun `the daemon's two templates map to their tiers and channels`() {
        val alert = assertNotNull(AttentionAlert.read(data(daemonWaiting)))
        assertEquals(AlertTier.WAITING, alert.tier)
        assertEquals("orrery.attention.waiting", alert.tier.channelId)
        assertEquals(PushHint.of(hint), alert.hint)
        assertEquals(AlertTier.WAITING, AttentionAlert.read(data(daemonWaitingMax))?.tier)
        val failure = assertNotNull(AttentionAlert.read(data(daemonFailed)))
        assertEquals(AlertTier.FAILED, failure.tier)
        assertEquals("orrery.attention.failed", failure.tier.channelId)
        // The schema does not tie count to badge; neither is shown.
        assertEquals(AlertTier.WAITING, AttentionAlert.read(waiting("count" to "1", "badge" to "7"))?.tier)
    }

    @Test
    fun `nothing read from a message surfaces`() {
        val alert = assertNotNull(AttentionAlert.read(waiting()))
        assertFalse(alert.toString().contains(hint))
        assertFalse(alert.toString().contains("2"))
        assertFalse(alert.hint.toString().contains(hint))
    }

    @Test
    fun `anything that is not exactly a template is dropped`() {
        val refused =
            listOf(
                null,
                emptyMap(),
                mapOf("h" to hint),
                // Unknown or extra members, the old APNs-style names included.
                waiting("title" to "Deploy prod?"),
                failed("pad" to "x"),
                waiting() - "locKey" + ("loc-key" to "ATTENTION_WAITING"),
                waiting() - "threadId" + ("thread-id" to "attention"),
                // Another template, or the right one in another case.
                waiting("locKey" to "ATTENTION_ANSWERED"),
                waiting("locKey" to "attention_waiting"),
                failed("locKey" to "ATTENTION_WAITING"),
                waiting("locKey" to "ATTENTION_FAILED"),
                // Thread and category are fixed.
                waiting("threadId" to "other"),
                waiting() - "threadId",
                waiting("category" to "ORRERY_ATTENTION_REPLY"),
                failed() - "category",
                // The hint.
                waiting() - "h",
                waiting("h" to "short"),
                waiting("h" to hint + "A"),
                waiting("h" to "AAAAAAAAAAAAAAAAAAAAA="),
                waiting("h" to "AAAAAAAAAAAAAAAAAAAAA+"),
                // The count: ^[1-9][0-9]{0,5}$, and only on a waiting alert.
                waiting() - "count",
                waiting("count" to "0"),
                waiting("count" to "01"),
                waiting("count" to "-1"),
                waiting("count" to "1000000"),
                waiting("count" to "two"),
                waiting("count" to ""),
                waiting("count" to "١"),
                failed("count" to "3"),
                failed("count" to "0"),
                // The badge: the same pattern on a waiting alert, exactly "0" on a failure.
                waiting() - "badge",
                waiting("badge" to "0"),
                waiting("badge" to "1000000"),
                waiting("badge" to " 2"),
                failed() - "badge",
                failed("badge" to "1"),
                failed("badge" to "00"),
            )
        for (data in refused) {
            assertNull(AttentionAlert.read(data), "accepted $data")
            assertEquals(NotificationTap.IGNORE, NotificationTap.route(data))
        }
    }

    @Test
    fun `a tap on either template opens Attention, whatever the hint`() {
        assertEquals(NotificationTap.ATTENTION, NotificationTap.route(waiting()))
        assertEquals(NotificationTap.ATTENTION, NotificationTap.route(failed("h" to "ZZZZZZZZZZZZZZZZZZZZZZ")))
    }

    @Test
    fun `the alerts step follows the choice first, then the permission`() {
        // Not chosen: the explanation, even when the system already allows notifications (Android 12 and earlier).
        for (authorization in AlertAuthorization.entries) {
            assertEquals(AlertsStep.EXPLAIN, AlertsStep.next(AlertsConsent.UNASKED, authorization))
            assertEquals(AlertsStep.OFF, AlertsStep.next(AlertsConsent.DECLINED, authorization))
        }
        assertEquals(AlertsStep.REGISTER, AlertsStep.next(AlertsConsent.OPTED_IN, AlertAuthorization.ALLOWED))
        assertEquals(AlertsStep.PERMISSION, AlertsStep.next(AlertsConsent.OPTED_IN, AlertAuthorization.UNDECIDED))
        assertEquals(AlertsStep.DENIED, AlertsStep.next(AlertsConsent.OPTED_IN, AlertAuthorization.REFUSED))
    }
}

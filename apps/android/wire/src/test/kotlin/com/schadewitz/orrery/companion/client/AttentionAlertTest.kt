// Data-only FCM messages read against the two fixed templates; anything else shows nothing.
package com.schadewitz.orrery.companion.client

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertNull

class AttentionAlertTest {
    private val hint = "AAAAAAAAAAAAAAAAAAAAAA".replaceRange(0, 4, "a-_9")

    private fun waiting(vararg extra: Pair<String, String>) = mapOf("loc-key" to "ATTENTION_WAITING", "count" to "2", "h" to hint) + extra

    private fun failed(vararg extra: Pair<String, String>) = mapOf("loc-key" to "ATTENTION_FAILED", "h" to hint) + extra

    @Test
    fun `the two templates map to their tiers and channels`() {
        val alert = assertNotNull(AttentionAlert.read(waiting()))
        assertEquals(AlertTier.WAITING, alert.tier)
        assertEquals("orrery.attention.waiting", alert.tier.channelId)
        assertEquals(AlertTier.FAILED, AttentionAlert.read(failed())?.tier)
        assertEquals("orrery.attention.failed", AlertTier.FAILED.channelId)
        // The count is optional and never shown; zero is a failure's only count.
        assertEquals(AlertTier.WAITING, AttentionAlert.read(waiting() - "count")?.tier)
        assertEquals(AlertTier.FAILED, AttentionAlert.read(failed("count" to "0"))?.tier)
        assertEquals(AlertTier.WAITING, AttentionAlert.read(waiting("count" to "999999"))?.tier)
    }

    @Test
    fun `members the template does not name are ignored and never surface`() {
        val alert = assertNotNull(AttentionAlert.read(waiting("title" to "Deploy prod?", "thread-id" to "attention", "category" to "ORRERY_ATTENTION")))
        assertFalse(alert.toString().contains("Deploy"))
        assertFalse(alert.toString().contains(hint))
        assertFalse(alert.hint.toString().contains(hint))
    }

    @Test
    fun `unknown, malformed and oversized messages are dropped`() {
        val refused =
            listOf(
                null,
                emptyMap(),
                mapOf("h" to hint),
                waiting("loc-key" to "ATTENTION_ANSWERED"),
                waiting("loc-key" to "attention_waiting"),
                waiting() - "h",
                waiting("h" to "short"),
                waiting("h" to hint + "A"),
                waiting("h" to "AAAAAAAAAAAAAAAAAAAAA="),
                waiting("h" to "AAAAAAAAAAAAAAAAAAAAA+"),
                waiting("count" to "0"),
                waiting("count" to "01"),
                waiting("count" to "-1"),
                waiting("count" to "1000000"),
                waiting("count" to "two"),
                waiting("count" to ""),
                waiting("count" to "١"),
                failed("count" to "3"),
                failed("count" to "x"),
                waiting("pad" to "x".repeat(FcmAlertPayload.MAX_BYTES)),
            )
        for (data in refused) {
            assertNull(AttentionAlert.read(data), "accepted $data")
            assertEquals(NotificationTap.IGNORE, NotificationTap.route(data))
        }
    }

    @Test
    fun `a payload at the size limit is read, one byte over is not`() {
        val base = waiting()
        val used = base.entries.sumOf { it.key.length + it.value.length } + "pad".length
        assertNotNull(AttentionAlert.read(base + ("pad" to "x".repeat(FcmAlertPayload.MAX_BYTES - used))))
        assertNull(AttentionAlert.read(base + ("pad" to "x".repeat(FcmAlertPayload.MAX_BYTES - used + 1))))
    }

    @Test
    fun `a tap on either template opens Attention, whatever the hint`() {
        assertEquals(NotificationTap.ATTENTION, NotificationTap.route(waiting()))
        assertEquals(NotificationTap.ATTENTION, NotificationTap.route(failed("h" to "ZZZZZZZZZZZZZZZZZZZZZZ")))
    }

    @Test
    fun `the alerts step follows the permission and whether the app asked`() {
        assertEquals(AlertsStep.REGISTER, AlertsStep.next(AlertAuthorization.ALLOWED, askedBefore = false))
        assertEquals(AlertsStep.REGISTER, AlertsStep.next(AlertAuthorization.ALLOWED, askedBefore = true))
        assertEquals(AlertsStep.EXPLAIN, AlertsStep.next(AlertAuthorization.UNDECIDED, askedBefore = false))
        assertEquals(AlertsStep.DENIED, AlertsStep.next(AlertAuthorization.UNDECIDED, askedBefore = true))
        assertEquals(AlertsStep.DENIED, AlertsStep.next(AlertAuthorization.REFUSED, askedBefore = false))
    }
}

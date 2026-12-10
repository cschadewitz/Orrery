// Request paths: ids are data and can never steer a request elsewhere.
package com.schadewitz.orrery.companion.wire

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith

class MobileRoutesTest {
    @Test
    fun `the five reads of the shared facade`() {
        assertEquals("/mobile/v1/session", MobileRoutes.session())
        assertEquals("/mobile/v1/runs?limit=50", MobileRoutes.runs())
        assertEquals("/mobile/v1/runs?status=waiting&cursor=page-2&limit=100", MobileRoutes.runs(RunStatus.WAITING, "page-2", 100))
        assertEquals("/mobile/v1/runs/run-1", MobileRoutes.run("run-1"))
        assertEquals("/mobile/v1/decisions?limit=50", MobileRoutes.decisions())
        assertEquals("/mobile/v1/runs/run-1/artifacts/a.b_c~d", MobileRoutes.artifact("run-1", "a.b_c~d"))
    }

    @Test
    fun `an id cannot add a segment, a query or a host`() {
        assertEquals("/mobile/v1/runs/..%2F..%2Frpc", MobileRoutes.run("../../rpc"))
        assertEquals("/mobile/v1/runs/a%3Fb%3Dc%23d", MobileRoutes.run("a?b=c#d"))
        assertEquals("/mobile/v1/runs/%2F%2Fexample.invalid", MobileRoutes.run("//example.invalid"))
        assertEquals("/mobile/v1/runs/%25252F", MobileRoutes.run("%252F"))
        assertEquals("/mobile/v1/runs/%C3%A9%20", MobileRoutes.run("é "))
        assertEquals("/mobile/v1/decisions?cursor=a%26limit%3D1&limit=50", MobileRoutes.decisions(cursor = "a&limit=1"))
    }

    @Test
    fun `dot segments, empty ids and out-of-range limits are refused`() {
        assertFailsWith<IllegalArgumentException> { MobileRoutes.run("..") }
        assertFailsWith<IllegalArgumentException> { MobileRoutes.run(".") }
        assertFailsWith<IllegalArgumentException> { MobileRoutes.run("") }
        assertFailsWith<IllegalArgumentException> { MobileRoutes.run("x".repeat(513)) }
        assertFailsWith<IllegalArgumentException> { MobileRoutes.runs(limit = 0) }
        assertFailsWith<IllegalArgumentException> { MobileRoutes.runs(limit = 101) }
    }
}

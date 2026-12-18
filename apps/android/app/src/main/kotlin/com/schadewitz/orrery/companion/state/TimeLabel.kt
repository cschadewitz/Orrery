// Times on screen are absolute and carry their zone: a relative "just now" goes stale on screen.
package com.schadewitz.orrery.companion.state

import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import java.time.format.TextStyle
import java.util.Locale

/** The server's observation time in the reader's zone and locale, with the zone named. */
fun absoluteTime(instant: Instant, zone: ZoneId, locale: Locale): String {
    val formatter = DateTimeFormatter.ofLocalizedDateTime(FormatStyle.MEDIUM).withLocale(locale).withZone(zone)
    return formatter.format(instant) + " " + zone.getDisplayName(TextStyle.SHORT, locale)
}

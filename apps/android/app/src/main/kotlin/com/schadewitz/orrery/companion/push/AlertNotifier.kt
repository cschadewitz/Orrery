// Draws an attention alert (#1848): the app's own fixed words for its tier, on that tier's channel,
// with no action. A tap opens the app, which reads `mobile.attention` with its own credential.
package com.schadewitz.orrery.companion.push

import android.Manifest
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import com.schadewitz.orrery.companion.MainActivity
import com.schadewitz.orrery.companion.R
import com.schadewitz.orrery.companion.client.AlertTier
import com.schadewitz.orrery.companion.client.AttentionAlert

object AlertNotifier {
    /** The intent action of a tapped alert. It carries nothing else: no hint, no payload. */
    const val ACTION_OPEN_ATTENTION = "com.schadewitz.orrery.companion.OPEN_ATTENTION"

    /** Every alert replaces the one before it (the daemon's collapse key, `orrery-attention`). */
    private const val TAG = "orrery-attention"
    private const val ID = 1

    /** One channel per tier, created at startup so the person can tune each before the first alert. */
    fun createChannels(context: Context) {
        val manager = context.getSystemService(NotificationManager::class.java) ?: return
        manager.createNotificationChannels(
            AlertTier.entries.map { tier ->
                NotificationChannel(tier.channelId, context.getString(channelName(tier)), importance(tier)).apply {
                    description = context.getString(channelDescription(tier))
                    setShowBadge(true)
                }
            },
        )
    }

    /** Posts [alert] when notifications are allowed; otherwise nothing (the app shows it on the next read). */
    fun show(context: Context, alert: AttentionAlert) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) {
            return
        }
        val manager = NotificationManagerCompat.from(context)
        if (!manager.areNotificationsEnabled()) return
        val open =
            Intent(context, MainActivity::class.java)
                .setAction(ACTION_OPEN_ATTENTION)
                .addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP)
        val tap = PendingIntent.getActivity(context, 0, open, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
        val notification =
            NotificationCompat.Builder(context, alert.tier.channelId)
                .setSmallIcon(R.drawable.ic_notification)
                .setContentTitle(context.getString(title(alert.tier)))
                .setContentText(context.getString(R.string.alert_body))
                .setContentIntent(tap)
                .setAutoCancel(true)
                .setCategory(NotificationCompat.CATEGORY_REMINDER)
                .setPriority(if (alert.tier == AlertTier.WAITING) NotificationCompat.PRIORITY_HIGH else NotificationCompat.PRIORITY_DEFAULT)
                // The words are fixed and name nothing, so the lock screen may show them.
                .setVisibility(NotificationCompat.VISIBILITY_PUBLIC)
                .build()
        try {
            manager.notify(TAG, ID, notification)
        } catch (_: SecurityException) {
            // The permission was withdrawn between the check and the post: nothing is shown.
        }
    }

    private fun title(tier: AlertTier): Int =
        when (tier) {
            AlertTier.WAITING -> R.string.alert_waiting_title
            AlertTier.FAILED -> R.string.alert_failed_title
        }

    private fun channelName(tier: AlertTier): Int =
        when (tier) {
            AlertTier.WAITING -> R.string.channel_waiting
            AlertTier.FAILED -> R.string.channel_failed
        }

    private fun channelDescription(tier: AlertTier): Int =
        when (tier) {
            AlertTier.WAITING -> R.string.channel_waiting_description
            AlertTier.FAILED -> R.string.channel_failed_description
        }

    private fun importance(tier: AlertTier): Int =
        when (tier) {
            AlertTier.WAITING -> NotificationManager.IMPORTANCE_HIGH
            AlertTier.FAILED -> NotificationManager.IMPORTANCE_DEFAULT
        }
}

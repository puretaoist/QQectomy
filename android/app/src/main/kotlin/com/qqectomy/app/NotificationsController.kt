package com.qqectomy.app

import android.Manifest
import android.app.Activity
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import io.flutter.plugin.common.BinaryMessenger
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel

/**
 * 对标 Telegram Android `NotificationsController`：
 * 独立管理通知渠道、Android 13+ 通知权限、按会话去重通知以及通知点击回跳。
 */
class NotificationsController(
    private val activity: Activity,
    private val permissionRequestCode: Int
) {
    companion object {
        const val CHANNEL_NAME = "com.qqectomy.app/notifications"
        private const val MSG_CHANNEL_ID = "qqectomy_messages"
        private const val EXTRA_CONVERSATION_ID = "qqectomy_conversation_id"
    }

    private var channel: MethodChannel? = null
    private var pendingPermissionResult: MethodChannel.Result? = null
    private var pendingOpenConversationId: String? = null

    fun attach(messenger: BinaryMessenger, launchIntent: Intent?) {
        ensureNotificationChannel()
        captureIntent(launchIntent)
        channel = MethodChannel(messenger, CHANNEL_NAME).apply {
            setMethodCallHandler(::onMethodCall)
        }
    }

    fun onNewIntent(intent: Intent?) {
        val cid = captureIntent(intent)
        if (!cid.isNullOrEmpty()) {
            pendingOpenConversationId = null
            channel?.invokeMethod("openConversation", cid)
        }
    }

    fun handlePermissionResult(requestCode: Int, grantResults: IntArray): Boolean {
        if (requestCode != permissionRequestCode) return false
        val granted = grantResults.firstOrNull() == PackageManager.PERMISSION_GRANTED
        pendingPermissionResult?.success(granted)
        pendingPermissionResult = null
        return true
    }

    private fun onMethodCall(call: MethodCall, result: MethodChannel.Result) {
        when (call.method) {
            "requestPermission" -> requestPermission(result)
            "consumeInitialConversation" -> {
                val cid = pendingOpenConversationId
                pendingOpenConversationId = null
                result.success(cid)
            }
            "show" -> {
                val title = call.argument<String>("title")?.trim().orEmpty()
                val body = call.argument<String>("body")?.trim().orEmpty()
                val conversationId = call.argument<String>("conversationId")?.trim().orEmpty()
                result.success(show(title, body, conversationId))
            }
            "cancelConversation" -> {
                val conversationId = call.argument<String>("conversationId")?.trim().orEmpty()
                if (conversationId.isNotEmpty()) {
                    notificationManager().cancel(conversationId.hashCode())
                }
                result.success(true)
            }
            "cancelAll" -> {
                notificationManager().cancelAll()
                result.success(true)
            }
            else -> result.notImplemented()
        }
    }

    private fun notificationManager(): NotificationManager =
        activity.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager

    private fun captureIntent(intent: Intent?): String? {
        val cid = intent?.getStringExtra(EXTRA_CONVERSATION_ID)?.trim()
        if (!cid.isNullOrEmpty()) {
            pendingOpenConversationId = cid
            intent.removeExtra(EXTRA_CONVERSATION_ID)
            return cid
        }
        return null
    }

    private fun ensureNotificationChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val nm = notificationManager()
            if (nm.getNotificationChannel(MSG_CHANNEL_ID) == null) {
                val ch = NotificationChannel(
                    MSG_CHANNEL_ID,
                    "消息通知",
                    NotificationManager.IMPORTANCE_HIGH
                ).apply {
                    description = "QQectomy 新消息提醒"
                    enableVibration(true)
                }
                nm.createNotificationChannel(ch)
            }
        }
    }

    private fun hasPermission(): Boolean =
        Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU ||
            activity.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) ==
            PackageManager.PERMISSION_GRANTED

    private fun requestPermission(result: MethodChannel.Result) {
        if (hasPermission()) {
            result.success(true)
            return
        }
        if (pendingPermissionResult != null) {
            result.success(false)
            return
        }
        pendingPermissionResult = result
        activity.requestPermissions(
            arrayOf(Manifest.permission.POST_NOTIFICATIONS),
            permissionRequestCode
        )
    }

    private fun show(title: String, body: String, conversationId: String): Boolean {
        if (title.isEmpty() && body.isEmpty()) return false
        if (!hasPermission()) return false
        ensureNotificationChannel()

        val tapIntent = Intent(activity, activity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
            if (conversationId.isNotEmpty()) {
                putExtra(EXTRA_CONVERSATION_ID, conversationId)
            }
        }
        val piFlags = PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        val notifId = if (conversationId.isNotEmpty()) conversationId.hashCode() else 1
        val pendingIntent = PendingIntent.getActivity(activity, notifId, tapIntent, piFlags)

        val builder = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            Notification.Builder(activity, MSG_CHANNEL_ID)
        } else {
            @Suppress("DEPRECATION")
            Notification.Builder(activity).setPriority(Notification.PRIORITY_HIGH)
        }
        val notification = builder
            .setSmallIcon(activity.applicationInfo.icon)
            .setContentTitle(title.ifEmpty { "QQectomy" })
            .setContentText(body)
            .setStyle(Notification.BigTextStyle().bigText(body))
            .setAutoCancel(true)
            .setContentIntent(pendingIntent)
            .setWhen(System.currentTimeMillis())
            .setShowWhen(true)
            .build()
        notificationManager().notify(notifId, notification)
        return true
    }
}

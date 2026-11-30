package app.notelet.desktop

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat

class RecordingNotificationService : Service() {
  override fun onBind(intent: Intent?): IBinder? = null

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    val state = currentState()
    val notification = buildNotification(this, state)
    val fgsType = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
      ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE
    } else {
      0
    }
    try {
      ServiceCompat.startForeground(this, NOTIFICATION_ID, notification, fgsType)
    } catch (e: SecurityException) {
      Log.w(TAG, "Failed to start microphone foreground service", e)
      active = false
      stopSelf()
      return START_NOT_STICKY
    } catch (e: IllegalStateException) {
      Log.w(TAG, "Foreground service start not allowed in current state", e)
      active = false
      stopSelf()
      return START_NOT_STICKY
    }

    // 起動完了前に録音停止が呼ばれていた場合は即座に前景サービスを解除する。
    if (!active) {
      ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
      stopSelf()
    }
    return START_NOT_STICKY
  }

  override fun onTaskRemoved(rootIntent: Intent?) {
    active = false
    ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
    stopSelf()
    super.onTaskRemoved(rootIntent)
  }

  override fun onDestroy() {
    active = false
    ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
    super.onDestroy()
  }

  data class NotificationState(
    val title: String,
    val body: String,
    val publicText: String,
    val showOnLockScreen: Boolean,
  )

  companion object {
    private const val TAG = "NoteletRecNotify"
    const val CHANNEL_ID = "notelet_recording_transcript"
    const val NOTIFICATION_ID = 41001
    const val ACTION_START = "app.notelet.desktop.action.START_RECORDING_NOTIFICATION"

    private val stateLock = Any()

    @Volatile
    private var active = false

    private var latestState = NotificationState(
      title = "録音中",
      body = "",
      publicText = "録音中",
      showOnLockScreen = false,
    )

    internal fun isActive(): Boolean = active

    internal fun updateState(state: NotificationState, markActive: Boolean? = null) {
      synchronized(stateLock) {
        latestState = state
        if (markActive != null) {
          active = markActive
        }
      }
    }

    internal fun markStopped() {
      synchronized(stateLock) {
        active = false
      }
    }

    internal fun currentState(): NotificationState = synchronized(stateLock) { latestState }

    internal fun ensureChannel(context: Context) {
      if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) {
        return
      }
      val manager = context.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager
        ?: return
      val isJa = context.resources.configuration.locales[0]?.language == "ja"
      val channelName = if (isJa) "録音と文字起こし" else "Recording & transcription"
      val channelDesc = if (isJa) {
        "録音中のステータスとリアルタイム文字起こしを常時表示します"
      } else {
        "Shows ongoing recording status and live transcript"
      }
      val channel = NotificationChannel(
        CHANNEL_ID,
        channelName,
        NotificationManager.IMPORTANCE_LOW,
      ).apply {
        description = channelDesc
        setShowBadge(false)
        enableVibration(false)
        setSound(null, null)
        // 個別通知の VISIBILITY_PUBLIC / VISIBILITY_PRIVATE を尊重できるようチャネルは PUBLIC にする。
        lockscreenVisibility = Notification.VISIBILITY_PUBLIC
      }
      manager.createNotificationChannel(channel)
    }

    internal fun canPostNotifications(context: Context): Boolean {
      if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
        return true
      }
      return ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) ==
        PackageManager.PERMISSION_GRANTED
    }

    internal fun buildNotification(context: Context, state: NotificationState): Notification {
      ensureChannel(context)

      val launchIntent = Intent(context, MainActivity::class.java).apply {
        flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
      }
      val contentIntent = PendingIntent.getActivity(
        context,
        0,
        launchIntent,
        PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
      )

      val trimmedBody = state.body.trim()
      val collapsedText = if (trimmedBody.isEmpty()) {
        state.publicText
      } else {
        trimmedBody.lineSequence().lastOrNull { it.isNotBlank() } ?: state.publicText
      }

      val builder = NotificationCompat.Builder(context, CHANNEL_ID)
        .setSmallIcon(R.drawable.ic_stat_recording)
        .setContentTitle(state.title)
        .setContentText(collapsedText)
        .setContentIntent(contentIntent)
        .setOngoing(true)
        .setOnlyAlertOnce(true)
        .setSilent(true)
        .setCategory(NotificationCompat.CATEGORY_SERVICE)
        .setPriority(NotificationCompat.PRIORITY_LOW)
        .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_IMMEDIATE)

      if (trimmedBody.isNotEmpty()) {
        builder.setStyle(
          NotificationCompat.BigTextStyle()
            .bigText(trimmedBody)
            .setBigContentTitle(state.title)
        )
      }

      if (state.showOnLockScreen) {
        builder.setVisibility(NotificationCompat.VISIBILITY_PUBLIC)
      } else {
        val publicVersion = NotificationCompat.Builder(context, CHANNEL_ID)
          .setSmallIcon(R.drawable.ic_stat_recording)
          .setContentTitle(context.getString(R.string.app_name))
          .setContentText(state.publicText)
          .setContentIntent(contentIntent)
          .setOngoing(true)
          .setOnlyAlertOnce(true)
          .setSilent(true)
          .setCategory(NotificationCompat.CATEGORY_SERVICE)
          .setPriority(NotificationCompat.PRIORITY_LOW)
          .setVisibility(NotificationCompat.VISIBILITY_PUBLIC)
          .build()
        builder
          .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
          .setPublicVersion(publicVersion)
      }

      return builder.build()
    }

    internal fun notifyIfPermitted(context: Context, notification: Notification) {
      if (!canPostNotifications(context)) {
        return
      }
      try {
        NotificationManagerCompat.from(context).notify(NOTIFICATION_ID, notification)
      } catch (e: SecurityException) {
        Log.w(TAG, "Notification permission not granted", e)
      }
    }
  }
}

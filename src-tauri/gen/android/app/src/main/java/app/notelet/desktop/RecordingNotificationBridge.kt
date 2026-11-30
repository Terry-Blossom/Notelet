package app.notelet.desktop

import android.content.Context
import android.content.Intent
import android.util.Log
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat

object RecordingNotificationBridge {
  private const val TAG = "NoteletRecBridge"

  @JvmStatic
  fun start(
    context: Context,
    title: String,
    body: String,
    publicText: String,
    showOnLockScreen: Boolean,
  ) {
    val appContext = context.applicationContext
    MainActivity.requestNotificationPermissionIfNeeded()

    val state = RecordingNotificationService.NotificationState(
      title = title,
      body = body,
      publicText = publicText,
      showOnLockScreen = showOnLockScreen,
    )
    val alreadyRunningWithProjection =
      RecordingNotificationService.isActive() && RecordingNotificationService.isMediaProjectionActive()
    RecordingNotificationService.updateState(state, markActive = true)
    RecordingNotificationService.ensureChannel(appContext)

    if (alreadyRunningWithProjection) {
      // SystemAudioCaptureBridge が mediaProjection 種別で既に前景サービスを起動済み。
      // 種別を落とさずに通知内容だけ最新化する。
      val notification = RecordingNotificationService.buildNotification(appContext, state)
      RecordingNotificationService.notifyIfPermitted(appContext, notification)
      return
    }

    val serviceIntent = Intent(appContext, RecordingNotificationService::class.java).apply {
      action = RecordingNotificationService.ACTION_START
    }
    try {
      ContextCompat.startForegroundService(appContext, serviceIntent)
    } catch (e: Exception) {
      Log.w(TAG, "Failed to start RecordingNotificationService; falling back to notification", e)
      val notification = RecordingNotificationService.buildNotification(appContext, state)
      RecordingNotificationService.notifyIfPermitted(appContext, notification)
    }
  }

  @JvmStatic
  fun update(
    context: Context,
    title: String,
    body: String,
    publicText: String,
    showOnLockScreen: Boolean,
  ) {
    val appContext = context.applicationContext
    val state = RecordingNotificationService.NotificationState(
      title = title,
      body = body,
      publicText = publicText,
      showOnLockScreen = showOnLockScreen,
    )
    RecordingNotificationService.updateState(state)
    if (!RecordingNotificationService.isActive()) {
      return
    }
    val notification = RecordingNotificationService.buildNotification(appContext, state)
    RecordingNotificationService.notifyIfPermitted(appContext, notification)
  }

  @JvmStatic
  fun stop(context: Context) {
    val appContext = context.applicationContext
    SystemAudioCaptureBridge.stopCapture(appContext, false)
    RecordingNotificationService.markStopped()
    try {
      NotificationManagerCompat.from(appContext)
        .cancel(RecordingNotificationService.NOTIFICATION_ID)
    } catch (e: Exception) {
      Log.w(TAG, "Failed to cancel recording notification", e)
    }
    try {
      appContext.stopService(Intent(appContext, RecordingNotificationService::class.java))
    } catch (e: Exception) {
      Log.w(TAG, "Failed to stop RecordingNotificationService", e)
    }
  }
}

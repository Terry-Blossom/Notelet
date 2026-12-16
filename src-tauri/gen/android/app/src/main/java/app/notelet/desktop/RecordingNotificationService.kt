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
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

class RecordingNotificationService : Service() {
  override fun onBind(intent: Intent?): IBinder? = null

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    val action = intent?.action
    val state = currentState()
    val notification = buildNotification(this, state)
    val hasRecordAudio = ContextCompat.checkSelfPermission(
      this,
      Manifest.permission.RECORD_AUDIO,
    ) == PackageManager.PERMISSION_GRANTED

    val wantMediaProjection = when (action) {
      ACTION_START_MEDIA_PROJECTION -> true
      ACTION_DOWNGRADE_MICROPHONE -> false
      else -> isMediaProjectionActive()
    }
    val wantMicrophone = when {
      !wantMediaProjection -> true
      else -> includeMicrophoneRequested
    }

    val fgsType = computeForegroundServiceType(
      sdkInt = Build.VERSION.SDK_INT,
      includeMediaProjection = wantMediaProjection,
      includeMicrophone = wantMicrophone && hasRecordAudio,
    )

    try {
      ServiceCompat.startForeground(this, NOTIFICATION_ID, notification, fgsType)
      isForeground = true
      signalProjectionReady(wantMediaProjection)
    } catch (e: SecurityException) {
      Log.w(TAG, "Failed to start recording foreground service (action=$action, type=$fgsType, isForeground=$isForeground)", e)
      signalProjectionReady(false)
      if (wantMediaProjection) {
        clearMediaProjectionFlag()
      }
      if (action == ACTION_DOWNGRADE_MICROPHONE && isForeground) {
        notifyIfPermitted(this, notification)
        return START_NOT_STICKY
      }
      active = false
      isForeground = false
      stopSelf()
      return START_NOT_STICKY
    } catch (e: IllegalStateException) {
      Log.w(TAG, "Foreground service start not allowed in current state (action=$action, type=$fgsType, isForeground=$isForeground)", e)
      signalProjectionReady(false)
      if (wantMediaProjection) {
        clearMediaProjectionFlag()
      }
      if (action == ACTION_DOWNGRADE_MICROPHONE && isForeground) {
        notifyIfPermitted(this, notification)
        return START_NOT_STICKY
      }
      active = false
      isForeground = false
      stopSelf()
      return START_NOT_STICKY
    }

    // 起動完了前に録音停止が呼ばれていた場合は即座に前景サービスを解除する。
    if (!active) {
      clearMediaProjectionFlag()
      isForeground = false
      ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
      stopSelf()
    }
    return START_NOT_STICKY
  }

  override fun onTaskRemoved(rootIntent: Intent?) {
    SystemAudioCaptureBridge.stopCaptureInternal(keepServiceAlive = false)
    markStopped()
    ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
    stopSelf()
    super.onTaskRemoved(rootIntent)
  }

  override fun onDestroy() {
    SystemAudioCaptureBridge.stopCaptureInternal(keepServiceAlive = false)
    markStopped()
    ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
    super.onDestroy()
  }

  data class NotificationState(
    val title: String,
    val body: String,
    val publicText: String,
    val showOnLockScreen: Boolean,
  )

  private class ProjectionReadySignal {
    val latch = CountDownLatch(1)
    val ok = AtomicBoolean(false)
  }

  companion object {
    private const val TAG = "NoteletRecNotify"
    const val CHANNEL_ID = "notelet_recording_transcript"
    const val NOTIFICATION_ID = 41001
    const val ACTION_START = "app.notelet.desktop.action.START_RECORDING_NOTIFICATION"
    const val ACTION_START_MEDIA_PROJECTION =
      "app.notelet.desktop.action.START_MEDIA_PROJECTION_SERVICE"
    const val ACTION_DOWNGRADE_MICROPHONE =
      "app.notelet.desktop.action.DOWNGRADE_MICROPHONE_SERVICE"

    private const val FOREGROUND_READY_TIMEOUT_MS = 5_000L

    private val stateLock = Any()

    @Volatile
    private var active = false

    @Volatile
    private var isForeground = false

    @Volatile
    private var mediaProjectionActive = false

    @Volatile
    private var includeMicrophoneRequested = true

    private var pendingProjectionReady: ProjectionReadySignal? = null

    private var latestState = NotificationState(
      title = "録音中",
      body = "",
      publicText = "録音中",
      showOnLockScreen = false,
    )

    internal fun isActive(): Boolean = active

    internal fun isMediaProjectionActive(): Boolean = mediaProjectionActive

    internal fun clearMediaProjectionFlag() {
      synchronized(stateLock) {
        mediaProjectionActive = false
      }
    }

    internal fun updateState(state: NotificationState, markActive: Boolean? = null) {
      synchronized(stateLock) {
        latestState = state
        if (markActive != null) {
          active = markActive
        }
      }
    }

    internal fun markStopped() {
      val signal = synchronized(stateLock) {
        active = false
        isForeground = false
        mediaProjectionActive = false
        val current = pendingProjectionReady
        pendingProjectionReady = null
        current
      }
      signal?.let {
        it.ok.set(false)
        it.latch.countDown()
      }
    }

    internal fun currentState(): NotificationState = synchronized(stateLock) { latestState }

    private fun signalProjectionReady(success: Boolean) {
      val signal = synchronized(stateLock) {
        val current = pendingProjectionReady
        pendingProjectionReady = null
        current
      }
      if (signal != null) {
        signal.ok.set(success)
        signal.latch.countDown()
      }
    }

    internal fun computeForegroundServiceType(
      sdkInt: Int,
      includeMediaProjection: Boolean,
      includeMicrophone: Boolean,
    ): Int {
      if (sdkInt >= Build.VERSION_CODES.R) {
        var type = 0
        if (includeMicrophone) {
          type = type or ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE
        }
        if (includeMediaProjection) {
          type = type or ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION
        }
        return type
      }
      if (sdkInt >= Build.VERSION_CODES.Q && includeMediaProjection) {
        return ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION
      }
      return 0
    }

    /**
     * Android 14+ では MediaProjectionManager.getMediaProjection() を呼ぶ前に
     * FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION で startForeground() を完了しておく必要がある。
     */
    internal fun startWithMediaProjectionAndAwait(
      context: Context,
      includeMicrophone: Boolean,
      initialState: NotificationState,
    ): Boolean {
      val appContext = context.applicationContext
      MainActivity.requestNotificationPermissionIfNeeded()

      val signal = ProjectionReadySignal()
      synchronized(stateLock) {
        // 既に録音通知がアクティブな場合（一時停止からの再開など）は最新状態を保つ。
        if (!active) {
          latestState = initialState
        } else {
          latestState = latestState.copy(
            title = initialState.title,
            publicText = initialState.publicText,
            showOnLockScreen = initialState.showOnLockScreen,
          )
        }
        active = true
        mediaProjectionActive = true
        includeMicrophoneRequested = includeMicrophone
        pendingProjectionReady?.let { stale ->
          stale.ok.set(false)
          stale.latch.countDown()
        }
        pendingProjectionReady = signal
      }

      ensureChannel(appContext)
      val serviceIntent = Intent(appContext, RecordingNotificationService::class.java).apply {
        action = ACTION_START_MEDIA_PROJECTION
      }
      try {
        ContextCompat.startForegroundService(appContext, serviceIntent)
      } catch (e: Exception) {
        Log.w(TAG, "Failed to request mediaProjection foreground service", e)
        signalProjectionReady(false)
        clearMediaProjectionFlag()
        return false
      }

      val completed = try {
        signal.latch.await(FOREGROUND_READY_TIMEOUT_MS, TimeUnit.MILLISECONDS)
      } catch (_: InterruptedException) {
        Thread.currentThread().interrupt()
        false
      }
      if (!completed || !signal.ok.get()) {
        clearMediaProjectionFlag()
        return false
      }
      return true
    }

    /**
     * 一時停止などで MediaProjection を解放したあと、通知サービス自体は継続しつつ
     * 前景サービス種別から mediaProjection を外す。
     */
    internal fun downgradeToMicrophoneIfActive(context: Context) {
      val appContext = context.applicationContext
      val shouldDowngrade = synchronized(stateLock) {
        val wasProjection = mediaProjectionActive
        mediaProjectionActive = false
        active && wasProjection
      }
      if (!shouldDowngrade) {
        return
      }
      if (ContextCompat.checkSelfPermission(appContext, Manifest.permission.RECORD_AUDIO)
          != PackageManager.PERMISSION_GRANTED
      ) {
        Log.w(TAG, "Skipping microphone foreground downgrade because RECORD_AUDIO is not granted")
        return
      }
      val serviceIntent = Intent(appContext, RecordingNotificationService::class.java).apply {
        action = ACTION_DOWNGRADE_MICROPHONE
      }
      try {
        ContextCompat.startForegroundService(appContext, serviceIntent)
      } catch (e: Exception) {
        Log.w(TAG, "Failed to downgrade foreground service to microphone", e)
      }
    }

    internal fun ensureChannel(context: Context) {
      if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) {
        return
      }
      val manager = context.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager
        ?: return
      val locales = context.resources.configuration.locales
      val isJa = !locales.isEmpty && locales[0]?.language == "ja"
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

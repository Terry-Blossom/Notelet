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
import android.os.SystemClock
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import java.util.Locale
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong

class RecordingNotificationService : Service() {
  override fun onBind(intent: Intent?): IBinder? = null

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    val action = intent?.action
    val projectionRequestId = if (action == ACTION_START_MEDIA_PROJECTION) {
      intent?.getLongExtra(EXTRA_PROJECTION_REQUEST_ID, 0L) ?: 0L
    } else {
      0L
    }
    if (action == ACTION_START_MEDIA_PROJECTION && !isCurrentProjectionRequest(projectionRequestId)) {
      Log.w(
        TAG,
        "Ignoring stale mediaProjection request (requestId=$projectionRequestId, activeRequestId=$activeProjectionRequestId)",
      )
      return START_NOT_STICKY
    }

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

    val signalRequestId = if (action == ACTION_START_MEDIA_PROJECTION) {
      projectionRequestId
    } else {
      null
    }

    try {
      ServiceCompat.startForeground(this, NOTIFICATION_ID, notification, fgsType)
      isForeground = true
      signalProjectionReady(signalRequestId, wantMediaProjection)
    } catch (e: SecurityException) {
      Log.w(TAG, "Failed to start recording foreground service (action=$action, type=$fgsType, isForeground=$isForeground)", e)
      signalProjectionReady(signalRequestId, false)
      if (wantMediaProjection) {
        clearMediaProjectionFlagForRequest(signalRequestId)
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
      signalProjectionReady(signalRequestId, false)
      if (wantMediaProjection) {
        clearMediaProjectionFlagForRequest(signalRequestId)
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

    // 通知アクション（一時停止／再開／停止）は前景サービス起動後に Rust へ橋渡しする。
    // PendingIntent.getForegroundService で起動された場合に startForeground が必須のため、この位置で行う。
    handleNotificationAction(action)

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
    val wasCapturing = SystemAudioCaptureBridge.stopCaptureInternal(keepServiceAlive = false)
    if (wasCapturing) {
      SystemAudioCaptureBridge.notifyNativeCaptureStopped("service_task_removed")
    }
    markStopped()
    ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
    stopSelf()
    super.onTaskRemoved(rootIntent)
  }

  override fun onDestroy() {
    val wasCapturing = SystemAudioCaptureBridge.stopCaptureInternal(keepServiceAlive = false)
    if (wasCapturing) {
      SystemAudioCaptureBridge.notifyNativeCaptureStopped("service_destroyed")
    }
    markStopped()
    ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
    super.onDestroy()
  }

  private fun handleNotificationAction(action: String?) {
    val mapped = when (action) {
      ACTION_NOTIFICATION_PAUSE -> "pause"
      ACTION_NOTIFICATION_RESUME -> "resume"
      ACTION_NOTIFICATION_STOP -> "stop"
      else -> return
    }
    try {
      RecordingNotificationBridge.nativeOnNotificationAction(mapped)
    } catch (e: UnsatisfiedLinkError) {
      Log.w(TAG, "nativeOnNotificationAction symbol unavailable", e)
    } catch (e: Exception) {
      Log.w(TAG, "Failed to dispatch notification action ($mapped)", e)
    }
  }

  data class NotificationState(
    val title: String,
    val body: String,
    val publicText: String,
    val showOnLockScreen: Boolean,
    /** 一時停止中か（通知アクションの表示切替とクロノメーター停止に使う）。 */
    val paused: Boolean = false,
    /** 録音開始時刻（UNIX epoch ミリ秒）。0 の場合は `elapsedMs` から逆算する。 */
    val startedAtMs: Long = 0L,
    /** 録音開始からの経過時間（ミリ秒）。一時停止中は凍結する。 */
    val elapsedMs: Long = 0L,
    /** 入力レベル（0.0〜1.0）。進捗バーと波形表示に使う。 */
    val level: Float = 0f,
  )

  private class ProjectionReadySignal(val requestId: Long) {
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
    const val ACTION_NOTIFICATION_PAUSE = "app.notelet.desktop.action.NOTIFICATION_PAUSE"
    const val ACTION_NOTIFICATION_RESUME = "app.notelet.desktop.action.NOTIFICATION_RESUME"
    const val ACTION_NOTIFICATION_STOP = "app.notelet.desktop.action.NOTIFICATION_STOP"
    const val EXTRA_PROJECTION_REQUEST_ID =
      "app.notelet.desktop.extra.PROJECTION_REQUEST_ID"

    private const val FOREGROUND_READY_TIMEOUT_MS = 5_000L

    /** 通知アクション用 PendingIntent のリクエストコード（アクションごとに固定して上書きを防ぐ）。 */
    private const val REQUEST_CODE_TOGGLE = 4101
    private const val REQUEST_CODE_STOP = 4102

    /** Android 16 (API 36) の Live Updates（ProgressStyle / promoted ongoing / short critical text）。 */
    private const val API_LEVEL_LIVE_UPDATES = 36

    /** 進捗バーの最大値（入力レベル 0.0〜1.0 を 0〜100 へ写す）。 */
    private const val PROGRESS_MAX = 100

    private val stateLock = Any()
    private val projectionRequestSeq = AtomicLong(0L)

    @Volatile
    private var activeProjectionRequestId = 0L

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

    private fun isCurrentProjectionRequest(requestId: Long): Boolean = synchronized(stateLock) {
      requestId > 0L && activeProjectionRequestId == requestId
    }

    private fun clearMediaProjectionFlagForRequest(requestId: Long?) {
      synchronized(stateLock) {
        if (requestId == null || activeProjectionRequestId == requestId) {
          mediaProjectionActive = false
          if (requestId != null && activeProjectionRequestId == requestId) {
            activeProjectionRequestId = 0L
          }
        }
      }
    }

    private fun cancelPendingProjectionRequest(requestId: Long) {
      val signal = synchronized(stateLock) {
        if (activeProjectionRequestId == requestId) {
          activeProjectionRequestId = 0L
          mediaProjectionActive = false
        }
        val current = pendingProjectionReady
        if (current != null && current.requestId == requestId) {
          pendingProjectionReady = null
          current
        } else {
          null
        }
      }
      signal?.let {
        it.ok.set(false)
        it.latch.countDown()
      }
    }

    internal fun updateState(state: NotificationState, markActive: Boolean? = null) {
      synchronized(stateLock) {
        latestState = state
        if (markActive != null) {
          active = markActive
        }
      }
      // 別ライン（フローティング・アイランド）が読む共有状態を通知更新のたびに同期する。
      publishLiveState(state)
    }

    internal fun markStopped() {
      val signal = synchronized(stateLock) {
        active = false
        isForeground = false
        mediaProjectionActive = false
        activeProjectionRequestId = 0L
        val current = pendingProjectionReady
        pendingProjectionReady = null
        current
      }
      signal?.let {
        it.ok.set(false)
        it.latch.countDown()
      }
      // 録音停止時は必ず active = false を書く（アイランドを確実に消すため）。
      clearLiveState()
    }

    internal fun currentState(): NotificationState = synchronized(stateLock) { latestState }

    /**
     * `RecordingLiveState`（別ラインとの唯一の接点）へ現在の録音状態を書き込む。
     * `startedAtElapsedRealtime` は `SystemClock.elapsedRealtime()` 基準で、
     * 経過時間から逆算することで一時停止中の凍結も正しく表現する。
     */
    private fun publishLiveState(state: NotificationState) {
      RecordingLiveState.active = active
      RecordingLiveState.paused = state.paused
      RecordingLiveState.startedAtElapsedRealtime =
        SystemClock.elapsedRealtime() - state.elapsedMs
      RecordingLiveState.elapsedMs = state.elapsedMs
      RecordingLiveState.level = state.level
      RecordingLiveState.latestText = state.body
        .lineSequence()
        .lastOrNull { it.isNotBlank() }
        ?.trim()
        ?: ""
    }

    private fun clearLiveState() {
      RecordingLiveState.active = false
      RecordingLiveState.paused = false
      RecordingLiveState.startedAtElapsedRealtime = 0L
      RecordingLiveState.elapsedMs = 0L
      RecordingLiveState.level = 0f
      RecordingLiveState.latestText = ""
    }

    private fun signalProjectionReady(requestId: Long?, success: Boolean) {
      val signal = synchronized(stateLock) {
        val current = pendingProjectionReady
        if (current != null && (requestId == null || current.requestId == requestId)) {
          pendingProjectionReady = null
          if (!success && activeProjectionRequestId == current.requestId) {
            activeProjectionRequestId = 0L
          }
          current
        } else {
          null
        }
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

      val requestId = projectionRequestSeq.incrementAndGet()
      val signal = ProjectionReadySignal(requestId)
      val publishedState = synchronized(stateLock) {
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
        activeProjectionRequestId = requestId
        pendingProjectionReady?.let { stale ->
          stale.ok.set(false)
          stale.latch.countDown()
        }
        pendingProjectionReady = signal
        latestState
      }
      publishLiveState(publishedState)

      ensureChannel(appContext)
      val serviceIntent = Intent(appContext, RecordingNotificationService::class.java).apply {
        action = ACTION_START_MEDIA_PROJECTION
        putExtra(EXTRA_PROJECTION_REQUEST_ID, requestId)
      }
      try {
        ContextCompat.startForegroundService(appContext, serviceIntent)
      } catch (e: Exception) {
        Log.w(TAG, "Failed to request mediaProjection foreground service", e)
        cancelPendingProjectionRequest(requestId)
        return false
      }

      val completed = try {
        signal.latch.await(FOREGROUND_READY_TIMEOUT_MS, TimeUnit.MILLISECONDS)
      } catch (_: InterruptedException) {
        Thread.currentThread().interrupt()
        false
      }
      if (!completed || !signal.ok.get()) {
        if (!completed) {
          Log.w(
            TAG,
            "Timed out or interrupted waiting for mediaProjection foreground service (requestId=$requestId)",
          )
        }
        cancelPendingProjectionRequest(requestId)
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
        activeProjectionRequestId = 0L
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

    private fun formatElapsed(elapsedMs: Long): String {
      val totalSec = (elapsedMs / 1000L).coerceAtLeast(0L)
      val hours = totalSec / 3600L
      val minutes = (totalSec % 3600L) / 60L
      val seconds = totalSec % 60L
      return if (hours > 0L) {
        String.format(Locale.US, "%d:%02d:%02d", hours, minutes, seconds)
      } else {
        String.format(Locale.US, "%d:%02d", minutes, seconds)
      }
    }

    /** Rust 側が生成する通知タイトル（"Recording" / "録音中"）から UI 言語を判定する。 */
    private fun isEnglishState(state: NotificationState): Boolean =
      state.title.startsWith("Recording")

    /** ステータスチャップ用の極短テキスト（推奨 7 文字以内）。 */
    private fun shortCriticalText(state: NotificationState): String {
      val isEnglish = isEnglishState(state)
      return when {
        state.paused -> if (isEnglish) "PAUSED" else "一時停止"
        else -> if (isEnglish) "REC" else "録音中"
      }
    }

    private fun actionPendingIntent(
      context: Context,
      action: String,
      requestCode: Int,
    ): PendingIntent {
      val intent = Intent(context, RecordingNotificationService::class.java).apply {
        this.action = action
      }
      val flags = PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
      // 通知アクションは前景サービス起動中でも getForegroundService を使う。
      // （サービスが停止済みの場合でも startForeground の義務を満たせる）
      return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
        PendingIntent.getForegroundService(context, requestCode, intent, flags)
      } else {
        PendingIntent.getService(context, requestCode, intent, flags)
      }
    }

    private fun addRecordingActions(
      context: Context,
      builder: NotificationCompat.Builder,
      state: NotificationState,
    ) {
      val isEnglish = isEnglishState(state)
      val toggleLabel: String
      val toggleAction: String
      if (state.paused) {
        toggleLabel = if (isEnglish) "Resume" else "再開"
        toggleAction = ACTION_NOTIFICATION_RESUME
      } else {
        toggleLabel = if (isEnglish) "Pause" else "一時停止"
        toggleAction = ACTION_NOTIFICATION_PAUSE
      }
      val stopLabel = if (isEnglish) "Stop" else "停止"

      builder.addAction(
        R.drawable.ic_stat_recording,
        toggleLabel,
        actionPendingIntent(context, toggleAction, REQUEST_CODE_TOGGLE),
      )
      builder.addAction(
        R.drawable.ic_stat_recording,
        stopLabel,
        actionPendingIntent(context, ACTION_NOTIFICATION_STOP, REQUEST_CODE_STOP),
      )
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

      // setWhen() の起点。Rust から開始時刻が届かない経路（MediaProjection 起動時の初期通知）は
      // 経過時間から逆算する。録音中は OS 側クロノメーターが 1 秒刻みで加算する。
      val whenMs = if (state.startedAtMs > 0L) {
        state.startedAtMs
      } else {
        System.currentTimeMillis() - state.elapsedMs
      }
      val levelPercent = (state.level.coerceIn(0f, 1f) * PROGRESS_MAX).toInt()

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
        .setWhen(whenMs)
        .setShowWhen(true)

      if (state.paused) {
        // 一時停止中は経過時間が凍結するためクロノメーターを止め、静止テキストで示す。
        builder.setUsesChronometer(false)
        builder.setSubText(formatElapsed(state.elapsedMs))
      } else {
        builder.setUsesChronometer(true)
      }

      if (Build.VERSION.SDK_INT >= API_LEVEL_LIVE_UPDATES) {
        // Android 16 (API 36): Live Updates。入力レベルを進捗バーとして見せる。
        builder.setStyle(
          NotificationCompat.ProgressStyle()
            .setStyledByProgress(false)
            .setProgress(if (state.paused) 0 else levelPercent)
            .addProgressSegment(NotificationCompat.ProgressStyle.Segment(PROGRESS_MAX))
        )
        builder.setRequestPromotedOngoing(true)
        builder.setShortCriticalText(shortCriticalText(state))
      } else {
        // API 36 未満: 既存の BigTextStyle を維持しつつ、クロノメーター＋進捗バーで成立させる。
        if (trimmedBody.isNotEmpty()) {
          builder.setStyle(
            NotificationCompat.BigTextStyle()
              .bigText(trimmedBody)
              .setBigContentTitle(state.title)
          )
        }
        builder.setProgress(PROGRESS_MAX, levelPercent, false)
      }

      addRecordingActions(context, builder, state)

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

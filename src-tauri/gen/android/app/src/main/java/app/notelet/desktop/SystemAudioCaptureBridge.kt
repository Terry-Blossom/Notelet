package app.notelet.desktop

import android.Manifest
import android.annotation.SuppressLint
import android.content.Context
import android.content.pm.PackageManager
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioPlaybackCaptureConfiguration
import android.media.AudioRecord
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.Process
import android.util.Log
import androidx.annotation.RequiresApi
import androidx.core.content.ContextCompat
import java.util.concurrent.atomic.AtomicBoolean

object SystemAudioCaptureBridge {
  private const val TAG = "NoteletSysAudio"
  private const val ZERO_READ_BACKOFF_MS = 10L
  private const val ZERO_READ_WARN_INITIAL = 300
  private const val ZERO_READ_WARN_INTERVAL = 3_000

  private val captureLock = Any()
  private val teardownLock = Any()
  private val capturing = AtomicBoolean(false)

  private var mediaProjection: MediaProjection? = null
  private var projectionCallback: MediaProjection.Callback? = null
  private var audioRecord: AudioRecord? = null
  private var captureThread: Thread? = null
  @Volatile
  private var lastTeardownThread: Thread? = null

  @JvmStatic
  external fun nativeOnPcmData(samples: ShortArray, count: Int, sampleRate: Int, channels: Int)

  @JvmStatic
  external fun nativeOnCaptureStopped(reason: String)

  @JvmStatic
  fun getApiLevel(): Int = Build.VERSION.SDK_INT

  /**
   * MediaProjection 許可ダイアログを表示し、Foreground Service を mediaProjection 種別で起動した上で
   * AudioPlaybackCaptureConfiguration による本体音声キャプチャを開始する。
   *
   * 戻り値プロトコル:
   * - "ok"
   * - "api_unsupported"
   * - "permission_denied"
   * - "capture_failed:<detail>"
   */
  @JvmStatic
  fun startCapture(
    context: Context,
    includeMic: Boolean,
    title: String,
    body: String,
    publicText: String,
    showOnLockScreen: Boolean,
  ): String {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
      return "api_unsupported"
    }

    val appContext = context.applicationContext
    if (ContextCompat.checkSelfPermission(appContext, Manifest.permission.RECORD_AUDIO)
        != PackageManager.PERMISSION_GRANTED
    ) {
      return "capture_failed:record_audio_permission_missing"
    }

    // 既存セッションが残っていれば先に確実に解放する。
    stopCaptureInternal(keepServiceAlive = RecordingNotificationService.isActive())

    val consent = MainActivity.requestMediaProjectionConsent()
    if (!consent.granted || consent.data == null) {
      return consent.errorCode ?: "permission_denied"
    }

    // Android 14+ では getMediaProjection() より前に mediaProjection 種別の前景サービス起動が必須。
    val notifState = RecordingNotificationService.NotificationState(
      title = title,
      body = body,
      publicText = publicText,
      showOnLockScreen = showOnLockScreen,
    )
    val serviceReady = RecordingNotificationService.startWithMediaProjectionAndAwait(
      context = appContext,
      includeMicrophone = includeMic,
      initialState = notifState,
    )
    if (!serviceReady) {
      return "capture_failed:foreground_service_start_failed"
    }

    return startCaptureApi29(appContext, consent.resultCode, consent.data)
  }

  @RequiresApi(Build.VERSION_CODES.Q)
  private fun startCaptureApi29(
    appContext: Context,
    resultCode: Int,
    consentData: android.content.Intent,
  ): String {
    val projectionManager =
      appContext.getSystemService(Context.MEDIA_PROJECTION_SERVICE) as? MediaProjectionManager
    if (projectionManager == null) {
      RecordingNotificationService.downgradeToMicrophoneIfActive(appContext)
      return "capture_failed:projection_manager_unavailable"
    }

    val projection = try {
      projectionManager.getMediaProjection(resultCode, consentData)
    } catch (e: SecurityException) {
      Log.w(TAG, "getMediaProjection denied by security policy", e)
      RecordingNotificationService.downgradeToMicrophoneIfActive(appContext)
      return "capture_failed:${e.message ?: "security_exception"}"
    } catch (e: Exception) {
      Log.w(TAG, "getMediaProjection failed", e)
      RecordingNotificationService.downgradeToMicrophoneIfActive(appContext)
      return "capture_failed:${e.message ?: "get_media_projection_failed"}"
    }

    if (projection == null) {
      RecordingNotificationService.downgradeToMicrophoneIfActive(appContext)
      return "capture_failed:null_media_projection"
    }

    val callback = object : MediaProjection.Callback() {
      override fun onStop() {
        Log.i(TAG, "MediaProjection stopped externally")
        val wasCapturing = capturing.compareAndSet(true, false)
        stopCaptureInternal(keepServiceAlive = RecordingNotificationService.isActive())
        RecordingNotificationService.downgradeToMicrophoneIfActive(appContext)
        if (wasCapturing) {
          notifyNativeCaptureStopped("projection_stopped")
        }
      }
    }

    try {
      projection.registerCallback(callback, Handler(Looper.getMainLooper()))
    } catch (e: Exception) {
      Log.w(TAG, "Failed to register MediaProjection callback", e)
      try {
        projection.stop()
      } catch (_: Exception) {}
      RecordingNotificationService.downgradeToMicrophoneIfActive(appContext)
      return "capture_failed:${e.message ?: "callback_register_failed"}"
    }

    val playbackConfig = try {
      AudioPlaybackCaptureConfiguration.Builder(projection)
        .addMatchingUsage(AudioAttributes.USAGE_MEDIA)
        .addMatchingUsage(AudioAttributes.USAGE_GAME)
        .addMatchingUsage(AudioAttributes.USAGE_UNKNOWN)
        .build()
    } catch (e: Exception) {
      Log.w(TAG, "Failed to build AudioPlaybackCaptureConfiguration", e)
      releaseProjectionSafely(projection, callback)
      RecordingNotificationService.downgradeToMicrophoneIfActive(appContext)
      return "capture_failed:${e.message ?: "playback_config_failed"}"
    }

    val created = createAndStartAudioRecord(playbackConfig)
    if (created == null) {
      releaseProjectionSafely(projection, callback)
      RecordingNotificationService.downgradeToMicrophoneIfActive(appContext)
      return "capture_failed:audio_record_init_failed"
    }

    val (record, sampleRate, channels) = created
    val chunkSamples = ((sampleRate * channels) / 25).coerceAtLeast(1024) // ~40ms

    synchronized(captureLock) {
      mediaProjection = projection
      projectionCallback = callback
      audioRecord = record
      capturing.set(true)

      val thread = Thread(
        {
          Process.setThreadPriority(Process.THREAD_PRIORITY_AUDIO)
          val buffer = ShortArray(chunkSamples)
          var abnormalReason: String? = null
          var consecutiveZeros = 0
          try {
            while (capturing.get()) {
              val read = record.read(buffer, 0, buffer.size)
              if (read > 0) {
                consecutiveZeros = 0
                try {
                  nativeOnPcmData(buffer, read, sampleRate, channels)
                } catch (e: UnsatisfiedLinkError) {
                  Log.e(TAG, "nativeOnPcmData symbol unavailable", e)
                  abnormalReason = "jni_unavailable"
                  break
                }
              } else if (read == 0) {
                consecutiveZeros += 1
                if (consecutiveZeros == ZERO_READ_WARN_INITIAL ||
                    (consecutiveZeros > ZERO_READ_WARN_INITIAL &&
                        (consecutiveZeros - ZERO_READ_WARN_INITIAL) % ZERO_READ_WARN_INTERVAL == 0)
                ) {
                  Log.w(TAG, "AudioRecord read returned 0 continuously ($consecutiveZeros times); backing off")
                }
                try {
                  Thread.sleep(ZERO_READ_BACKOFF_MS)
                } catch (_: InterruptedException) {
                  Thread.currentThread().interrupt()
                  break
                }
              } else {
                Log.w(TAG, "AudioRecord read terminated with error=$read")
                abnormalReason = "audio_record_error_$read"
                break
              }
            }
          } catch (e: Exception) {
            if (capturing.get()) {
              Log.w(TAG, "System audio capture loop threw exception", e)
              abnormalReason = e.message ?: "capture_loop_error"
            }
          }
          if (abnormalReason != null && capturing.compareAndSet(true, false)) {
            stopCaptureInternal(keepServiceAlive = RecordingNotificationService.isActive())
            RecordingNotificationService.downgradeToMicrophoneIfActive(appContext)
            notifyNativeCaptureStopped(abnormalReason)
          }
        },
        "NoteletSystemAudio",
      )
      captureThread = thread
      thread.start()
    }

    Log.i(TAG, "System audio capture started (sampleRate=$sampleRate, channels=$channels)")
    return "ok"
  }

  private data class StartedAudioRecord(
    val record: AudioRecord,
    val sampleRate: Int,
    val channels: Int,
  )

  @RequiresApi(Build.VERSION_CODES.Q)
  @SuppressLint("MissingPermission")
  private fun createAndStartAudioRecord(
    playbackConfig: AudioPlaybackCaptureConfiguration,
  ): StartedAudioRecord? {
    val candidates = listOf(
      Triple(48_000, AudioFormat.CHANNEL_IN_MONO, 1),
      Triple(44_100, AudioFormat.CHANNEL_IN_MONO, 1),
      Triple(16_000, AudioFormat.CHANNEL_IN_MONO, 1),
      Triple(48_000, AudioFormat.CHANNEL_IN_STEREO, 2),
      Triple(44_100, AudioFormat.CHANNEL_IN_STEREO, 2),
    )

    for ((sampleRate, channelMask, channels) in candidates) {
      val minBuf = AudioRecord.getMinBufferSize(
        sampleRate,
        channelMask,
        AudioFormat.ENCODING_PCM_16BIT,
      )
      if (minBuf <= 0) {
        continue
      }
      val desiredBuf = maxOf(minBuf * 2, sampleRate * channels * 2 / 10)
      var record: AudioRecord? = null
      try {
        val format = AudioFormat.Builder()
          .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
          .setSampleRate(sampleRate)
          .setChannelMask(channelMask)
          .build()
        record = AudioRecord.Builder()
          .setAudioFormat(format)
          .setBufferSizeInBytes(desiredBuf)
          .setAudioPlaybackCaptureConfig(playbackConfig)
          .build()
        if (record.state != AudioRecord.STATE_INITIALIZED) {
          record.release()
          continue
        }
        record.startRecording()
        if (record.recordingState != AudioRecord.RECORDSTATE_RECORDING) {
          try {
            record.stop()
          } catch (_: Exception) {}
          record.release()
          continue
        }
        return StartedAudioRecord(record, sampleRate, channels)
      } catch (e: Exception) {
        Log.w(TAG, "AudioRecord candidate failed (rate=$sampleRate, ch=$channels)", e)
        try {
          record?.release()
        } catch (_: Exception) {}
      }
    }
    return null
  }

  @JvmStatic
  fun stopCapture(context: Context, keepServiceAlive: Boolean) {
    stopCaptureInternal(keepServiceAlive)
    if (keepServiceAlive) {
      RecordingNotificationService.downgradeToMicrophoneIfActive(context.applicationContext)
    } else {
      RecordingNotificationService.clearMediaProjectionFlag()
    }
  }

  internal fun stopCaptureInternal(keepServiceAlive: Boolean): Boolean {
    val wasCapturing = capturing.getAndSet(false)
    val recordToRelease: AudioRecord?
    val projectionToStop: MediaProjection?
    val callbackToUnregister: MediaProjection.Callback?
    val threadToJoin: Thread?

    synchronized(captureLock) {
      recordToRelease = audioRecord
      audioRecord = null
      projectionToStop = mediaProjection
      mediaProjection = null
      callbackToUnregister = projectionCallback
      projectionCallback = null
      threadToJoin = captureThread
      captureThread = null
    }

    if (!keepServiceAlive) {
      RecordingNotificationService.clearMediaProjectionFlag()
    }

    if (recordToRelease == null && projectionToStop == null && threadToJoin == null) {
      if (Looper.myLooper() != Looper.getMainLooper()) {
        val prevTeardown = lastTeardownThread
        if (prevTeardown != null && prevTeardown !== Thread.currentThread()) {
          try {
            prevTeardown.join(500L)
          } catch (_: InterruptedException) {
            Thread.currentThread().interrupt()
          }
        }
      }
      return wasCapturing
    }

    if (threadToJoin != null && threadToJoin !== Thread.currentThread()) {
      threadToJoin.interrupt()
    }

    val releaseResources = {
      synchronized(teardownLock) {
        if (recordToRelease != null) {
          try {
            if (recordToRelease.recordingState == AudioRecord.RECORDSTATE_RECORDING) {
              recordToRelease.stop()
            }
          } catch (e: Exception) {
            Log.w(TAG, "AudioRecord stop failed", e)
          }
        }

        if (threadToJoin != null && threadToJoin !== Thread.currentThread()) {
          try {
            threadToJoin.join(500L)
          } catch (_: InterruptedException) {
            Thread.currentThread().interrupt()
          }
        }

        if (recordToRelease != null) {
          try {
            recordToRelease.release()
          } catch (e: Exception) {
            Log.w(TAG, "AudioRecord release failed", e)
          }
        }

        if (projectionToStop != null) {
          releaseProjectionSafely(projectionToStop, callbackToUnregister)
        }
      }
    }

    if (Looper.myLooper() == Looper.getMainLooper()) {
      val teardownThread = Thread(releaseResources, "NoteletAudioTeardown").apply {
        isDaemon = true
      }
      lastTeardownThread = teardownThread
      teardownThread.start()
    } else {
      val prevTeardown = lastTeardownThread
      if (prevTeardown != null && prevTeardown !== Thread.currentThread()) {
        try {
          prevTeardown.join(500L)
        } catch (_: InterruptedException) {
          Thread.currentThread().interrupt()
        }
      }
      releaseResources()
    }
    return wasCapturing
  }

  private fun releaseProjectionSafely(
    projection: MediaProjection,
    callback: MediaProjection.Callback?,
  ) {
    if (callback != null) {
      try {
        projection.unregisterCallback(callback)
      } catch (e: Exception) {
        Log.w(TAG, "Failed to unregister MediaProjection callback", e)
      }
    }
    try {
      projection.stop()
    } catch (e: Exception) {
      Log.w(TAG, "Failed to stop MediaProjection", e)
    }
  }

  internal fun notifyNativeCaptureStopped(reason: String) {
    try {
      nativeOnCaptureStopped(reason)
    } catch (e: UnsatisfiedLinkError) {
      Log.w(TAG, "nativeOnCaptureStopped symbol unavailable", e)
    }
  }
}

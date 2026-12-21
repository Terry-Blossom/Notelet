package app.notelet.desktop

import android.Manifest
import android.app.Activity
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Color
import android.media.projection.MediaProjectionConfig
import android.media.projection.MediaProjectionManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import android.util.Log
import androidx.activity.SystemBarStyle
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.ActivityResultLauncher
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import java.lang.ref.WeakReference
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

class MainActivity : TauriActivity() {
  private lateinit var mediaProjectionLauncher: ActivityResultLauncher<Intent>

  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge(
      statusBarStyle = SystemBarStyle.auto(Color.TRANSPARENT, Color.TRANSPARENT),
      navigationBarStyle = SystemBarStyle.auto(Color.TRANSPARENT, Color.TRANSPARENT),
    )
    super.onCreate(savedInstanceState)
    currentActivity = WeakReference(this)

    // 録音中フローティング・アイランドの監視スレッドを起動し、現在の設定・状態を反映する。
    IslandOverlayBridge.arm(applicationContext)

    mediaProjectionLauncher = registerForActivityResult(
      ActivityResultContracts.StartActivityForResult()
    ) { result ->
      val granted = result.resultCode == Activity.RESULT_OK && result.data != null
      completeMediaProjectionRequest(
        MediaProjectionConsentResult(
          granted = granted,
          resultCode = result.resultCode,
          data = if (granted) result.data else null,
          errorCode = if (granted) null else "permission_denied",
        )
      )
    }

    // 録音に必須のマイク権限と、Android 13+ の通知表示権限を起動時にまとめて要求する。
    val missingPermissions = mutableListOf<String>()
    if (ContextCompat.checkSelfPermission(this, Manifest.permission.RECORD_AUDIO)
        != PackageManager.PERMISSION_GRANTED
    ) {
      missingPermissions.add(Manifest.permission.RECORD_AUDIO)
    }
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
        ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS)
        != PackageManager.PERMISSION_GRANTED
    ) {
      missingPermissions.add(Manifest.permission.POST_NOTIFICATIONS)
      notificationPermissionRequested.set(true)
    }
    if (missingPermissions.isNotEmpty()) {
      ActivityCompat.requestPermissions(
        this,
        missingPermissions.toTypedArray(),
        REQUEST_CODE_STARTUP_PERMISSIONS,
      )
    }
  }

  override fun onResume() {
    super.onResume()
    currentActivity = WeakReference(this)
    // 権限許可画面から戻った直後などにアイランドの状態を反映し直す。
    IslandOverlayBridge.arm(applicationContext)
  }

  override fun onDestroy() {
    if (currentActivity?.get() === this) {
      currentActivity = null
      completeMediaProjectionRequest(
        MediaProjectionConsentResult(
          granted = false,
          resultCode = Activity.RESULT_CANCELED,
          data = null,
          errorCode = "capture_failed:activity_destroyed",
        )
      )
    }
    if (isFinishing) {
      SystemAudioCaptureBridge.stopCapture(applicationContext, false)
    }
    super.onDestroy()
  }

  data class MediaProjectionConsentResult(
    val granted: Boolean,
    val resultCode: Int,
    val data: Intent?,
    val errorCode: String?,
  )

  private class PendingProjectionRequest {
    val latch = CountDownLatch(1)
    @Volatile
    var result: MediaProjectionConsentResult? = null
  }

  companion object {
    private const val TAG = "NoteletMainActivity"
    private const val REQUEST_CODE_STARTUP_PERMISSIONS = 1001
    private const val REQUEST_CODE_POST_NOTIFICATIONS = 1002
    private const val DEFAULT_PROJECTION_CONSENT_TIMEOUT_MS = 60_000L

    @Volatile
    private var currentActivity: WeakReference<MainActivity>? = null
    private val notificationPermissionRequested = AtomicBoolean(false)

    private val projectionRequestLock = Any()
    private var pendingProjectionRequest: PendingProjectionRequest? = null

    private fun completeMediaProjectionRequest(result: MediaProjectionConsentResult) {
      val req = synchronized(projectionRequestLock) {
        val current = pendingProjectionRequest
        pendingProjectionRequest = null
        current
      }
      if (req != null) {
        req.result = result
        req.latch.countDown()
      }
    }

    fun requestMediaProjectionConsent(
      timeoutMs: Long = DEFAULT_PROJECTION_CONSENT_TIMEOUT_MS,
    ): MediaProjectionConsentResult {
      if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
        return MediaProjectionConsentResult(
          granted = false,
          resultCode = Activity.RESULT_CANCELED,
          data = null,
          errorCode = "api_unsupported",
        )
      }
      val activity = currentActivity?.get()
      if (activity == null || activity.isFinishing || activity.isDestroyed) {
        return MediaProjectionConsentResult(
          granted = false,
          resultCode = Activity.RESULT_CANCELED,
          data = null,
          errorCode = "capture_failed:activity_unavailable",
        )
      }
      val projectionManager =
        activity.getSystemService(Context.MEDIA_PROJECTION_SERVICE) as? MediaProjectionManager
          ?: return MediaProjectionConsentResult(
            granted = false,
            resultCode = Activity.RESULT_CANCELED,
            data = null,
            errorCode = "capture_failed:projection_manager_unavailable",
          )

      val request = PendingProjectionRequest()
      synchronized(projectionRequestLock) {
        pendingProjectionRequest?.let { stale ->
          stale.result = MediaProjectionConsentResult(
            granted = false,
            resultCode = Activity.RESULT_CANCELED,
            data = null,
            errorCode = "capture_failed:superseded",
          )
          stale.latch.countDown()
        }
        pendingProjectionRequest = request
      }

      activity.runOnUiThread {
        if (activity.isFinishing || activity.isDestroyed) {
          completeMediaProjectionRequest(
            MediaProjectionConsentResult(
              granted = false,
              resultCode = Activity.RESULT_CANCELED,
              data = null,
              errorCode = "capture_failed:activity_unavailable",
            )
          )
          return@runOnUiThread
        }
        try {
          val captureIntent = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            projectionManager.createScreenCaptureIntent(
              MediaProjectionConfig.createConfigForDefaultDisplay()
            )
          } else {
            projectionManager.createScreenCaptureIntent()
          }
          activity.mediaProjectionLauncher.launch(captureIntent)
        } catch (e: Exception) {
          Log.w(TAG, "Failed to launch MediaProjection consent intent", e)
          completeMediaProjectionRequest(
            MediaProjectionConsentResult(
              granted = false,
              resultCode = Activity.RESULT_CANCELED,
              data = null,
              errorCode = "capture_failed:${e.message ?: "intent_launch_failed"}",
            )
          )
        }
      }

      val completed = try {
        request.latch.await(timeoutMs, TimeUnit.MILLISECONDS)
      } catch (_: InterruptedException) {
        Thread.currentThread().interrupt()
        false
      }

      if (!completed) {
        synchronized(projectionRequestLock) {
          if (pendingProjectionRequest === request) {
            pendingProjectionRequest = null
          }
        }
        return MediaProjectionConsentResult(
          granted = false,
          resultCode = Activity.RESULT_CANCELED,
          data = null,
          errorCode = "capture_failed:consent_timeout",
        )
      }

      return request.result ?: MediaProjectionConsentResult(
        granted = false,
        resultCode = Activity.RESULT_CANCELED,
        data = null,
        errorCode = "permission_denied",
      )
    }

    /**
     * フローティング・アイランド用のオーバーレイ権限（SYSTEM_ALERT_WINDOW）を要求する。
     * 通常の権限ダイアログでは付与できないため、設定画面（ACTION_MANAGE_OVERLAY_PERMISSION）を開く。
     */
    @JvmStatic
    fun requestOverlayPermission() {
      val activity = currentActivity?.get() ?: return
      if (Settings.canDrawOverlays(activity)) {
        return
      }
      activity.runOnUiThread {
        if (activity.isFinishing || activity.isDestroyed) {
          return@runOnUiThread
        }
        try {
          val intent = Intent(
            Settings.ACTION_MANAGE_OVERLAY_PERMISSION,
            Uri.parse("package:${activity.packageName}"),
          )
          activity.startActivity(intent)
        } catch (e: Exception) {
          Log.w(TAG, "Failed to open overlay permission settings", e)
        }
      }
    }

    fun requestNotificationPermissionIfNeeded() {
      if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
        return
      }
      val activity = currentActivity?.get() ?: return
      if (ContextCompat.checkSelfPermission(activity, Manifest.permission.POST_NOTIFICATIONS)
          == PackageManager.PERMISSION_GRANTED
      ) {
        return
      }
      if (!notificationPermissionRequested.compareAndSet(false, true)) {
        return
      }
      activity.runOnUiThread {
        if (!activity.isFinishing && !activity.isDestroyed) {
          ActivityCompat.requestPermissions(
            activity,
            arrayOf(Manifest.permission.POST_NOTIFICATIONS),
            REQUEST_CODE_POST_NOTIFICATIONS,
          )
        }
      }
    }
  }
}

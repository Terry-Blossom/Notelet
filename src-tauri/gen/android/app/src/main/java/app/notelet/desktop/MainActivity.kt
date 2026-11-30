package app.notelet.desktop

import android.Manifest
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import androidx.activity.enableEdgeToEdge
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import java.lang.ref.WeakReference
import java.util.concurrent.atomic.AtomicBoolean

class MainActivity : TauriActivity() {
  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
    currentActivity = WeakReference(this)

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
  }

  override fun onDestroy() {
    if (currentActivity?.get() === this) {
      currentActivity = null
    }
    super.onDestroy()
  }

  companion object {
    private const val REQUEST_CODE_STARTUP_PERMISSIONS = 1001
    private const val REQUEST_CODE_POST_NOTIFICATIONS = 1002

    @Volatile
    private var currentActivity: WeakReference<MainActivity>? = null
    private val notificationPermissionRequested = AtomicBoolean(false)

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

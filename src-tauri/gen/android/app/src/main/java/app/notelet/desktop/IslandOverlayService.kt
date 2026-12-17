package app.notelet.desktop

import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.SharedPreferences
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.PixelFormat
import android.graphics.RectF
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.SystemClock
import android.provider.Settings
import android.util.AttributeSet
import android.util.Log
import android.view.Gravity
import android.view.LayoutInflater
import android.view.View
import android.view.WindowManager
import android.widget.Button
import android.widget.TextView
import java.util.Locale
import kotlin.math.PI
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt
import kotlin.math.sin

/**
 * 入力レベルに連動する波形ビュー。
 *
 * `level` が 0 より大きい間だけ `postInvalidateOnAnimation()` で自前に再描画し、
 * 無音・一時停止中は描画を止めて電池消費を抑える。
 */
class IslandWaveformView @JvmOverloads constructor(
  context: Context,
  attrs: AttributeSet? = null,
  defStyleAttr: Int = 0,
) : View(context, attrs, defStyleAttr) {

  private val barPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
    color = Color.parseColor("#FF4ADE80")
    style = Paint.Style.FILL
  }
  private val rect = RectF()
  private val phases = FloatArray(BAR_COUNT) { index -> (index * 0.37f) % 1f }
  private var level = 0f

  fun setLevel(value: Float) {
    val clamped = value.coerceIn(0f, 1f)
    if (clamped != level) {
      level = clamped
      invalidate()
    }
  }

  override fun onDraw(canvas: Canvas) {
    super.onDraw(canvas)
    val w = width.toFloat()
    val h = height.toFloat()
    if (w <= 0f || h <= 0f) {
      return
    }
    val barWidth = w / (BAR_COUNT * 2f - 1f)
    val phase = (SystemClock.uptimeMillis() % 1000L) / 1000f
    for (index in 0 until BAR_COUNT) {
      val wobble = 0.55f + 0.45f * sin((phase + phases[index]) * 2.0 * PI).toFloat()
      val ratio = min(1f, 0.18f + level * wobble * 0.9f)
      val barHeight = max(2f, h * ratio)
      val left = index * barWidth * 2f
      val top = (h - barHeight) / 2f
      rect.set(left, top, left + barWidth, top + barHeight)
      canvas.drawRoundRect(rect, barWidth / 2f, barWidth / 2f, barPaint)
    }
    if (level > 0.02f) {
      postInvalidateOnAnimation()
    }
  }

  private companion object {
    const val BAR_COUNT = 5
  }
}

/**
 * 別ラインが作成する `app.notelet.desktop.RecordingLiveState` を読むだけの読み取り口。
 *
 * ファイルがまだ存在しなくてもコンパイルエラーにならないよう、`Class.forName` で解決し、
 * 解決できない場合は「録音していない」扱いにフォールバックする。
 */
private object RecordingLiveStateReader {
  private const val TAG = "NoteletIslandState"
  private const val CLASS_NAME = "app.notelet.desktop.RecordingLiveState"

  private val stateClass: Class<*>? by lazy {
    try {
      Class.forName(CLASS_NAME)
    } catch (e: Throwable) {
      Log.w(TAG, "RecordingLiveState is unavailable", e)
      null
    }
  }

  private val instance: Any? by lazy {
    val cls = stateClass ?: return@lazy null
    try {
      cls.getField("INSTANCE").get(null)
    } catch (e: Throwable) {
      Log.w(TAG, "RecordingLiveState.INSTANCE is unavailable", e)
      null
    }
  }

  private fun capitalize(name: String): String =
    if (name.isEmpty()) name else name.substring(0, 1).uppercase(Locale.US) + name.substring(1)

  /** Kotlin `object` のプロパティはインスタンス getter / インスタンスフィールドとして生成される。 */
  private fun read(name: String): Any? {
    val cls = stateClass ?: return null
    try {
      return cls.getMethod("get" + capitalize(name)).invoke(instance)
    } catch (_: Throwable) {
      // getter が見つからない場合はフィールドへフォールバックする。
    }
    return try {
      val field = cls.getDeclaredField(name)
      field.setAccessible(true)
      field.get(instance)
    } catch (_: Throwable) {
      null
    }
  }

  fun isActive(): Boolean = read("active") as? Boolean ?: false

  fun isPaused(): Boolean = read("paused") as? Boolean ?: false

  fun startedAtElapsedRealtime(): Long = (read("startedAtElapsedRealtime") as? Number)?.toLong() ?: 0L

  fun elapsedMs(): Long = (read("elapsedMs") as? Number)?.toLong() ?: 0L

  fun level(): Float = (read("level") as? Number)?.toFloat() ?: 0f

  fun latestText(): String = read("latestText") as? String ?: ""
}

/**
 * Rust（`island_overlay.rs`）と `IslandOverlayService` の橋渡し。
 *
 * - 設定「録音中のライブアラート」（既定 OFF）は Android 側 SharedPreferences に永続化する。
 * - Rust 側の監視スレッドが 500ms 周期で [syncFromNative] を呼び、サービスの起動／停止を決める。
 */
object IslandOverlayBridge {
  private const val TAG = "NoteletIslandBridge"
  private const val PREF_NAME = "notelet_island_overlay"
  private const val KEY_ENABLED = "live_alert_enabled"

  const val STATUS_SUPPORTED = 1
  const val STATUS_ENABLED = 2
  const val STATUS_PERMISSION = 4

  @JvmStatic
  external fun nativeArmIslandOverlay()

  @JvmStatic
  external fun nativeOnIslandAction(action: String): Boolean

  /** minSdk は 24 だが `TYPE_APPLICATION_OVERLAY` は API 26 以降のため、26 未満は非対応。 */
  @JvmStatic
  fun isSupported(): Boolean = Build.VERSION.SDK_INT >= Build.VERSION_CODES.O

  @JvmStatic
  fun isEnabled(context: Context): Boolean = try {
    prefs(context).getBoolean(KEY_ENABLED, false)
  } catch (e: Exception) {
    Log.w(TAG, "Failed to read live alert preference", e)
    false
  }

  @JvmStatic
  fun setEnabled(context: Context, enabled: Boolean) {
    try {
      prefs(context).edit().putBoolean(KEY_ENABLED, enabled).apply()
    } catch (e: Exception) {
      Log.w(TAG, "Failed to write live alert preference", e)
    }
  }

  @JvmStatic
  fun canDrawOverlays(context: Context): Boolean =
    Build.VERSION.SDK_INT >= Build.VERSION_CODES.M && Settings.canDrawOverlays(context)

  @JvmStatic
  fun isRecordingActive(): Boolean = RecordingLiveStateReader.isActive()

  /** Rust 側 `decode_status_mask()` と対になるビット列。 */
  @JvmStatic
  fun statusMask(context: Context): Int {
    var mask = 0
    if (isSupported()) {
      mask = mask or STATUS_SUPPORTED
    }
    if (isEnabled(context)) {
      mask = mask or STATUS_ENABLED
    }
    if (canDrawOverlays(context)) {
      mask = mask or STATUS_PERMISSION
    }
    return mask
  }

  /**
   * 設定・権限・録音状態を見てサービスの起動／停止を同期する。
   * Rust 側監視スレッドと `MainActivity` の双方から呼ばれる（冪等）。
   */
  @JvmStatic
  fun syncFromNative(context: Context) {
    val appContext = context.applicationContext
    val shouldRun = isSupported() &&
      isEnabled(appContext) &&
      canDrawOverlays(appContext) &&
      isRecordingActive()
    if (shouldRun) {
      // 既に起動中でも startService は冪等（onStartCommand が状態を再評価するだけ）。
      start(appContext)
    } else if (IslandOverlayService.isRunning()) {
      stop(appContext)
    }
  }

  /** Rust 側監視スレッドを起動し、いまの状態を反映する。 */
  @JvmStatic
  fun arm(context: Context) {
    try {
      nativeArmIslandOverlay()
    } catch (e: UnsatisfiedLinkError) {
      Log.w(TAG, "nativeArmIslandOverlay symbol unavailable", e)
    }
    syncFromNative(context)
  }

  @JvmStatic
  fun start(context: Context) {
    if (!isSupported()) {
      return
    }
    val appContext = context.applicationContext
    try {
      appContext.startService(
        Intent(appContext, IslandOverlayService::class.java).apply {
          action = IslandOverlayService.ACTION_START
        }
      )
    } catch (e: Exception) {
      Log.w(TAG, "Failed to start IslandOverlayService", e)
    }
  }

  @JvmStatic
  fun stop(context: Context) {
    val appContext = context.applicationContext
    try {
      appContext.stopService(Intent(appContext, IslandOverlayService::class.java))
    } catch (e: Exception) {
      Log.w(TAG, "Failed to stop IslandOverlayService", e)
    }
  }

  private fun prefs(context: Context): SharedPreferences =
    context.applicationContext.getSharedPreferences(PREF_NAME, Context.MODE_PRIVATE)
}

/**
 * 録音中に画面上部（ステータスバー直下・左右中央）へピル型ビューを常時表示するオーバーレイサービス。
 *
 * `RecordingLiveState` を 500ms 周期で読み、波形・経過時間・最新文字起こしを描画する。
 * `active == false` になった時点でビューを必ず削除し、自身を停止する。
 */
class IslandOverlayService : Service() {
  private val handler = Handler(Looper.getMainLooper())
  private val pollRunnable = object : Runnable {
    override fun run() {
      if (tick()) {
        handler.postDelayed(this, POLL_INTERVAL_MS)
      }
    }
  }

  private var windowManager: WindowManager? = null
  private var rootView: View? = null
  private var windowParams: WindowManager.LayoutParams? = null
  private var headerView: View? = null
  private var waveformView: IslandWaveformView? = null
  private var elapsedView: TextView? = null
  private var statusView: TextView? = null
  private var transcriptView: TextView? = null
  private var actionsView: View? = null
  private var pauseButton: Button? = null
  private var stopButton: Button? = null

  private var polling = false
  private var expanded = false
  private var currentText = ""

  override fun onCreate() {
    super.onCreate()
    running = true
    windowManager = getSystemService(Context.WINDOW_SERVICE) as? WindowManager
  }

  override fun onBind(intent: Intent?): IBinder? = null

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    if (intent?.action == ACTION_STOP) {
      teardown()
      stopSelf()
      return START_NOT_STICKY
    }
    // API 26 未満・設定 OFF・権限未付与のいずれでも表示しない。
    if (!IslandOverlayBridge.isSupported() ||
      !IslandOverlayBridge.isEnabled(this) ||
      !IslandOverlayBridge.canDrawOverlays(this)
    ) {
      teardown()
      stopSelf()
      return START_NOT_STICKY
    }
    if (!polling) {
      polling = true
      handler.post(pollRunnable)
    }
    return START_NOT_STICKY
  }

  override fun onTaskRemoved(rootIntent: Intent?) {
    teardown()
    stopSelf()
    super.onTaskRemoved(rootIntent)
  }

  override fun onDestroy() {
    teardown()
    running = false
    super.onDestroy()
  }

  /** 1 周期ぶんの描画。サービスを継続すべきなら true を返す。 */
  private fun tick(): Boolean {
    if (!RecordingLiveStateReader.isActive()) {
      teardown()
      stopSelf()
      return false
    }
    if (!IslandOverlayBridge.canDrawOverlays(this) || !ensureView()) {
      teardown()
      stopSelf()
      return false
    }

    val paused = RecordingLiveStateReader.isPaused()
    val text = RecordingLiveStateReader.latestText()
    currentText = text

    waveformView?.setLevel(if (paused) 0f else RecordingLiveStateReader.level())
    elapsedView?.text = formatElapsed(resolveElapsedMs())
    statusView?.text = if (paused) labelPaused() else labelRecording()
    pauseButton?.text = if (paused) labelResume() else labelPause()

    if (expanded) {
      transcriptView?.text = text
      transcriptView?.visibility = if (text.isEmpty()) View.GONE else View.VISIBLE
    }
    return true
  }

  private fun resolveElapsedMs(): Long {
    val elapsed = RecordingLiveStateReader.elapsedMs()
    if (elapsed > 0L) {
      return elapsed
    }
    val startedAt = RecordingLiveStateReader.startedAtElapsedRealtime()
    if (startedAt <= 0L) {
      return 0L
    }
    return (SystemClock.elapsedRealtime() - startedAt).coerceAtLeast(0L)
  }

  private fun formatElapsed(ms: Long): String {
    val totalSeconds = (ms / 1000L).coerceAtLeast(0L)
    return String.format(Locale.US, "%02d:%02d", totalSeconds / 60L, totalSeconds % 60L)
  }

  private fun ensureView(): Boolean {
    if (rootView != null) {
      return true
    }
    val manager = windowManager ?: return false
    if (!IslandOverlayBridge.canDrawOverlays(this)) {
      return false
    }
    return try {
      val view = LayoutInflater.from(this).inflate(R.layout.island_overlay, null)
      val params = buildParams()
      bindViews(view)
      manager.addView(view, params)
      rootView = view
      windowParams = params
      true
    } catch (e: Exception) {
      Log.w(TAG, "Failed to add island overlay view", e)
      rootView = null
      windowParams = null
      false
    }
  }

  private fun buildParams(): WindowManager.LayoutParams {
    // 呼び出し側（IslandOverlayBridge.isSupported / onStartCommand）で API 26 未満は弾いている。
    val params = WindowManager.LayoutParams(
      WindowManager.LayoutParams.WRAP_CONTENT,
      WindowManager.LayoutParams.WRAP_CONTENT,
      WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY,
      WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL,
      PixelFormat.TRANSLUCENT,
    )
    params.gravity = Gravity.TOP or Gravity.CENTER_HORIZONTAL
    params.y = statusBarHeight() + dp(8)
    return params
  }

  private fun bindViews(view: View) {
    headerView = view.findViewById(R.id.island_header)
    waveformView = view.findViewById(R.id.island_wave)
    elapsedView = view.findViewById(R.id.island_elapsed)
    statusView = view.findViewById(R.id.island_status)
    transcriptView = view.findViewById(R.id.island_transcript)
    actionsView = view.findViewById(R.id.island_actions)
    pauseButton = view.findViewById(R.id.island_btn_pause)
    stopButton = view.findViewById(R.id.island_btn_stop)

    stopButton?.text = labelStop()
    headerView?.setOnClickListener { toggleExpanded() }
    pauseButton?.setOnClickListener { onPauseResumeClicked() }
    stopButton?.setOnClickListener { onStopClicked() }
  }

  private fun toggleExpanded() {
    expanded = !expanded
    actionsView?.visibility = if (expanded) View.VISIBLE else View.GONE
    transcriptView?.visibility = if (expanded && currentText.isNotEmpty()) View.VISIBLE else View.GONE
    val view = rootView
    val params = windowParams
    if (view != null && params != null) {
      try {
        windowManager?.updateViewLayout(view, params)
      } catch (e: Exception) {
        Log.w(TAG, "Failed to update island overlay layout", e)
      }
    }
  }

  private fun onPauseResumeClicked() {
    val action = if (RecordingLiveStateReader.isPaused()) "resume" else "pause"
    if (!dispatch(action)) {
      openApp()
    }
  }

  private fun onStopClicked() {
    if (!dispatch("stop")) {
      openApp()
    }
  }

  /** Rust 側の既存録音コマンドへ橋渡しする。橋渡しできなければ false。 */
  private fun dispatch(action: String): Boolean = try {
    IslandOverlayBridge.nativeOnIslandAction(action)
  } catch (e: UnsatisfiedLinkError) {
    Log.w(TAG, "nativeOnIslandAction symbol unavailable", e)
    false
  }

  private fun openApp() {
    try {
      val intent = Intent(this, MainActivity::class.java).apply {
        flags = Intent.FLAG_ACTIVITY_NEW_TASK or
          Intent.FLAG_ACTIVITY_SINGLE_TOP or
          Intent.FLAG_ACTIVITY_CLEAR_TOP
      }
      startActivity(intent)
    } catch (e: Exception) {
      Log.w(TAG, "Failed to open Notelet from island", e)
    }
  }

  private fun teardown() {
    polling = false
    handler.removeCallbacks(pollRunnable)
    val view = rootView
    rootView = null
    windowParams = null
    expanded = false
    currentText = ""
    if (view != null) {
      try {
        windowManager?.removeView(view)
      } catch (e: Exception) {
        Log.w(TAG, "Failed to remove island overlay view", e)
      }
    }
    headerView = null
    waveformView = null
    elapsedView = null
    statusView = null
    transcriptView = null
    actionsView = null
    pauseButton = null
    stopButton = null
  }

  private fun statusBarHeight(): Int {
    val id = resources.getIdentifier("status_bar_height", "dimen", "android")
    return if (id > 0) resources.getDimensionPixelSize(id) else dp(24)
  }

  private fun dp(value: Int): Int = (value * resources.displayMetrics.density).roundToInt()

  private fun isJapanese(): Boolean {
    val locales = resources.configuration.locales
    return !locales.isEmpty && locales[0]?.language == "ja"
  }

  private fun labelRecording(): String = if (isJapanese()) "録音中" else "Recording"

  private fun labelPaused(): String = if (isJapanese()) "一時停止中" else "Paused"

  private fun labelPause(): String = if (isJapanese()) "一時停止" else "Pause"

  private fun labelResume(): String = if (isJapanese()) "再開" else "Resume"

  private fun labelStop(): String = if (isJapanese()) "停止" else "Stop"

  companion object {
    private const val TAG = "NoteletIsland"
    const val ACTION_START = "app.notelet.desktop.action.START_ISLAND_OVERLAY"
    const val ACTION_STOP = "app.notelet.desktop.action.STOP_ISLAND_OVERLAY"
    private const val POLL_INTERVAL_MS = 500L

    @Volatile
    private var running = false

    @JvmStatic
    fun isRunning(): Boolean = running
  }
}

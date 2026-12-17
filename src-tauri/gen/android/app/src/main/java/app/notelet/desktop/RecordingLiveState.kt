package app.notelet.desktop

object RecordingLiveState {
    @Volatile var active: Boolean = false
    @Volatile var paused: Boolean = false
    @Volatile var startedAtElapsedRealtime: Long = 0L
    @Volatile var elapsedMs: Long = 0L
    @Volatile var level: Float = 0f
    @Volatile var latestText: String = ""
}

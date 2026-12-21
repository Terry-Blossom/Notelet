# Add project specific ProGuard rules here.
# You can control the set of applied configuration files using the
# proguardFiles setting in build.gradle.
#
# For more details, see
#   http://developer.android.com/guide/developing/tools/proguard.html

# If your project uses WebView with JS, uncomment the following
# and specify the fully qualified class name to the JavaScript interface
# class:
#-keepclassmembers class fqcn.of.javascript.interface.for.webview {
#   public *;
#}

# Uncomment this to preserve the line number information for
# debugging stack traces.
#-keepattributes SourceFile,LineNumberTable

# If you keep the line number information, uncomment this to
# hide the original source file name.
# Keep JNI entry points invoked from Rust (Android APK updater & file exporter)
-keep class app.notelet.desktop.ApkInstaller { *; }
-keep class app.notelet.desktop.FileExporter { *; }
# Keep JNI entry points invoked from Rust (Android recording notification service & system audio capture)
-keep class app.notelet.desktop.RecordingNotificationBridge { *; }
-keep class app.notelet.desktop.SystemAudioCaptureBridge { *; }
# Keep the shared recording live state read by the floating island overlay (cross-feature contract)
-keep class app.notelet.desktop.RecordingLiveState { *; }
# Keep the recording notification service (notification actions are delivered as service intents)
-keep class app.notelet.desktop.RecordingNotificationService { *; }
# Keep JNI entry points invoked from Rust (Android floating island overlay & MainActivity permission prompt)
-keep class app.notelet.desktop.IslandOverlayBridge { *; }
-keep class app.notelet.desktop.IslandOverlayService { *; }
-keepclassmembers class app.notelet.desktop.MainActivity {
    public static void requestOverlayPermission();
}

# Keep all JNI entry points and static methods invoked from Rust (`src/service/system/android.rs`).
-keep class es.nico.degenview.DegenViewBridge { *; }
-keep class es.nico.degenview.MainActivity { *; }
-keep class com.google.androidgamesdk.** { *; }

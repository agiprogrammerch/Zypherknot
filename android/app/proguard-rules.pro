# Zypherknot ProGuard/R8 rules (release builds).

# Keep line numbers for readable crash reports from field devices.
-keepattributes SourceFile,LineNumberTable
-renamesourcefileattribute SourceFile

# Kotlin metadata: required for reflection-free Kotlin features (e.g. sealed
# classes and metadata checks in androidx Compose).
-keep class kotlin.Metadata { *; }
-keepattributes RuntimeVisibleAnnotations

# --- Zypherknot protocol (protobuf-lite, arriving with M1) ------------------
# GeneratedMessageLite subclasses are created reflectively by name.
-keep class * extends com.google.protobuf.GeneratedMessageLite { *; }
-keepclassmembers class * extends com.google.protobuf.GeneratedMessageLite {
  <fields>; <init>(...);
}
-keep class zypherknot.** { *; }

# --- Services are launched from the manifest; R8 keeps those automatically ---
# (maintenance note: keep rules only go stale if names change.)

# Strip verbose/debug logging in release: less string data in the dex, no
# accidental log of sensitive pairing material.
-assumenosideeffects class android.util.Log {
    public static *** v(...);
    public static *** d(...);
}

# Compose references these via reflection-free codegen; the default rules from
# proguard-android-optimize.txt already cover the rest.
-dontwarn org.jetbrains.annotations.**
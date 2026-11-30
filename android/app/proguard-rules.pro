# Zypherknot ProGuard rules.
# M0.8: minification is off, so this stays minimal. When R8 is enabled,
# keep the protobuf/JNI surfaces that M1+ adds.
-dontobfuscate
-keepattributes SourceFile,LineNumberTable
# Zypherknot for Android

Built entirely by GitHub Actions — the APK is never built or signed on a
developer machine and no Android SDK is required locally.

## Target floor: Android 7.0 (API 24)

`minSdk = 24`, `targetSdk = 35`. The configuration exists to keep API 24 fully
supported rather than merely installable:

| Mechanism | Why it matters on API 24 |
|---|---|
| `isCoreLibraryDesugaringEnabled = true` + `desugar_jdk_libs:2.1.5` | androidx and Compose call Java 8+ library APIs; without desugaring they throw `NoSuchMethodError` on Android 7 |
| `multiDexEnabled = true` | Compose pushes the method count near the 64K limit; minSdk 24 has native multidex |
| `android.enableR8.fullMode = true` + `isShrinkResources` | smaller dex, fewer classes loaded, less runtime memory |
| `dependenciesInfo { includeInApk = false }` | removes the dependency-metadata blob from the APK |
| `values-night/themes.xml` | dark background before Compose draws (no white flash); platform Material parent, no AppCompat dependency |
| `lintDebug` in CI | `NewApi` check fails the build if code calls an API above 24 without a `Build.VERSION` guard |
| Vector launcher icon | no PNG mipmap density sets to ship |
| `android:usesCleartextTraffic="false"` | TLS-only by construction |

## Runtime API-level notes in code

- `NotificationChannel` is guarded by `SDK_INT >= O` (API 26+).
- `PendingIntent.FLAG_IMMUTABLE` is API 23+, so it is unconditional at our floor.
- `android:foregroundServiceType="connectedDevice"` in the manifest is a no-op
  below API 29 and required from API 34 up.

## Build

```sh
./gradlew assembleDebug assembleRelease lintDebug test    # runs in CI

## Signing

The release build is always signed, because an unsigned APK cannot be
installed at all:

- CI secrets `ZYPKHERKNOT_KEYSTORE_BASE64`, `ZYPKHERKNOT_KEYSTORE_PASSWORD`,
  `ZYPKHERKNOT_KEY_ALIAS` and `ZYPKHERKNOT_KEY_PASSWORD` sign it with a real
  release key (the workflow writes the keystore to a file and exports
  `ZYPKHERKNOT_KEYSTORE`).
- Without those secrets it falls back to the debug key — installable, but
  anyone can then sign an "update" for the app. For a real release, create the
  key once and add the four secrets:

      keytool -genkeypair -v -keystore zypherknot.keystore \
        -alias zypherknot -keyalg RSA -keysize 4096 -validity 10000
      base64 -w0 zypherknot.keystore      # -> ZYPKHERKNOT_KEYSTORE_BASE64

The keystore never enters the repo (`.gitignore` covers `*.keystore`,
`*.jks`, `keystore.properties`).

The pairing QR is scanned in-app: `zxing-android-embedded` bundles zxing's core
(no Play Services, works from API 24) and the camera permission is optional —
a phone without a camera pairs by pasting the link instead.
```

Artifacts are uploaded by the `android` workflow: `zypherknot-debug-apk`,
`zypherknot-release-unsigned-apk`, and lint/test reports.

## Deploying to a physical phone over wireless adb

Both devices on the same WiFi:

```sh
adb pair <phone-ip>:<pair-port>     # Android 11+; use the pairing code shown
adb connect <phone-ip>:<port>
adb install -r app/build/outputs/apk/debug/app-debug.apk
adb shell monkey -p app.zypherknot -v 500   # smoke test
```

A self-hosted runner on the Linux PC can run these steps in the workflow,
since a GitHub-hosted runner cannot reach the LAN.

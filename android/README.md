# Aula-overblik som Android-app

Samme 5-dages overblik som `aula-cli overview`, men som app på telefonen.

## Sådan virker det
- **Rust-kerne** (`android/rust`): genbruger `aula-api` og selve overblikket
  (`aula/aula-cli/src/commands/overview.rs`) direkte, så desktop og app altid
  viser det samme. Kaldes fra Kotlin via JNI; bruger rustls (ingen OpenSSL).
- **App** (`android/app`): én WebView der viser HTML'en. Træk ned for at
  opdatere; den opdaterer også, hver gang appen åbnes.
- **Login**: MitID i en indbygget WebView. Redirect-URL'en fanges automatisk.
  Ved hver opdatering fornyes access-tokenet med refresh-tokenet (som den
  officielle Aula-app gør bag fingeraftrykket). MitID kræves kun igen, når
  refresh-tokenet er udløbet.
- **Lagring**: tokens, seneste overblik og konfiguration krypteres med en
  AES-nøgle i Android Keystore. Ingen backup ud af telefonen.
- **Konfiguration**: Menu → Indstillinger. Samme YAML som `overview.yaml`.

## Installation
GitHub Actions bygger APK'en ved hvert push (se `.github/workflows/android.yml`)
og lægger den under release-tagget `android-latest`. Åbn release-siden på
telefonen, download `aula-overblik.apk` og tillad installation fra ukendte kilder.

APK'en er signeret med en fast debug-nøgle (`app/debug.keystore`), så nye
versioner kan installeres oven på de gamle. Nøglen er ikke hemmelig.

## Byg selv
Kræver Android SDK + NDK, Rust med `aarch64-linux-android` og `cargo-ndk`:

    cd android/rust && cargo ndk -t arm64-v8a --platform 28 -o ../app/src/main/jniLibs build --release
    cd .. && ./gradlew assembleRelease

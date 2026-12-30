# MPX for Android

[Diagnose a playback problem](diagnostics.md) in **Settings → Developer**. Recording starts off.

MPX 0.8.0 (build 10) runs the [Portable player](portable.md) inside Android
System WebView. It needs Android 9 (API 28) or later and a current WebView.
The app opens without a server, account, network connection or music library.
Its package name is `local.mpx.portable`. The launcher shows the standard
[icon](icon.md), Cobalt. Where the phone uses themed icons, it takes their color.

## Listen on one device

1. Install a signed APK from a trusted build. Open **MPX** and tap **Choose files**.
2. Use the system document picker to select local tracks. Long-press to select
   several files, including optional JPEG, PNG or WebP covers. Choose up to
   1,024 files per selection. Drag and drop is unavailable in the Android app.
   This picker does not import folders or retain
   relative folder paths. File availability depends on the provider's MIME types.
3. Tap a track to start. Use **+** to queue another. WebView and device codec
   support determine which formats work. Keep the app in the foreground.
   Background playback, lock-screen controls and audio focus across apps
   are outside this alpha's guarantees.
4. A new selection replaces the current session. To reopen music after
   Android ends the session, choose **Keep offline** and confirm **Save on
   this device**. The player stores a separate copy in its WebView profile.
   Check that **Saved in this browser** appears before closing the app.
   The saved selection reopens paused. Storage limits apply.
5. To remove that copy and its queue, choose **Manage offline** or **Saved
   copy**, then **Delete offline copy** and **Delete now**. Clearing app
   storage or uninstalling also removes local state. Keep the originals.

The APK requests no Android permissions. It reads the bundled HTML directly
with a fixed HTTPS base for WebView storage and WebCrypto. The base is never
fetched. Some WebView versions intercept the bundled document as a main-frame
`data:` request. MPX permits this once during startup. The exception expires
when the page finishes loading. Navigation and network requests stay blocked.
The system picker requests local documents. MPX accepts only granted
document URIs. It
does not request write access or persist provider grants. Use trusted local
providers and files. A provider is a separate app and controls how it
retrieves documents. Saved copies include names, artwork and playback
state. They have no separate MPX password or encryption. Use a private
device. The manifest disables backup and excludes app data from Android's
cloud backup and device transfer rules.

## Build offline

On macOS or Linux, supply Python 3.12+, a local JDK 17, Android SDK Platform
35 and Build Tools 35.0.0. Set `JAVA_HOME` to the JDK and `ANDROID_HOME` to
the SDK, or pass `--jdk` and `--sdk`. Use `--build-tools` to select another
installed compatible version. The builder never installs packages, runs
Gradle or contacts a repository. From the checkout root run

```sh
python3 -IB packaging/android/build.py --out .local/MPX-unsigned.apk
```

The build calls `tools/bundle.py`'s renderer directly. It hides the folder
button and adjusts the picker text while preserving the original inline
script, styles and content security policy. It stages only that document
as `assets/MPX Portable.html`. AAPT2 compiles the resources, javac and D8
compile the Activity, and zipalign aligns the APK. The builder checks the
archive contents, including the adaptive icon, all three layers, backup
exclusions and embedded player bytes, before publishing to a new path. Use
a local filesystem that supports hard links.

An unsigned APK cannot be installed. For an installable build, have the
owner supply an external keystore and alias through `MPX_ANDROID_KEYSTORE`
and `MPX_ANDROID_ALIAS`. Supply the two passwords in the environment as
`MPX_ANDROID_STORE_PASS` and `MPX_ANDROID_KEY_PASS`. Keep signing material
outside the checkout and out of command lines and logs. Run

```sh
python3 -IB packaging/android/build.py --sign --out .local/MPX-0.8.0-10.apk
```

The builder passes password references to apksigner and verifies the
signature before publication. No key is generated or packaged. An update
requires the same signing identity. Use a separate disposable identity
and device profile for development checks.

## Verify

```sh
python3 -IB tests/test_android.py -v
MPX_ANDROID_TEST_BUILD=1 python3 -IB tests/test_android.py -v
```

The first command checks manifest policy, WebView and picker guards, Portable
integrity, APK payload restrictions and failure handling without an SDK.
The second also builds and checks a temporary unsigned APK with the specified
toolchain. The [Portable browser tests](portable.md#verify-offline-operation)
exercise the shared player separately.

On a disposable device profile in airplane mode, check cold launch, picker
cancellation, multi-select with the existing demo, rotation, **Keep offline**,
a paused reopen after force-stop, deletion and a second reopen with no saved
copy. Check the original documents remain unchanged. Verify actual playback
and device-specific WebView behavior separately before distribution.

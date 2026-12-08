# Tidepool for Android

The same Tidepool as on the desktop, running on the phone: songs download
straight into the phone's Music folder or its SD card, where music players
(Resonada, Poweramp, Symfonium...) find them.

## Install

1. On the phone, open the repository's **Releases** page and download
   `tidepool-android.apk` from **Tidepool for Android (preview)**.
2. Open it. Android asks to allow installs from your browser: allow it once.
3. Open Tidepool. It asks for **All files access**: turn it on for Tidepool,
   then go back. This is what lets it write into Music folders and SD cards.
4. Sign in to Tidal as on the desktop (the link opens in your browser).

Later builds install over the old one and keep your login and queue.

## Using it

- **Share a Tidal link to Tidepool** from the Tidal app or a browser to open
  that album, playlist, track, artist or mix in Tidepool.
- **Library folder:** on first start Tidepool picks `Music/Tidepool` on the SD
  card when there is one, else on the phone. Change it in Settings; the chips
  under the folder name list the Music folders on the phone and SD card.
- **Downloads keep going with the app closed.** Tidepool shows a notification
  while it runs; it keeps the phone and Wi-Fi awake only while something is
  downloading. Tap **Stop** on that notification to quit it completely.
- When an item finishes you get a notification, and Android's media library is
  told about the new songs so players list them right away.
- **Battery optimization:** once Tidepool is up the first time, Android asks
  "Let app always run in background?": tap **Allow**. Android never lets an
  app change this silently. On phones whose maker adds its own battery saver
  (Xiaomi/Redmi/Poco, Samsung, Huawei/Honor, Oppo/Realme/OnePlus, Vivo, Asus,
  Nokia, Tecno/Infinix), Tidepool then opens the right pages: on Xiaomi,
  **Battery saver > No restrictions** and **Autostart > on**. Settings > Keep
  running in the background shows the state and runs this again.
- **The notification shows progress** (track 3 of 12, or the laptop copy)
  with **Pause**, **Resume** and **Cancel** buttons.
- **On this phone** (Settings > Downloads, below the download settings):
  - **Wi-Fi only** (on at first): downloads wait on mobile data. Works with
    Tailscale on: Tidepool looks at the networks under the VPN.
  - **Only while charging** (off at first).
  - **Pause when storage is low**: downloads wait below 1 GB free where the
    library is, and go on above 1.5 GB.
  - **Skip songs already on the phone**: Tidepool reads Android's music
    library (every folder, phone and SD card) and skips a Tidal song with the
    same title, artist and length. The list is refreshed every 30 minutes and
    after downloads.
  - **Replace lower-quality copies** (off at first): when the phone has a
    song only as an MP3 or other lossy file, the better version downloads
    anyway and the old file moves to `Tidepool replaced` at the top of the
    same storage (with a `.nomedia`, so players skip it). Nothing is deleted.
  - **Watched playlists** are checked every day at 3 AM; an alarm wakes the
    phone for it, also after a restart.
  - Waiting items say why in the queue (for example "Waiting for Wi-Fi").
- Dialogs fit the phone's width and dim the page behind them.
- **Upgrade old songs:** finds the phone's MP3s and other lossy songs on
  Tidal, using the files' own tags (title, artist, album, ISRC, length).
  Matches are listed old and new side by side with a play button for each:
  "Exact" (same ISRC) and "Same song" (title, artist, length within 2 s)
  start ticked; "Check this" (length a few seconds off, another title or a
  live take) starts unticked. The ticked ones download at Max quality, and
  each old file moves to `Tidepool replaced` once its new version is in.
- **New songs from the laptop:** copies what Tidepool on the laptop
  downloaded, over Tailscale, instead of downloading it again. On the laptop
  turn on Phone sync (phone icon at the top) and enter its Tailscale address
  and password in the app. "Copy new songs now" or "Check by itself" (every
  hour by default). Songs already on the phone are skipped; a first copy over
  5 GB asks first. Needs the laptop on the same Tidepool version (for the
  list of songs this phone lacks); older laptops still work, a bit slower.

Not on Android: Phone sync (the phone is the library) and ffmpeg (music
videos are saved as `.ts`; songs don't need it).

## How it works

`android/` is a small Java app with no dependencies beyond Android itself:

- The Rust program is built for Android and packaged as
  `lib/<abi>/libtidepool.so`, so Android extracts it to the app's native
  library folder, the one place an app may start programs from.
- `TidepoolService` (a foreground service) starts it on 127.0.0.1:8484 with
  its data in the app's private storage, restarts it if it crashes, watches
  the queue for notifications, and holds wake/Wi-Fi locks while busy. It
  turns the phone rules (`PhoneRules`) into a hold on the queue
  (`POST /api/tidepool/hold`), writes Android's song list for the engine
  (`DeviceSongs`, env `TIDEPOOL_DEVICE_SONGS`), and sets the 3 AM alarm
  (`DailyCheck`).
- `MainActivity` shows the web UI in a WebView. Links to other sites open in
  the browser. `window.TidepoolAndroid.musicFolders()` gives the UI the
  folder suggestions; the UI hides desktop-only parts when it sees it.
- On Android the engine trusts the system's CA certificates (from
  `/apex/com.android.conscrypt/cacerts` or `/system/etc/security/cacerts`).

## Build

Needs Rust (`rustup target add aarch64-linux-android x86_64-linux-android`),
the Android SDK and NDK, JDK 17 to 24, and the web UI built in `ui/dist`:

```sh
cd ui && pnpm install && pnpm build && cd ..
ANDROID_NDK_HOME=/path/to/ndk scripts/build-android.sh   # dist/tidepool-android.apk
scripts/android-smoke-test.sh                            # with an emulator or phone attached
```

`.github/workflows/android.yml` does this on every push, tests the APK in an
Android 15 emulator, and publishes it on the `android-preview` prerelease.

**Signing:** without a key of your own, APKs are signed with
`android/preview.keystore`. Its password (`tidepool-preview`) is public on
purpose, so every build can update the last one. For a private key, add the
repository secrets `ANDROID_KEYSTORE_BASE64` (the keystore, base64, key alias
`tidepool`) and `ANDROID_KEYSTORE_PASSWORD`. Switching keys means uninstalling
the preview once.

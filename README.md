# Tidepool

A lightweight Tidal downloader with a web interface. One small program, no
Docker, no Python, no Node: unzip it and run it on Windows, macOS or Linux.

Tidepool is a native Rust port of [Tidarr](https://github.com/cstaelen/tidarr)
(the web app) and [tiddl](https://github.com/oskvr37/tiddl) (the downloader).
It uses Tidarr's interface, so if you know Tidarr you know Tidepool.

- Search Tidal and download tracks, albums, playlists, mixes, artists, videos and favorites
- Lossless and hi-res FLAC, with tags, covers and lyrics
- Download queue with live progress, retries and rate-limit handling
- Watch playlists and mixes: new tracks are downloaded every night
- `.m3u` playlists, custom file name templates (same `config.toml` as tiddl)
- Download settings as a simple form; paste a Tidal link anywhere to open it
- Readable download console, desktop notifications when downloads finish
- Phone sync over Tailscale for FolderSync (Poweramp) or Symfonium, with a page showing what's on the phone
- Optional password, API key for other apps, custom CSS, custom scripts
- About 7 MB, a few MB of memory when idle

> Private use only. You need a paid Tidal subscription. Support the artists you listen to.

## Install and run (Windows)

1. Download `tidepool-windows-x64.zip` from the [latest release](https://github.com/JoshuaSayo/tidepool/releases/latest).
2. Unzip it anywhere you like, for example `C:\Tools\Tidepool`.
3. Double-click `tidepool.exe`. Your browser opens at <http://localhost:8484>.
   If Windows SmartScreen warns about an unknown app, click **More info → Run anyway**.

Keep the console window open while you use Tidepool; close it to stop.

On macOS and Linux, download the matching archive, extract it and run
`./tidepool` from a terminal.

## Tidal login

The first time, Tidepool asks you to sign in to Tidal: click the link in the
dialog, log in on Tidal's site and approve the device. The dialog closes by
itself and Tidepool remembers the login (`tidepool-data/.tiddl/auth.json`).

Already use tiddl? Copy your tiddl `auth.json` into `tidepool-data/.tiddl/`.
It is the same format.

## Where files go

| What | Where |
|---|---|
| Your music | `Music\Tidepool` in your user folder. Change `download_path` in the settings (⚙️ → Tiddl config) |
| Settings, login, queue | `tidepool-data` next to `tidepool.exe` |

Use `--data-dir <folder>` (or the `TIDEPOOL_DATA` variable) to keep the data
elsewhere. Downloads are written to `tidepool-data/.processing` first and moved
into your library when complete.

## Settings

File naming, quality, cover and playlist options live in
`tidepool-data/.tiddl/config.toml`, editable from the UI. The format is
[tiddl's](https://github.com/oskvr37/tiddl/tree/main/docs). For example, to
save every download as `Artist/Title` in the best quality available:

```toml
[templates]
default = "{artist}/{title}"   # older tiddl short names work, as do {item.artist}/{item.title_version}

[download]
track_quality = "max"          # falls back to the best quality each track has
```

### Max quality (24-bit)

Tidal no longer sends 24-bit streams to the TV login that tiddl and Tidepool
sign in with ([tiddl#379](https://github.com/oskvr37/tiddl/issues/379),
[Tidarr#777](https://github.com/cstaelen/tidarr/issues/777)). With
`track_quality = "max"` Tidepool asks with Tidal's Android client instead,
using a token it gets from your existing login (the approach of
[tiddl#427](https://github.com/oskvr37/tiddl/pull/427)). If Tidal refuses that,
downloads continue in 16-bit, the console says so, and Settings shows
**Sign in for Max quality**: sign in on the page it opens, then paste the
address of the "Oops" page Tidal lands on. Dolby Atmos still uses the main
login, since the Android client gets no Atmos: with `atmos_filter = "allow"`,
songs that have an Atmos mix come in Atmos, the rest in 24-bit stereo.

At Max quality Tidepool also pauses between songs (`max_pacing`, default
`"normal"`: 3-8 s between songs and a 1 minute break every 30), since Tidal has
suspended accounts that pull hi-res streams back to back. Set it to `"short"`,
`"long"` or `"off"` in Settings.

### Upgrade old songs

Settings → **Upgrade old songs** finds MP3s and other lossy songs in your music
library (with the box ticked, also 16-bit FLAC that Tidal has in 24-bit),
looks each one up on Tidal and shows the matches side by side to check. The
ones you keep download in Max quality; the old files move to a
`Tidepool replaced` folder next to the library, never deleted. In the Android
app it looks at the phone's songs instead.

### Updates

Tidepool checks its GitHub releases a minute after starting and every 6 hours.
On a PC, with **Update automatically** on (Settings, the default), it downloads
the new version once nothing is downloading, checks its SHA-256, swaps it in
(the old program is kept as `tidepool.exe.old` until the next start) and
restarts. **Update now** does it right away. The Android app downloads the new
APK and opens Android's installer, which asks for one tap; the first time,
Android asks you to allow installs from Tidepool.

`{title}` includes the version (e.g. "Song (Live)"). Videos use
`templates.video` when it is set.

Music videos in playlists and mixes are skipped by default. With
`videos_filter = "audio"` (under `[download]`) Tidepool downloads each video's
song instead, in the same quality as the other tracks. When Tidal has no
matching song, it keeps the video's sound as `.m4a` (needs ffmpeg).

Everything else is set with Tidarr's environment variables. The easiest way on
Windows is a text file named `.env` in `tidepool-data`:

```ini
# tidepool-data/.env
ADMIN_PASSWORD=choose-a-password
ENABLE_HISTORY=true
SYNC_CRON_EXPRESSION=0 3 * * *
```

| Variable | Default | What it does |
|---|---|---|
| `PORT` | `8484` | Port of the web UI (or `--port`) |
| `HOST` | `127.0.0.1` | Use `0.0.0.0` to open Tidepool from your phone or another PC (or `--host`). Set a password if you do |
| `ADMIN_PASSWORD` | | Ask for a password in the web UI |
| `ENABLE_HISTORY` | `false` | Remember what was downloaded and mark it in the UI |
| `SYNC_CRON_EXPRESSION` | `0 3 * * *` | When watched playlists are checked (cron, local time) |
| `ARTIST_SINGLE_DOWNLOAD` | `false` | Download an artist in one go instead of one queue item per album |
| `M3U_BASEPATH_FILE` | | Prefix for paths in `.m3u` files (default: paths relative to the playlist) |
| `LOCK_QUALITY` | | Force one quality (`low`, `normal`, `high`, `max`) |
| `URL_BASE` | | Serve under a sub-path, e.g. `/tidepool`, behind a reverse proxy |
| `NO_BROWSER` | `false` | Don't open the browser at start (or `--no-browser`) |
| `TIDDL_AUTH` | | Custom Tidal client id and secret (`id;secret`) |
| `TIDEPOOL_HIRES_AUTH` | | Custom client for Max quality downloads (`id;secret`) |
| `RUST_LOG` | `info` | Log detail (`debug` for more) |
| `PHONE_PORT` | `8485` | Port of the phone sync share |
| `PHONE_ALLOW_LAN` | `false` | Also let phones on your home network sync without Tailscale |
| `TAILSCALE_PATH` | | Where `tailscale.exe` is, if not in its usual place |

## Phone sync

Click the phone icon at the top to share your library with your phone. Your
phone then copies new songs from Tidepool on its own schedule, and the same
window shows each phone: online or not, the last song it received, and which
songs are still waiting.

- **How it connects:** over [Tailscale](https://tailscale.com), so it works at
  home, at the office or on mobile data. Install it on the computer and the
  phone and sign in with the same account. Only Tailscale devices can connect
  (set `PHONE_ALLOW_LAN=true` to also allow your home Wi-Fi), and they need
  the password shown in the window.
- **Read-only:** the share is WebDAV on port 8485. Phones can list and copy
  songs; nothing in the library can be changed or deleted from the phone.
- **FolderSync (for Poweramp):** add a WebDAV account with the address, login
  and password from the window, then a folder pair from it to your music
  folder on the phone, one way to the phone, with "Sync deletions" off and
  "Overwrite old files" set to never. Poweramp picks up the new files.
- **Symfonium:** add a WebDAV media provider with the same address, login and
  password. Downloaded or cached songs count as on the phone.
- **Already copied your songs by cable?** Press "Mark as up to date" on the
  phone's card so only new downloads count as waiting.

Tidepool must be running when the phone syncs. If Windows asks whether to let
Tidepool use the network, allow private networks (Tailscale is one).

## Android

Tidepool also runs on Android phones: the same app and web UI, downloading
straight into the phone's Music folder or SD card. Download
`tidepool-android.apk` from the **Tidepool for Android (preview)** release.
See [android/README.md](android/README.md).

## ffmpeg (optional)

Music needs nothing else: Tidepool extracts hi-res FLAC by itself. Music
**videos** need [ffmpeg](https://www.gyan.dev/ffmpeg/builds/) to become
`.mp4`; without it they are saved as `.ts`. Put `ffmpeg.exe` next to
`tidepool.exe` or anywhere on your `PATH`.

## Custom scripts

Like Tidarr, Tidepool runs your own script after each download if it finds one
in `tidepool-data`:

- `custom-script.ps1` / `.cmd` / `.bat` / `.sh`: runs in the download folder before files move to the library (`PROCESSING_PATH`, `ITEM_TYPE`, `ITEM_URL`, `ITEM_NAME`)
- `custom-post-script.*`: runs in the library afterwards (`DESTINATION_PATH`, `FOLDERS_MOVED`, `ITEM_TYPE`, `ITEM_URL`, `ITEM_NAME`)

## Coming from Tidarr

Point `--data-dir` at your Tidarr config folder (the one mounted as `/shared`)
or copy its contents into `tidepool-data`. `config.toml`, `auth.json`, the
queue, history, sync list and custom CSS are all read as-is. Update
`download_path` in `config.toml`, since Docker paths like `/music` don't exist
on Windows.

Not available yet: beets, ReplayGain, Lidarr, Plex/Jellyfin/Navidrome (phone
sync above covers Symfonium),
notifications (Gotify, ntfy, Pushover, Apprise), OIDC login and download
batches.

## Staying up to date

- **The app:** the settings page shows when a new release is out; it never
  updates itself. Download it and replace `tidepool.exe`; your
  `tidepool-data` stays.
- **Upstream changes:** a daily GitHub Action watches Tidarr and tiddl and
  only notifies you: each new release becomes an issue ("Tidarr X is
  available") with what changed. Nothing changes until you run the workflow by
  hand to prepare a pull request for review. See
  [vault/Upstream sync.md](vault/Upstream%20sync.md).

## Second brain (Obsidian)

`vault/` is an [Obsidian](https://obsidian.md) vault about Tidepool: how it
works, which upstream file became which Rust file, and why. A knowledge graph
of Tidepool, Tidarr and tiddl, built with
[Graphify](https://github.com/Graphify-Labs/graphify), is published as
`tidepool-vault.zip` on the
[vault-latest release](https://github.com/JoshuaSayo/tidepool/releases/tag/vault-latest).
Unzip it and open the folder in Obsidian, starting at `Home`. To build it
yourself: `pip install graphifyy` then `python scripts/build_vault.py`.

## Build from source

Requires Rust 1.85+ and, for the UI, Node 22 with pnpm.

```sh
cd ui && pnpm install && pnpm build && cd ..
cargo build --release      # target/release/tidepool(.exe)
cargo test
```

The UI in `ui/dist` is embedded in the binary.

## Credits and license

Tidepool is MIT licensed, see [LICENSE](LICENSE) and [NOTICE](NOTICE).

- [Tidarr](https://github.com/cstaelen/tidarr) by cstaelen (MIT): the web
  interface and the API Tidepool implements.
- [tiddl](https://github.com/oskvr37/tiddl) by oskvr37 (Apache-2.0): the
  downloader Tidepool's Rust code is ported from.

Tidepool is not affiliated with Tidarr, tiddl or TIDAL.

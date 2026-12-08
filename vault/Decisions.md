---
tags: [tidepool, decisions]
---
# Decisions

**One Rust binary instead of Docker.** The target is a Windows work laptop
where Docker is too heavy. Tidepool idles at a few MB of RAM and needs no
install: unzip and run.

**Reuse Tidarr's React UI, rebranded.** Rewriting the UI would take weeks and
drift from upstream. The UI is built in CI and embedded in the binary, so Node
is not needed on the laptop. The server speaks Tidarr's API, so the UI works
unchanged apart from branding.

**Port tiddl to Rust instead of shipping Python.** Shipping Python + tiddl on
Windows is fragile. The port keeps tiddl's `config.toml`, `auth.json` and file
name templates, so existing setups carry over.

**Extract FLAC from MP4 natively.** Hi-res Tidal streams are FLAC inside
fragmented MP4. Tidepool rebuilds a plain `.flac` itself (tested bit-exact
against ffmpeg), so ffmpeg is only needed for music videos.

**Mixes are read directly.** Tidarr turned a mix into a temporary Tidal
playlist; Tidepool reads mix items itself.

**Dolby Atmos filter "none" asks Tidal for stereo.** tiddl skipped tracks
that have an Atmos mix; Tidepool requests `immersiveaudio=false` and downloads
them in stereo.

**Rate limits pause, they don't fail.** tiddl gave up on a track when Tidal
answered HTTP 429, and Tidarr retried the whole item two minutes later.
Tidepool's Tidal client pauses every request together (Tidal's `Retry-After`,
else 10 s, 30 s, 1, 2, 3 min) and carries on; the item-level retry is only a
fallback after eight pauses on one request. Interrupted downloads resume, so
finished tracks are never fetched twice.

**Music videos as songs (`videos_filter = "audio"`).** A Tidepool-only value.
For each video in a playlist or mix, look for its song on the video's album,
then by searching "artist title" ([[song_match.rs]]): same artist, same title
once "(Official MV)"-style words are dropped, never an instrumental, sped-up or
remix unless the video is one. The song is downloaded like any other track;
without a match the video's AAC sound is copied to `.m4a` with ffmpeg. Songs
that would land on the same path are downloaded once.

**Songs Tidal no longer streams come from another release.** tiddl logs
"Can't stream" and skips tracks with `allowStreaming: false` (old copies that
playlists still point to). Tidepool searches for the same recording (ISRC),
else the same artist and title within 5 s, on a release Tidal streams, and
downloads that ([[song_match.rs]] `same_song`).

**Tidepool's look lives in `ui/src/tidepool/`.** The theme, logo, console,
queue progress line, download settings form and extras (paste a Tidal link,
desktop notifications) are Tidepool-only files. Tidarr's files get one-line
hooks (an import and a component), so the daily upstream UI merge rarely
conflicts. Tidarr's Umami analytics script was removed from `index.html`:
Tidepool sends nothing anywhere but Tidal.

**Phone sync is a read-only WebDAV share over Tailscale.** Josh plays music
with Poweramp (local files only) and Symfonium on an Android phone with an SD
card. WebDAV is the one protocol both FolderSync (copies files for Poweramp)
and Symfonium (media provider) speak, and it needs no Windows file sharing
setup. It runs on its own port (`PHONE_PORT`, 8485) bound to all addresses
but answers only Tailscale addresses (100.64.0.0/10, fd7a:115c:a1e0::/48) and
this computer, always with a password, and refuses every write method
([[webdav.rs]]). Tidepool learns device names from `tailscale status --json`
([[tailscale.rs]]). A file counts as "on the phone" once the phone fetched it
whole (range reads for tags don't count), or when it is older than the
"Mark as up to date" time, for songs copied by cable before ([[phone/mod.rs]]).

**Android runs the same engine as a child process.** The Android app
([android/README.md](../android/README.md)) packages the Rust binary as
`libtidepool.so` so Android extracts it somewhere executable, and a foreground
service starts it; the UI is the same web UI in a WebView. No JNI and no second
code path: desktop and phone share every line of the downloader. Because the
binary runs outside a Java VM, TLS roots on Android come from the system CA
folder instead of the platform verifier ([[android.rs]]). Songs go to
`Music/Tidepool` on the SD card (or phone) with "All files access", so any
player that reads Android's media library (Josh uses Resonada) sees them.

**Listen on 127.0.0.1 by default.** Safer on a work network. Use
`--host 0.0.0.0` (and `ADMIN_PASSWORD`) to reach it from a phone.

**Tokens never leave the server.** `/api/settings` returns the Tidal user id
and country only, not the access or refresh token (Tidarr sends them).

**Left out for now:** beets, ReplayGain, Lidarr, Plex/Jellyfin/Navidrome,
notifications, OIDC, download batches. See [[Port map]].

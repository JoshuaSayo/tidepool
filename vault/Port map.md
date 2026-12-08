---
tags: [tidepool, port]
---
# Port map

Where upstream code lives in Tidepool, for porting new upstream releases.
Status: ✅ ported, 🟡 partly, ⛔ not ported yet, ➖ not needed.

## Tidarr server (`api/`)
| Upstream | Tidepool | Status |
|---|---|---|
| [[routesauth.ts]], [[servicesauth.ts]], [[helpersauth.ts]] | [[security.rs]] | ✅ password + API key (OIDC ⛔) |
| [[routesconfig.ts]], [[servicesconfig.ts]], [[get_tiddl_config.ts]] | [[routes.rs]] `settings` | ✅ |
| [[tiddl.ts]] (`tidalToken`) | [[routes.rs]] `run_token`, [[auth.rs]] | ✅ native device login |
| [[processing.ts]], [[sse.ts]] | [[routes.rs]] | ✅ |
| [[processing-manager.ts]], [[queue-manager.ts]], [[jobs.ts]] | [[queue.rs]] | ✅ |
| [[download-handler.ts]], [[tiddl-error-patterns.ts]] | [[queue.rs]] `finish_download` | ✅ errors are typed, no log parsing |
| [[artist-discography.ts]], [[favorite-albums-to-queue.ts]] | [[queue.rs]] `expand` | ✅ |
| [[mix-to-playlist.ts]], [[favorite-tracks-to-playlist.ts]] | [[downloadmod.rs]] `do_mix`, `do_favorite_tracks` | ✅ no temp Tidal playlist |
| [[tidarr-post-processor.ts]] | [[queue.rs]] `post_process` | 🟡 move + scripts; beets, ReplayGain, Plex/Jellyfin/Navidrome scans, notifications ⛔ |
| [[custom-scripts.ts]] | [[scripts.rs]] | ✅ (+ `.ps1`, `.bat`, `.cmd` on Windows) |
| [[serviceshistory.ts]], [[routeshistory.ts]] | [[history.rs]] | ✅ |
| [[servicessync.ts]], [[routessync.ts]] | [[sync.rs]] | ✅ |
| [[routescustom-css.ts]], [[routestiddl-toml.ts]], [[routesapi-key.ts]] | [[routes.rs]] | ✅ |
| [[tidal.ts]] (proxy), [[refresh-token.ts]] | [[proxy.rs]], [[auth.rs]] | ✅ |
| [[routesplayback.ts]], [[servicesplayback.ts]], [[signature.ts]] | [[proxy.rs]] | ✅ |
| [[batch-queue.ts]] | ⛔ | download batches not ported |
| [[routeslidarr.ts]], [[indexer.ts]], [[downloader.ts]] | ⛔ | Lidarr integration |
| [[proxiesplex.ts]], [[proxiesjellyfin.ts]], [[proxiesnavidrome.ts]] | ⛔ | |
| [[gotify.ts]], [[ntfy.ts]], [[pushover.ts]], [[apprise-api.ts]] | ⛔ | notifications |
| [[beets.ts]], [[rsgain.ts]] | ➖ | heavy Python/C tools, left out on purpose |

## tiddl (`tiddl/`)
| Upstream | Tidepool | Status |
|---|---|---|
| [[authapi.py]], [[authclient.py]] | [[auth.rs]] | ✅ same `auth.json` |
| [[apiapi.py]], [[apiclient.py]], [[models__init__.py]] | [[tidalmod.rs]], [[models.rs]] | ✅ endpoints Tidepool needs |
| [[parse.py]] | [[stream.rs]] | ✅ |
| [[ffmpeg.py]] | [[flac.rs]] (native), [[downloadmod.rs]] (ffmpeg fallback, videos) | ✅ |
| [[format.py]], [[sanitize.py]] | [[template.rs]] | ✅ |
| [[track.py]], [[video.py]], [[cover.py]] | [[tags.rs]], [[downloadmod.rs]] | ✅ |
| [[m3u.py]] | [[downloadmod.rs]] `write_m3u` | ✅ |
| [[config.py]] | [[config.rs]] | ✅ same `config.toml` |
| [[cliutilsdownload.py]], [[downloader.py]] | [[downloadmod.rs]] | ✅ |
| [[search.py]], [[export.py]], [[fav.py]] (CLI commands) | ➖ | the web UI covers these |

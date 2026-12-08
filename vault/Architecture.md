---
tags: [tidepool, architecture]
---
# Architecture

One program (`tidepool.exe` on Windows) does what Tidarr's Docker image does
with Node, Python, tiddl, ffmpeg and beets.

```mermaid
flowchart LR
  B[Browser: React UI from Tidarr, rebranded] -- /api/* JSON + SSE --> S[axum server]
  B -- /proxy/tidal/* --> S
  S --> Q[Queue: one download slot + one post-processing slot]
  Q --> E[Download engine: tiddl port]
  E --> T[(Tidal API)]
  E --> F[.processing/<item>/]
  Q -- move + scripts --> L[(Music library)]
  S --> A[AuthStore: auth.json, token refresh]
  S --> Y[Sync list: cron re-queues playlists]
```

| Piece | File | Upstream equivalent |
|---|---|---|
| Entry point, startup | [[main.rs]] | `api/index.ts` |
| HTTP routes (Tidarr API) | [[routes.rs]], [[servermod.rs]] | `api/src/routes/*` |
| Password, API key, signed preview URLs | [[security.rs]] | `helpers/auth.ts`, `services/auth.ts`, `signature.ts` |
| Tidal proxy, preview playback | [[proxy.rs]] | `proxies/tidal.ts`, `routes/playback.ts` |
| Embedded web UI | [[assets.rs]] | Express static + `index.html` base rewrite |
| Queue, retries, rate limits, post-processing | [[queue.rs]] | `processing-manager.ts`, `queue-manager.ts`, `download-handler.ts`, `tidarr-post-processor.ts` |
| Download engine | [[downloadmod.rs]] | tiddl `cli/commands/download.py`, `cli/utils/download.py` |
| Manifests (BTS, DASH, HLS) | [[stream.rs]] | tiddl `core/utils/parse.py` |
| FLAC out of MP4, no ffmpeg | [[flac.rs]] | tiddl `core/utils/ffmpeg.py` (needed ffmpeg) |
| Tags and covers | [[tags.rs]] | tiddl `core/metadata/*` |
| File name templates | [[template.rs]] | tiddl `core/utils/format.py` |
| Tidal API client | [[tidalmod.rs]], [[models.rs]] | tiddl `core/api/*` |
| Tidal login (device flow) | [[auth.rs]] | tiddl `core/auth/*`, Tidarr `services/tiddl.ts` |
| tiddl `config.toml` | [[config.rs]] | tiddl `cli/config.py` |
| History | [[history.rs]] | `services/history.ts` |
| Watched playlists | [[sync.rs]] | `services/sync.ts` |
| Custom scripts | [[scripts.rs]] | `services/custom-scripts.ts` |
| Phone sync (Tidepool only) | [[phone/mod.rs]], [[webdav.rs]], [[tailscale.rs]] | (none) |
| Settings / `.env` | [[settings.rs]] | `services/config.ts` |
| Data folder layout | [[paths.rs]] | `/shared` volume |

## Data folder
`tidepool-data/` next to the exe (or `--data-dir`). Same layout as Tidarr's
`/shared`, so a Tidarr config folder can be reused: `.tiddl/config.toml`,
`.tiddl/auth.json`, `queue.json`, `history.json`, `sync_list.json`,
`custom.css`, `.env`, `custom-script.*`, `custom-post-script.*`.

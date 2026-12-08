---
tags: [tidepool, moc]
---
# Tidepool second brain

Start here. This vault describes **Tidepool**, a native Rust port of
[Tidarr](https://github.com/cstaelen/tidarr) (web app) and
[tiddl](https://github.com/oskvr37/tiddl) (downloader) that runs without Docker.

## Hand-written notes
- [[Architecture]]: how the pieces fit together
- [[Port map]]: which upstream file became which Tidepool file
- [[Upstream sync]]: how Tidepool follows new Tidarr and tiddl releases
- [[Decisions]]: why things are the way they are

## Generated graph (`graph/`)
Built by Graphify from Tidepool's Rust code and the pinned upstream code (see
`upstream.lock`). It is not stored in git: run `python scripts/build_vault.py`
(needs `pip install graphifyy`), or download `tidepool-vault.zip` from the
**vault-latest** release on GitHub and unzip it into this folder.

- [[GRAPH_REPORT]]: hubs and clusters across the three code bases
- Open `graph/graph.canvas` for the visual map
- Every module, type and function has a note, e.g. [[Queue]], [[Engine]],
  [[AuthStore]], [[queue-manager.ts]], [[downloader.py]]

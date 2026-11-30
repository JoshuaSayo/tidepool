---
tags: [tidepool, process]
---
# Upstream sync

Tidepool follows Tidarr and tiddl automatically. `upstream.lock` records the
upstream versions it is based on.

Every day `.github/workflows/upstream.yml` runs `scripts/upstream_watch.py`:

1. **New Tidarr release with UI changes** → the changes are merged into `ui/`
   with a three-way merge (Tidarr before → Tidarr after, on top of Tidepool's
   rebranded copy). Conflicts keep Tidepool's version and are listed. A pull
   request is opened; CI builds it. Merge it to ship the new UI.
2. **New Tidarr release with server changes** → an issue "Port Tidarr X
   server changes" with release notes, diff link and changed files. Use
   [[Port map]] to find the Rust code to change.
3. **New tiddl release** → an issue "Port tiddl X changes", same idea.
4. Optional: with the repository variable `ENABLE_CLAUDE_PORTING=true` and an
   `ANTHROPIC_API_KEY` secret, Claude reads each new issue and opens a draft PR
   with the port. You still review and merge.

When a pull request is merged into `main` with a new version number in
`Cargo.toml`, the release workflow builds Windows, macOS and Linux binaries.
The app shows "update available" when a newer release exists.

After porting server or tiddl changes by hand, update `api_commit` /
`tiddl.commit` in `upstream.lock` so the watcher knows.

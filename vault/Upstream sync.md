---
tags: [tidepool, process]
---
# Upstream sync

Tidepool watches Tidarr and tiddl, but never takes their changes on its own:
you look first, then decide. `upstream.lock` records the upstream versions it
is based on.

Every day `.github/workflows/upstream.yml` runs `scripts/upstream_watch.py`,
which only **notifies**:

- **New Tidarr release** → an issue "Tidarr X is available" with the release
  notes, the diff link and the files that changed in the web UI and the
  server. Nothing in the repository changes.
- **New tiddl release** → an issue "tiddl X is available", same idea.

GitHub emails you about new issues in your repository. Close one to skip that
release.

When you want a release, run the workflow by hand (Actions → Upstream sync →
Run workflow):

1. **prepare** ticked → Tidarr's UI changes are merged into `ui/` with a
   three-way merge (Tidarr before → Tidarr after, on top of Tidepool's copy).
   Conflicts keep Tidepool's version and are listed. A pull request is opened
   and CI builds it; nothing reaches `main` until you merge it. Server and
   tiddl changes get "Port ..." issues as the to-do. Use [[Port map]] to find
   the Rust code to change.
2. **port_issue** set to an issue number → Claude reads that issue and opens a
   draft PR with the port (needs the repository variable
   `ENABLE_CLAUDE_PORTING=true` and an `ANTHROPIC_API_KEY` secret). You still
   review and merge. Or ask Claude in the Tidepool project.

Tidepool's own look lives in `ui/src/tidepool/`, with only small hooks in
Tidarr's files, so prepared UI merges rarely conflict.

When a pull request is merged into `main` with a new version number in
`Cargo.toml`, the release workflow builds Windows, macOS and Linux binaries.
The app only shows "update available" when a newer release exists; it never
updates itself. Download the new version when you're ready.

After porting server or tiddl changes by hand, update `api_commit` /
`tiddl.commit` in `upstream.lock` so the watcher knows.

#!/usr/bin/env python3
"""Keep an eye on upstream Tidarr and tiddl for Tidepool.

Run daily by .github/workflows/upstream.yml (standard library only).

By default it only *notifies*: when Tidarr or tiddl publish a release that
Tidepool doesn't have yet, it opens one issue per release ("Tidarr X is
available") with the release notes, the diff link and the files that changed
in the web UI and the server. Nothing in the repository changes.

With --prepare (run by hand from the Actions tab once you've looked):

* Tidarr web UI (`app/`): the changes are merged into `ui/` with a three-way
  merge (upstream before -> upstream after, applied on top of our rebranded
  copy). Real conflicts keep our version and are listed. The workflow then
  opens a pull request for review; nothing reaches `main` until it's merged.
* Tidarr server (`api/`) and tiddl: ported to Rust by hand (or by Claude when
  asked), so a "Port ..." issue is opened as the to-do.

Outputs (for GitHub Actions, via $GITHUB_OUTPUT): ui_changed, ui_version,
backend_issues (JSON list of issue numbers). A PR body is written to
.cache/upstream/ui-pr.md.
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CACHE = ROOT / ".cache" / "upstream"
LOCK = ROOT / "upstream.lock"
UI = ROOT / "ui"
LABEL = "upstream-sync"
# Ours, never taken from upstream (Tidepool's lockfile, build output).
UI_SKIP = {"pnpm-lock.yaml", "node_modules", "dist", "build"}


def log(msg: str) -> None:
    print(msg, flush=True)


def run(*args: str, cwd: Path | None = None, check: bool = True) -> subprocess.CompletedProcess:
    return subprocess.run(args, cwd=cwd, check=check, capture_output=True, text=True)


def api(path: str, method: str = "GET", body: dict | None = None):
    url = path if path.startswith("http") else f"https://api.github.com{path}"
    req = urllib.request.Request(url, method=method)
    req.add_header("Accept", "application/vnd.github+json")
    req.add_header("User-Agent", "tidepool-upstream-watch")
    token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN")
    if token:
        req.add_header("Authorization", f"Bearer {token}")
    data = None
    if body is not None:
        data = json.dumps(body).encode()
        req.add_header("Content-Type", "application/json")
    try:
        with urllib.request.urlopen(req, data=data, timeout=60) as res:
            text = res.read().decode()
            return json.loads(text) if text else None
    except urllib.error.HTTPError as e:
        if e.code == 404:
            return None
        raise


def latest_release(repo: str) -> dict | None:
    try:
        return _latest_release(repo)
    except (urllib.error.URLError, OSError) as e:
        log(f"::warning::could not query {repo} releases: {e}")
        return None


def _latest_release(repo: str) -> dict | None:
    rel = api(f"/repos/{repo}/releases/latest")
    if rel:
        return {"tag": rel["tag_name"], "notes": rel.get("body") or "", "url": rel["html_url"]}
    tags = api(f"/repos/{repo}/tags?per_page=1") or []
    if tags:
        t = tags[0]["name"]
        return {"tag": t, "notes": "", "url": f"https://github.com/{repo}/releases/tag/{t}"}
    return None


def clone(repo: str, name: str) -> Path:
    dest = CACHE / name
    if not (dest / ".git").exists():
        CACHE.mkdir(parents=True, exist_ok=True)
        run("git", "clone", "--quiet", "--filter=blob:none", f"https://github.com/{repo}.git", str(dest))
    else:
        run("git", "fetch", "--quiet", "--tags", "--force", "origin", cwd=dest)
    return dest


def rev(repo_dir: Path, ref: str) -> str:
    return run("git", "rev-parse", f"{ref}^{{commit}}", cwd=repo_dir).stdout.strip()


def is_newer(repo_dir: Path, old: str, new: str) -> bool:
    if old == new:
        return False
    return run("git", "merge-base", "--is-ancestor", old, new, cwd=repo_dir, check=False).returncode == 0


def changed(repo_dir: Path, old: str, new: str, prefix: str) -> list[tuple[str, str]]:
    out = run("git", "diff", "--name-status", "--no-renames", old, new, "--", prefix, cwd=repo_dir).stdout
    rows = []
    for line in out.splitlines():
        status, path = line.split("\t", 1)
        rows.append((status, path))
    return rows


def show(repo_dir: Path, ref: str, path: str) -> bytes | None:
    r = subprocess.run(["git", "show", f"{ref}:{path}"], cwd=repo_dir, capture_output=True)
    return r.stdout if r.returncode == 0 else None


def is_text(b: bytes) -> bool:
    return b"\0" not in b[:8000]


def merge_ui(repo_dir: Path, old: str, new: str) -> dict:
    """Three-way merge of upstream `app/` changes into `ui/`."""
    result = {"taken": [], "merged": [], "conflicts": [], "deleted": [], "kept": []}
    tmp = CACHE / "merge"
    tmp.mkdir(parents=True, exist_ok=True)
    for status, path in changed(repo_dir, old, new, "app/"):
        rel = path[len("app/"):]
        if rel.split("/")[0] in UI_SKIP:
            continue
        ours_path = UI / rel
        base = show(repo_dir, old, path)
        theirs = show(repo_dir, new, path)
        ours = ours_path.read_bytes() if ours_path.exists() else None
        if theirs is None:  # deleted upstream
            if ours is not None and ours == base:
                ours_path.unlink()
                result["deleted"].append(rel)
            elif ours is not None:
                result["kept"].append(f"{rel} (deleted upstream, customised here)")
            continue
        if ours is None or ours == base:
            ours_path.parent.mkdir(parents=True, exist_ok=True)
            ours_path.write_bytes(theirs)
            result["taken"].append(rel)
            continue
        if ours == theirs:
            continue
        if base is None or not (is_text(base) and is_text(ours) and is_text(theirs)):
            result["conflicts"].append(f"{rel} (binary or added on both sides; kept ours)")
            continue
        (tmp / "base").write_bytes(base)
        (tmp / "theirs").write_bytes(theirs)
        (tmp / "ours").write_bytes(ours)
        r = subprocess.run(
            ["git", "merge-file", "-p", "-L", "tidepool", "-L", "upstream-old", "-L", "upstream-new", "ours", "base", "theirs"],
            cwd=tmp,
            capture_output=True,
        )
        if r.returncode == 0:
            ours_path.write_bytes(r.stdout)
            result["merged"].append(rel)
        else:
            result["conflicts"].append(rel)
    return result


def ensure_issue(title: str, body: str) -> int | None:
    repo = os.environ.get("GITHUB_REPOSITORY")
    if not repo:
        log(f"[dry] would open issue: {title}\n{body[:1500]}\n[dry] ---")
        return None
    issues = api(f"/repos/{repo}/issues?state=all&labels={LABEL}&per_page=100") or []
    for i in issues:
        if i["title"] == title:
            log(f"Issue already exists: #{i['number']} {title}")
            return None
    created = api(f"/repos/{repo}/issues", "POST", {"title": title, "body": body, "labels": [LABEL]})
    log(f"Opened issue #{created['number']}: {title}")
    return created["number"]


def file_list(rows: list[tuple[str, str]], limit: int = 60) -> str:
    names = {"A": "added", "M": "modified", "D": "deleted"}
    lines = [f"- `{p}` ({names.get(s[0], s)})" for s, p in rows[:limit]]
    if len(rows) > limit:
        lines.append(f"- … and {len(rows) - limit} more")
    return "\n".join(lines)


def set_output(key: str, value: str) -> None:
    out = os.environ.get("GITHUB_OUTPUT")
    if out:
        with open(out, "a", encoding="utf-8") as f:
            f.write(f"{key}={value}\n")
    log(f"output {key}={value}")


HOW_TO = """### Bring it in (only when you're ready)
- **Web UI:** Actions → *Upstream sync* → *Run workflow* with **prepare** ticked. It opens a pull request with
  Tidarr's UI changes merged into Tidepool's; review it, and nothing reaches `main` until you merge it.
- **Server / downloader:** these are ported to Rust by hand. Ask Claude in the Tidepool project, or run the
  workflow with **port_issue** set to an issue number (needs `ENABLE_CLAUDE_PORTING`). It opens a draft PR.
- **Not interested?** Close this issue. You won't be asked about this release again."""


def notify(lock: dict, ref: str | None) -> None:
    """Open one "X is available" issue per new upstream release; change nothing."""
    t = lock["tidarr"]
    rel = {"tag": ref, "notes": "", "url": f"https://github.com/{t['repo']}/tree/{ref}"} if ref else latest_release(t["repo"])
    if rel:
        repo_dir = clone(t["repo"], "tidarr")
        new = rev(repo_dir, rel["tag"])
        log(f"Tidarr latest: {rel['tag']} ({new[:7]})")
        ui = changed(repo_dir, t["ui_commit"], new, "app/") if is_newer(repo_dir, t["ui_commit"], new) else []
        srv = changed(repo_dir, t["api_commit"], new, "api/") if is_newer(repo_dir, t["api_commit"], new) else []
        if ui or srv:
            base = t["ui_commit"] if ui else t["api_commit"]
            body = "\n".join(
                [
                    f"Tidarr **{rel['tag']}** is out (Tidepool is based on {t.get('ui_version') or t['ui_commit'][:7]}). "
                    "Nothing in Tidepool has changed: look it over first.",
                    "",
                    f"- Release notes: {rel['url']}",
                    f"- What changed: https://github.com/{t['repo']}/compare/{base[:12]}...{rel['tag']}",
                    "",
                    f"### Web UI (`app/`): {len(ui)} file(s)",
                    file_list(ui, 40) or "_no changes_",
                    "",
                    f"### Server (`api/`): {len(srv)} file(s)",
                    file_list(srv, 40) or "_no changes_",
                    "",
                    HOW_TO,
                    "",
                    "### Release notes",
                    rel["notes"][:6000] or "_none_",
                ]
            )
            ensure_issue(f"Tidarr {rel['tag']} is available", body)
        else:
            log("Tidarr: nothing new")

    d = lock["tiddl"]
    rel = latest_release(d["repo"])
    if rel and rel["tag"] != d["version"]:
        repo_dir = clone(d["repo"], "tiddl")
        new = rev(repo_dir, rel["tag"])
        if is_newer(repo_dir, d["commit"], new):
            rows = changed(repo_dir, d["commit"], new, "tiddl/")
            body = "\n".join(
                [
                    f"tiddl **{rel['tag']}** is out (Tidepool's downloader is ported from {d['version']}). "
                    "Nothing in Tidepool has changed: look it over first.",
                    "",
                    f"- Release notes: {rel['url']}",
                    f"- What changed: https://github.com/{d['repo']}/compare/{d['version']}...{rel['tag']}",
                    "",
                    f"### Downloader (`tiddl/`): {len(rows)} file(s)",
                    file_list(rows, 40) or "_no changes_",
                    "",
                    HOW_TO,
                    "",
                    "### Release notes",
                    rel["notes"][:6000] or "_none_",
                ]
            )
            ensure_issue(f"tiddl {rel['tag']} is available", body)
    else:
        log("tiddl: nothing new")


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--ref", help="Tidarr ref to look at instead of the latest release (e.g. main)")
    ap.add_argument("--prepare", action="store_true", help="merge Tidarr's UI into ui/ and open port issues (default: only notify)")
    args = ap.parse_args()

    lock = json.loads(LOCK.read_text(encoding="utf-8"))
    if not args.prepare:
        notify(lock, args.ref)
        set_output("ui_changed", "false")
        set_output("ui_version", lock["tidarr"]["ui_version"])
        set_output("backend_issues", "[]")
        return 0

    backend_issues: list[int] = []
    ui_changed = False

    # ---- Tidarr ------------------------------------------------------
    t = lock["tidarr"]
    if args.ref:
        rel = {"tag": args.ref, "notes": "", "url": f"https://github.com/{t['repo']}/tree/{args.ref}"}
    else:
        rel = latest_release(t["repo"])
    if rel:
        repo_dir = clone(t["repo"], "tidarr")
        new = rev(repo_dir, rel["tag"])
        compare = f"https://github.com/{t['repo']}/compare/{{old}}...{rel['tag']}"
        log(f"Tidarr latest: {rel['tag']} ({new[:7]})")

        if is_newer(repo_dir, t["ui_commit"], new):
            rows = changed(repo_dir, t["ui_commit"], new, "app/")
            if rows:
                res = merge_ui(repo_dir, t["ui_commit"], new)
                ui_changed = True
                old = t["ui_commit"]
                t["ui_commit"], t["ui_version"] = new, rel["tag"]
                parts = [
                    f"Syncs the web UI with Tidarr **{rel['tag']}** ([release notes]({rel['url']}), "
                    f"[diff]({compare.format(old=old[:12])})).",
                    "",
                    f"Upstream changed {len(rows)} file(s) under `app/`:",
                    f"- taken as-is: {len(res['taken'])}",
                    f"- merged with Tidepool changes: {len(res['merged'])}",
                    f"- deleted: {len(res['deleted'])}",
                ]
                if res["conflicts"] or res["kept"]:
                    parts += ["", "### ⚠️ Needs a look (Tidepool's version was kept)"]
                    parts += [f"- `{c}`" for c in res["conflicts"] + res["kept"]]
                if res["merged"]:
                    parts += ["", "### Merged files"] + [f"- `{m}`" for m in res["merged"]]
                parts += ["", "Check that the UI still builds (CI) and that no new \"Tidarr\" branding slipped in."]
                (CACHE / "ui-pr.md").write_text("\n".join(parts), encoding="utf-8")
            else:
                t["ui_commit"], t["ui_version"] = new, rel["tag"]
                ui_changed = True
                (CACHE / "ui-pr.md").write_text(f"Tidarr {rel['tag']} has no UI changes; bumps upstream.lock.", encoding="utf-8")

        if is_newer(repo_dir, t["api_commit"], new):
            rows = changed(repo_dir, t["api_commit"], new, "api/")
            if rows:
                body = "\n".join(
                    [
                        f"Tidarr **{rel['tag']}** changed its server. Port what matters to Tidepool's Rust backend, "
                        "then set `tidarr.api_commit` in `upstream.lock` to "
                        f"`{new}`.",
                        "",
                        f"- Release notes: {rel['url']}",
                        f"- Diff: {compare.format(old=t['api_commit'][:12])}",
                        "- Where things live: see `vault/Port map.md`",
                        "",
                        "### Changed files",
                        file_list(rows),
                        "",
                        "### Release notes",
                        rel["notes"][:6000] or "_none_",
                    ]
                )
                n = ensure_issue(f"Port Tidarr {rel['tag']} server changes", body)
                if n:
                    backend_issues.append(n)

    # ---- tiddl ---------------------------------------------------------
    d = lock["tiddl"]
    rel = latest_release(d["repo"])
    if rel and rel["tag"] != d["version"]:
        repo_dir = clone(d["repo"], "tiddl")
        new = rev(repo_dir, rel["tag"])
        if is_newer(repo_dir, d["commit"], new):
            rows = changed(repo_dir, d["commit"], new, "tiddl/")
            body = "\n".join(
                [
                    f"tiddl **{rel['tag']}** is out. Port relevant downloader changes to `src/download/` / `src/tidal/`, "
                    f"then set `tiddl` in `upstream.lock` to version `{rel['tag']}`, commit `{new}`.",
                    "",
                    f"- Release notes: {rel['url']}",
                    f"- Diff: https://github.com/{d['repo']}/compare/{d['version']}...{rel['tag']}",
                    "- Where things live: see `vault/Port map.md`",
                    "",
                    "### Changed files",
                    file_list(rows) or "_none under tiddl/_",
                    "",
                    "### Release notes",
                    rel["notes"][:6000] or "_none_",
                ]
            )
            n = ensure_issue(f"Port tiddl {rel['tag']} changes", body)
            if n:
                backend_issues.append(n)

    if ui_changed:
        LOCK.write_text(json.dumps(lock, indent=2) + "\n", encoding="utf-8")
    set_output("ui_changed", "true" if ui_changed else "false")
    set_output("ui_version", lock["tidarr"]["ui_version"])
    set_output("backend_issues", json.dumps(backend_issues))
    return 0


if __name__ == "__main__":
    sys.exit(main())

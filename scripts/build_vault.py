#!/usr/bin/env python3
"""Build the generated part of the Obsidian vault with Graphify.

    pip install graphifyy
    python scripts/build_vault.py            # code graph only, no API key needed
    python scripts/build_vault.py --semantic # also read docs and name clusters (needs an LLM key, e.g. ANTHROPIC_API_KEY)

It maps three code bases into one knowledge graph: Tidepool itself, and the
upstream Tidarr server and tiddl versions pinned in `upstream.lock`. The result
goes to `vault/graph/` (one note per module, function and type, plus a canvas
and GRAPH_REPORT.md). The hand-written notes in `vault/` link into it.
Open the `vault/` folder in Obsidian.
"""

from __future__ import annotations

import argparse
import json
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
WORK = ROOT / ".cache" / "vault"
OUT = ROOT / "vault" / "graph"


def sh(*args: str, cwd: Path | None = None) -> None:
    print("$", " ".join(args), flush=True)
    subprocess.run(args, cwd=cwd, check=True)


def checkout(repo: str, commit: str, name: str) -> Path:
    dest = ROOT / ".cache" / "upstream" / name
    if not (dest / ".git").exists():
        dest.parent.mkdir(parents=True, exist_ok=True)
        sh("git", "clone", "--quiet", "--filter=blob:none", f"https://github.com/{repo}.git", str(dest))
    sh("git", "fetch", "--quiet", "origin", commit, cwd=dest)
    sh("git", "checkout", "--quiet", "--force", commit, cwd=dest)
    return dest


def stage(src: Path, dest: Path, parts: list[str]) -> None:
    if dest.exists():
        shutil.rmtree(dest)
    dest.mkdir(parents=True)
    for p in parts:
        s = src / p
        if s.is_dir():
            shutil.copytree(s, dest / p, ignore=shutil.ignore_patterns("node_modules", "__pycache__", "*.test.*"))
        elif s.exists():
            (dest / p).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(s, dest / p)


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--semantic", action="store_true", help="LLM extraction and cluster names (needs an API key)")
    args = ap.parse_args()
    if not shutil.which("graphify"):
        print("graphify is not installed: pip install graphifyy", file=sys.stderr)
        return 1

    lock = json.loads((ROOT / "upstream.lock").read_text(encoding="utf-8"))
    tidarr = checkout(lock["tidarr"]["repo"], lock["tidarr"]["api_commit"], "tidarr")
    tiddl = checkout(lock["tiddl"]["repo"], lock["tiddl"]["commit"], "tiddl")

    sources = {
        "tidepool": (ROOT, ["src", "Cargo.toml", "README.md"] + (["vault/Port map.md"] if args.semantic else [])),
        "tidarr": (tidarr, ["api/src", "api/index.ts", "api/constants.ts"] + (["docs", "README.md"] if args.semantic else [])),
        "tiddl": (tiddl, ["tiddl"] + (["docs", "README.md"] if args.semantic else [])),
    }
    graphs = []
    for name, (src, parts) in sources.items():
        dest = WORK / name
        stage(src, dest, parts)
        cmd = ["graphify", "extract", str(dest), "--no-cluster"]
        if not args.semantic:
            cmd.append("--code-only")
        sh(*cmd)
        graphs.append(str(dest / "graphify-out" / "graph.json"))

    merged = WORK / "merged"
    merged.mkdir(parents=True, exist_ok=True)
    sh("graphify", "merge-graphs", *graphs, "--out", str(merged / "graph.json"))
    cluster = ["graphify", "cluster-only", str(merged), "--graph", str(merged / "graph.json"), "--no-viz"]
    if not args.semantic:
        cluster.append("--no-label")
    sh(*cluster)

    if OUT.exists():
        shutil.rmtree(OUT)
    sh("graphify", "export", "obsidian", "--graph", str(merged / "graph.json"), "--dir", str(OUT))
    report = merged / "graphify-out" / "GRAPH_REPORT.md"
    if report.exists():
        shutil.copy2(report, OUT / "GRAPH_REPORT.md")
    print(f"\nVault graph written to {OUT}. Open {OUT.parent} in Obsidian.")
    return 0


if __name__ == "__main__":
    sys.exit(main())

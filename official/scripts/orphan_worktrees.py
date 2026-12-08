import argparse
import json
import shutil
import sqlite3
import subprocess
import sys
import time
from pathlib import Path

WORKTREES = ".worktrees"


def fail(message):
    sys.exit(f"orphan_worktrees.py: {message}")


def active_rows(data_dir):
    db = data_dir / "desk.db"
    if not db.is_file():
        fail(f"{db} does not exist; pass the Desk's --data-dir")
    conn = sqlite3.connect(f"{db.resolve().as_uri()}?mode=ro", uri=True)
    taken_at = int(time.time() * 1000)
    rows = conn.execute("SELECT client, path FROM worktrees WHERE state = 'active' ORDER BY client, path").fetchall()
    conn.close()
    return {"taken_at": taken_at, "active": [{"client": client, "path": path} for client, path in rows]}


def list_active(args):
    listing = active_rows(args.data_dir)
    text = json.dumps(listing, ensure_ascii=False, indent=2)
    if args.out:
        args.out.write_text(text + "\n", encoding="utf-8")
        print(f"wrote {len(listing['active'])} active worktrees to {args.out}")
    else:
        print(text)


def created_ms(path):
    marker = path / ".git"
    return int((marker if marker.exists() else path).stat().st_mtime * 1000)


def candidates(projects_dir):
    root = projects_dir / WORKTREES
    if not root.is_dir():
        return []
    return sorted(project for group in root.iterdir() if group.is_dir() for project in group.iterdir() if project.is_dir())


def delete(projects_dir, path):
    repo = projects_dir / path.name
    shutil.rmtree(path)
    if not any(path.parent.iterdir()):
        path.parent.rmdir()
    if (repo / ".git").exists():
        subprocess.run(["git", "-C", str(repo), "worktree", "prune"], check=True)
        return f"deleted; pruned {repo}'s worktree records; branch ail/{path.parent.name} kept"
    return f"deleted; {repo} is not a checkout, nothing to prune"


def scan(args):
    if not args.projects_dir.is_dir():
        fail(f"{args.projects_dir} is not a directory")
    listing = active_rows(args.data_dir) if args.data_dir else json.loads(args.active.read_text(encoding="utf-8"))
    owned = {row["path"] for row in listing["active"] if row["client"] == args.client}
    orphans, recent = [], []
    for path in candidates(args.projects_dir):
        relative = path.relative_to(args.projects_dir).as_posix()
        if relative in owned:
            continue
        (recent if created_ms(path) >= listing["taken_at"] else orphans).append(path)
    for path in recent:
        print(f"skip   {path}: created after the active list was taken")
    for path in orphans:
        print(f"orphan {path}" + (f": {delete(args.projects_dir, path)}" if args.delete else ""))
    action = "deleted" if args.delete else "found (list only; pass --delete to remove)"
    print(f"{len(orphans)} orphan worktrees {action}; {len(owned)} active worktrees on client {args.client}")


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stderr.reconfigure(encoding="utf-8")
    parser = argparse.ArgumentParser(
        description="Orphan worktrees: directories under <projects-dir>/.worktrees/<name>/<project> with no active worktree in the Desk."
    )
    commands = parser.add_subparsers(dest="command", required=True)
    listing = commands.add_parser("list-active", help="on the Desk machine: print the active worktrees from desk.db (read-only)")
    listing.add_argument("--data-dir", required=True, type=Path, help="the Desk's data directory")
    listing.add_argument("--out", type=Path, help="write the list to this file instead of printing it")
    listing.set_defaults(run=list_active)
    finder = commands.add_parser("scan", help="on a Client machine: compare its projects directory with the active list")
    finder.add_argument("--projects-dir", required=True, type=Path, help="the Client's --projects-dir")
    finder.add_argument("--client", required=True, help="the Client's name in the Desk")
    source = finder.add_mutually_exclusive_group(required=True)
    source.add_argument("--data-dir", type=Path, help="the Desk's data directory, when the Desk runs on this machine")
    source.add_argument("--active", type=Path, help="a file written by list-active on the Desk machine")
    finder.add_argument("--delete", action="store_true", help="delete the orphans (default: only list them)")
    finder.set_defaults(run=scan)
    args = parser.parse_args()
    args.run(args)


if __name__ == "__main__":
    main()

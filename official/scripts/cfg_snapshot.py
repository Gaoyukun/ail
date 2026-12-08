import argparse
import json
import sqlite3
import sys
import time
from contextlib import contextmanager
from pathlib import Path

MARKER = "ail-data.json"
LOCK = "desk.lock"
CFG = "cfg.db"


def fail(message):
    sys.exit(f"cfg_snapshot.py: {message}")


def desk_dir(path):
    marker = path / MARKER
    if not marker.is_file():
        fail(f"{path} has no {MARKER}; pass the Desk's --data-dir")
    kind = json.loads(marker.read_text(encoding="utf-8"))["kind"]
    if kind != "desk":
        fail(f"{marker} records kind {kind!r}, not desk")
    if not (path / CFG).is_file():
        fail(f"{path / CFG} does not exist")
    return path


def readonly(path):
    return sqlite3.connect(f"{path.resolve().as_uri()}?mode=ro", uri=True)


def describe(conn):
    version = conn.execute("PRAGMA user_version").fetchone()[0]
    schema = conn.execute("SELECT type, name, sql FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' ORDER BY type, name").fetchall()
    return version, schema


@contextmanager
def stopped(data_dir):
    path = data_dir / LOCK
    if not path.is_file():
        fail(f"{path} does not exist; start and stop the Desk once before importing")
    with open(path, "r+b") as handle:
        try:
            if sys.platform == "win32":
                import msvcrt

                msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)
            else:
                import fcntl

                fcntl.flock(handle.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
        except OSError:
            fail(f"the Desk holds {path}; stop it before importing")
        try:
            yield
        finally:
            if sys.platform == "win32":
                handle.seek(0)
                msvcrt.locking(handle.fileno(), msvcrt.LK_UNLCK, 1)
            else:
                fcntl.flock(handle.fileno(), fcntl.LOCK_UN)


def copy(source, target):
    src = readonly(source)
    dst = sqlite3.connect(target)
    src.backup(dst)
    dst.execute("PRAGMA journal_mode=DELETE")
    src.close()
    dst.close()


def export(args):
    data_dir = desk_dir(args.data_dir)
    if args.out.exists():
        fail(f"{args.out} already exists; pick a new file")
    copy(data_dir / CFG, args.out)
    snap = readonly(args.out)
    version, schema = describe(snap)
    snap.close()
    print(f"exported {data_dir / CFG} (user_version {version}, {len(schema)} schema objects) to {args.out}")


def check_snapshot(snapshot, current):
    snap = readonly(snapshot)
    integrity = snap.execute("PRAGMA integrity_check").fetchall()
    found = describe(snap)
    snap.close()
    if integrity != [("ok",)]:
        fail(f"{snapshot} fails integrity_check: {integrity[:5]}")
    live = readonly(current)
    expected = describe(live)
    live.close()
    if found[0] != expected[0]:
        fail(f"{snapshot} has user_version {found[0]} but {current} has {expected[0]}; import a snapshot of the same version")
    if found[1] != expected[1]:
        missing = sorted({row[1] for row in expected[1]} ^ {row[1] for row in found[1]})
        fail(f"{snapshot} has a different schema from {current}; objects that differ by name: {missing or 'none, the SQL differs'}")


def restore(args):
    data_dir = desk_dir(args.data_dir)
    if not args.source.is_file():
        fail(f"{args.source} does not exist")
    current = data_dir / CFG
    with stopped(data_dir):
        check_snapshot(args.source, current)
        backups = data_dir / "backups"
        backups.mkdir(exist_ok=True)
        saved = backups / f"{CFG}.import.{int(time.time() * 1000)}.bak"
        copy(current, saved)
        copy(args.source, current)
    print(f"imported {args.source} into {current}; the previous cfg.db is saved as {saved}")


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stderr.reconfigure(encoding="utf-8")
    parser = argparse.ArgumentParser(description="Snapshot a Desk's cfg.db (bindings, capacities, envelopes, desk state).")
    commands = parser.add_subparsers(dest="command", required=True)
    out = commands.add_parser("export", help="copy cfg.db with SQLite's online backup; the Desk may keep running")
    out.add_argument("--data-dir", required=True, type=Path, help="the Desk's data directory")
    out.add_argument("--out", required=True, type=Path, help="the snapshot file to write; it must not exist yet")
    out.set_defaults(run=export)
    into = commands.add_parser("import", help="replace cfg.db with a snapshot; the Desk must be stopped")
    into.add_argument("--data-dir", required=True, type=Path, help="the Desk's data directory")
    into.add_argument("--from", dest="source", required=True, type=Path, help="a snapshot written by export")
    into.set_defaults(run=restore)
    args = parser.parse_args()
    args.run(args)


if __name__ == "__main__":
    main()

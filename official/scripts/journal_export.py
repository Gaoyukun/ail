import argparse
import json
import sys
import urllib.error
import urllib.parse
import urllib.request
from datetime import datetime, timezone
from pathlib import Path

PAGE = 200
LINKS = ("goal_id", "project", "workflow_id", "session_id", "client")


def fail(message):
    sys.exit(f"journal_export.py: {message}")


def millis(text):
    try:
        moment = datetime.fromisoformat(text)
    except ValueError:
        fail(f"{text!r} is not an ISO 8601 date or time, such as 2026-12-01 or 2026-12-01T08:00:00+08:00")
    if moment.tzinfo is None:
        moment = moment.replace(tzinfo=timezone.utc)
    return int(moment.timestamp() * 1000)


def fetch(desk, params):
    url = f"{desk.rstrip('/')}/api/journal?{urllib.parse.urlencode(params)}"
    try:
        with urllib.request.urlopen(url, timeout=30) as response:
            return json.load(response)
    except urllib.error.HTTPError as error:
        fail(f"GET {url} answered {error.code}: {error.read().decode('utf-8', 'replace')}")
    except urllib.error.URLError as error:
        fail(f"GET {url} failed: {error.reason}")


def entries(desk, filters):
    after = 0
    while True:
        page = fetch(desk, {**filters, "after_seq": after, "limit": PAGE})
        items = page["items"]
        yield from items
        if not page["has_more"]:
            return
        after = items[-1]["seq"]


def when(at):
    return datetime.fromtimestamp(at / 1000, tz=timezone.utc).strftime("%Y-%m-%d %H:%M:%S UTC")


def section(entry):
    lines = [f"## {when(entry['at'])} · {entry['kind']}", "", entry["summary"], ""]
    links = [f"{key.removesuffix('_id')}: `{entry[key]}`" for key in LINKS if entry.get(key)]
    lines.append(" · ".join([f"seq: {entry['seq']}", *links]))
    if entry.get("detail") is not None:
        lines += ["", "```json", json.dumps(entry["detail"], ensure_ascii=False, indent=2), "```"]
    return "\n".join(lines) + "\n"


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stderr.reconfigure(encoding="utf-8")
    parser = argparse.ArgumentParser(description="Export a Desk's Journal to Markdown (read-only, paged GET /api/journal).")
    parser.add_argument("--desk", required=True, help="the Desk's control or readonly address, such as http://127.0.0.1:8040")
    parser.add_argument("--out", required=True, type=Path, help="the Markdown file to write; it must not exist yet")
    parser.add_argument("--since", help="keep entries at or after this ISO 8601 date or time (UTC unless it has an offset)")
    parser.add_argument("--until", help="keep entries before this ISO 8601 date or time")
    parser.add_argument("--project", help="keep entries of one project")
    parser.add_argument("--goal", help="keep entries of one Goal")
    args = parser.parse_args()
    if args.out.exists():
        fail(f"{args.out} already exists; pick a new file")
    filters = {}
    if args.since:
        filters["since"] = millis(args.since)
    if args.until:
        filters["until"] = millis(args.until)
    if args.project:
        filters["project"] = args.project
    if args.goal:
        filters["goal_id"] = args.goal
    sections = [section(entry) for entry in entries(args.desk, filters)]
    exported = datetime.now(timezone.utc).strftime("%Y-%m-%d %H:%M:%S UTC")
    head = f"# Journal\n\nExported from {args.desk} at {exported}: {len(sections)} entries.\n"
    args.out.write_text("\n".join([head, *sections]), encoding="utf-8", newline="\n")
    print(f"wrote {len(sections)} entries to {args.out}")


if __name__ == "__main__":
    main()

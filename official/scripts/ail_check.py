import argparse
import re
import sys
from pathlib import Path

TASK_ID = re.compile(r"^[0-9]{6}-[a-z0-9]+(-[a-z0-9]+)*$")
SECTIONS = ("## 目标与验收", "## 决策与依据", "## 现状")
TASK_MAX_CHARS = 12000
LINK = re.compile(r"(?<!!)\[[^\]]*\]\(([^)\s]+)\)")
TASK_PATH = re.compile(r"\.ail/tasks/([^/\s`)]+)/")
TEXT_SUFFIXES = {".md", ".yaml", ".yml", ".json", ".txt"}


def texts(ail, problems):
    found = {}
    for path in sorted(p for p in ail.rglob("*") if p.is_file() and p.suffix in TEXT_SUFFIXES):
        try:
            found[path] = path.read_text(encoding="utf-8")
        except UnicodeDecodeError as error:
            problems.append((path, "utf-8", str(error)))
    return found


def check_links(path, text, problems):
    for target in LINK.findall(text):
        if re.match(r"^[a-z][a-z0-9+.-]*:", target) or target.startswith("#"):
            continue
        resolved = (path.parent / target.split("#", 1)[0]).resolve()
        if not resolved.exists():
            problems.append((path, "link", f"{target} does not exist"))


def check_task(task_dir, files, problems):
    if not TASK_ID.match(task_dir.name):
        problems.append((task_dir, "task-id", "a task directory is named <yymmdd>-<lowercase-words>"))
    record = task_dir / "task.md"
    if record not in files:
        problems.append((task_dir, "task-record", "has no task.md"))
        return
    text = files[record]
    headings = [line.strip() for line in text.splitlines() if line.startswith("## ")]
    if [h for h in headings if h in SECTIONS] != list(SECTIONS):
        problems.append((record, "sections", f"needs the sections {', '.join(SECTIONS)} in this order"))
    if len(text) > TASK_MAX_CHARS:
        problems.append((record, "length", f"{len(text)} characters, more than {TASK_MAX_CHARS}"))
    for other in sorted(set(TASK_PATH.findall(text)) - {task_dir.name}):
        problems.append((record, "foreign-path", f"points into another task's directory .ail/tasks/{other}/"))


def check(project):
    ail = project / ".ail"
    if not ail.is_dir():
        return [(ail, "layout", "does not exist")]
    problems = []
    files = texts(ail, problems)
    index = ail / "spec" / "index.md"
    if index not in files:
        problems.append((index, "spec-entry", "the Spec entry .ail/spec/index.md does not exist"))
    tasks = ail / "tasks"
    if tasks.is_dir():
        for task_dir in sorted(p for p in tasks.iterdir() if p.is_dir()):
            check_task(task_dir, files, problems)
    for path, text in files.items():
        if path.suffix == ".md":
            check_links(path, text, problems)
    return problems


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stderr.reconfigure(encoding="utf-8")
    parser = argparse.ArgumentParser(description="Check a repository's .ail/ directory; exits 1 when something is wrong.")
    parser.add_argument("--project", required=True, type=Path, help="the repository's root directory")
    args = parser.parse_args()
    if not args.project.is_dir():
        sys.exit(f"ail_check.py: {args.project} is not a directory")
    problems = check(args.project)
    for path, rule, detail in problems:
        print(f"{path.relative_to(args.project).as_posix()}: {rule}: {detail}")
    print(f"{len(problems)} problems in {args.project / '.ail'}")
    sys.exit(1 if problems else 0)


if __name__ == "__main__":
    main()

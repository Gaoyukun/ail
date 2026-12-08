import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TARGETS = {
    "x86_64-pc-windows-msvc": ["cargo", "build"],
    "x86_64-unknown-linux-musl": ["cargo", "zigbuild"],
}


class Failed(Exception):
    pass


def run(args, capture=False):
    program = shutil.which(args[0])
    if program is None:
        raise Failed(f"{args[0]} is not on PATH")
    print("+", " ".join(str(arg) for arg in args), flush=True)
    done = subprocess.run([program, *args[1:]], cwd=ROOT, text=True, capture_output=capture)
    if done.returncode != 0:
        detail = f": {done.stderr.strip()}" if capture else ""
        raise Failed(f"{' '.join(str(arg) for arg in args)} exited with {done.returncode}{detail}")
    return done.stdout if capture else None


def version():
    with open(ROOT / "Cargo.toml", "rb") as file:
        return tomllib.load(file)["workspace"]["package"]["version"]


def artifact(target):
    return f"ail-{version()}-{target}" + (".exe" if "windows" in target else "")


def build(target, out):
    if target not in TARGETS:
        raise Failed(f"unknown target {target}; one of {', '.join(TARGETS)}")
    changed = run(["git", "status", "--porcelain"], capture=True)
    if changed.strip():
        raise Failed(f"the checkout is not clean:\n{changed}")
    run(["npm", "--prefix", "web", "ci"])
    run(["npm", "--prefix", "web", "run", "build"])
    run([*TARGETS[target], "--release", "--locked", "--target", target, "-p", "ail-cli"])
    metadata = json.loads(run(["cargo", "metadata", "--format-version", "1", "--no-deps"], capture=True))
    name = "ail.exe" if "windows" in target else "ail"
    built = Path(metadata["target_directory"]) / target / "release" / name
    if not built.is_file():
        raise Failed(f"{built} was not built")
    line = subprocess.run([str(built), "version"], text=True, capture_output=True)
    if line.returncode != 0:
        raise Failed(f"{built} version exited with {line.returncode}: {line.stderr.strip()}")
    folder = Path(out).resolve() / version()
    folder.mkdir(parents=True, exist_ok=True)
    final = folder / artifact(target)
    partial = final.with_name(final.name + ".tmp")
    shutil.copyfile(built, partial)
    partial.chmod(0o755)
    os.replace(partial, final)
    print(final)
    print(line.stdout.strip())


def sums(folder):
    folder = Path(folder).resolve()
    present = sorted(path.name for path in folder.iterdir() if path.name not in ("SHA256SUMS",))
    expected = sorted(artifact(target) for target in TARGETS)
    if present != expected:
        raise Failed(f"{folder} holds {present}, not exactly {expected}")
    lines = []
    for name in expected:
        digest = hashlib.sha256((folder / name).read_bytes()).hexdigest()
        lines.append(f"{digest}  {name}\n")
    partial = folder / "SHA256SUMS.tmp"
    partial.write_text("".join(lines), encoding="utf-8", newline="\n")
    os.replace(partial, folder / "SHA256SUMS")
    print("".join(lines), end="")


def main():
    parser = argparse.ArgumentParser(description="release builds of ail (.ail/spec/release.md)")
    commands = parser.add_subparsers(dest="command", required=True)
    building = commands.add_parser("build", help="build this machine's artifact into <out>/<version>/")
    building.add_argument("--target", required=True, choices=sorted(TARGETS))
    building.add_argument("--out", required=True)
    summing = commands.add_parser("sums", help="write SHA256SUMS of the two artifacts in a folder")
    summing.add_argument("folder")
    args = parser.parse_args()
    try:
        if args.command == "build":
            build(args.target, args.out)
        else:
            sums(args.folder)
    except Failed as failure:
        print(f"release.py: {failure}", file=sys.stderr)
        sys.exit(1)


if __name__ == "__main__":
    main()

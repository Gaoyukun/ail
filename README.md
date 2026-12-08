# aiL

[![CI](https://github.com/Gaoyukun/ail/actions/workflows/ci.yml/badge.svg)](https://github.com/Gaoyukun/ail/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/Gaoyukun/ail?include_prereleases&sort=semver)](https://github.com/Gaoyukun/ail/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](./LICENSE)

A single-binary Rust orchestrator and multi-machine workbench for AI coding agents.

**[Website](https://artislong.com)** · **[Download](https://github.com/Gaoyukun/ail/releases)** · **[Changelog](./CHANGELOG.md)**

aiL has a central **Desk** server (`ail desk`) and one or more **Daemon** clients (`ail daemon`) on Windows and Linux machines, which connect to the Desk over mTLS WebSocket. It ships an embedded offline Web UI and manages agent harnesses through one ACP (Agent Client Protocol) layer.

## Highlights

- **Single self-contained binary (`ail`)**: one file holds the Desk, the Daemon, the CLI, the MCP shim, the embedded Web UI (`web/dist`) and the built-in official presets (`official/`). Node.js is not needed at run time.
- **Multi-machine execution**: pair Linux and Windows machines with one-time join codes and the built-in mTLS CA. Sessions, git worktrees and file copies can run on any paired machine.
- **Unified ACP harness isolation**: supports `claude`, `codex`, `antigravity`, `devin` and `dsh`, plus a deterministic built-in `script-engine`, all defined declaratively in `official/harnesses/*.yaml`. Each session's tools sit behind aiL's MCP server, web search and fetch and user rules still work, and user-level config files are never changed.
- **Workflow & Goal orchestration**: DAG goals; linear and looping workflow chains with rollback, each in its own git worktree; atomic squash landing; role-based permissions; append-only SQLite transcripts and telemetry.
- **UI Plugin v1**: native ESM import-map plugins that share React and `@ail/ui-sdk` with the embedded Desk shell.

## How it fits together

| Part | What it does |
| --- | --- |
| **Desk** | The central server. It keeps all state in its data directory: four SQLite stores plus reports, job logs and attachments. It serves the Web UI and API on separate listeners: `control` (full access), `readonly`, `share` and `join` (machine pairing). It never checks out projects or runs agents. |
| **Daemon** | Runs on each machine that does work. It holds project checkouts and git worktrees, starts agent harnesses, terminals and background jobs, and reconnects to the Desk on its own. |
| **Harness** | An agent CLI that aiL drives over ACP. Each session sees only aiL's MCP tools, plus web search and fetch. |
| **Goal / Workflow / Session** | A Goal is a piece of work (Story, Epic or Playbook). A Workflow is a chain of nodes (implement, review, …) that runs in its own worktree and lands as one squash commit. A Session is one harness conversation that runs a node. |

## Install

Download the binary for your platform and `SHA256SUMS` from [Releases](https://github.com/Gaoyukun/ail/releases), check the binary against `SHA256SUMS`, and put it on your `PATH`.

Linux x64 (statically linked, works on any distribution):

```bash
VERSION=0.2.0-rc
BASE=https://github.com/Gaoyukun/ail/releases/download/v$VERSION
curl -LO "$BASE/ail-$VERSION-x86_64-unknown-linux-musl"
curl -LO "$BASE/SHA256SUMS"
sha256sum -c SHA256SUMS --ignore-missing
install -m 755 "ail-$VERSION-x86_64-unknown-linux-musl" ~/.local/bin/ail
ail version
```

Windows x64 (PowerShell):

```powershell
$Version = "0.2.0-rc"
$Base = "https://github.com/Gaoyukun/ail/releases/download/v$Version"
$Exe = "ail-$Version-x86_64-pc-windows-msvc.exe"
Invoke-WebRequest "$Base/$Exe" -OutFile $Exe
Invoke-WebRequest "$Base/SHA256SUMS" -OutFile SHA256SUMS
$Expected = ((Select-String -Path SHA256SUMS -SimpleMatch $Exe).Line -split '\s+')[0]
if ((Get-FileHash $Exe -Algorithm SHA256).Hash -ne $Expected) { throw "checksum mismatch for $Exe" }
Rename-Item $Exe ail.exe
.\ail.exe version
```

### Requirements

| Machine | Needs |
| --- | --- |
| Desk | Only `ail`; no Node.js, Git or Python |
| Daemon | `ail`, plus `git` 2.40 or newer on machines that check out projects |
| Daemon that runs agents | The harness CLIs, installed and signed in by you: Claude Code and Codex (through `npx` with the ACP adapter versions pinned in `official/harnesses/`), Antigravity (`agy`), Devin CLI, `dsh`. aiL never installs them or changes their configuration |
| Machine that runs the official maintenance scripts | Python 3.10 or newer |

## Quick Start

Create `./desk-data/desk.toml`:

```toml
[listen]
control = ["127.0.0.1:8040"]
join = ["127.0.0.1:8043"]
```

`control` and `join` are required. A port of `0` lets the OS pick one; the Desk prints the actual addresses in its ready line. Optional `readonly` and `share` listeners and per-listener `[allow]` CIDR lists go in the same file.

Then start the Desk and join a Daemon:

```bash
# Start Desk
ail desk run --data-dir ./desk-data --instance local

# Generate a one-time pairing code and join a machine as a Daemon
ail desk join-code --control 127.0.0.1:8040
ail join 127.0.0.1:8043 --code <code> --name workstation --state-dir ./daemon-state --projects-dir ./projects --instance local
ail daemon run --state-dir ./daemon-state --instance local
```

Open `http://127.0.0.1:8040` in a browser. In the Web UI, register your main repository and bind roles to a machine, harness and model.

To keep them running as services, use `ail desk install --data-dir <dir> --instance <name>` and `ail daemon install --state-dir <dir> --instance <name>`. On Linux this sets up a systemd user unit with linger; on Windows, a scheduled task that starts when you log on. `ail desk uninstall --instance <name>` and `ail daemon uninstall --instance <name>` remove the services and leave your data in place.

## Build from Source

Prerequisites:
- Rust `1.92+` (Edition 2024)
- Node.js `>= 22.12.0` (build time only, for bundling `web/dist` into the binary)
- Git `>= 2.40`

```bash
# 1. Build the embedded Web UI
npm --prefix web ci
npm --prefix web run build

# 2. Build the release binary
cargo build --release --locked -p ail-cli

# 3. Verify
./target/release/ail version
```

`scripts/release.py build --target <triple> --out dist/` builds the release binaries the same way CI does: MSVC on Windows, and `cargo zigbuild` for the static musl build on Linux.

## Running Tests

```bash
# Backend workspace tests (needs the built web/dist from step 1 above)
cargo test --workspace --locked

# Frontend lint, typecheck, and unit tests
npm --prefix web run lint
npm --prefix web run typecheck
npm --prefix web test
```

## CI and Releases

- **CI** ([`ci.yml`](.github/workflows/ci.yml)) runs on every push and pull request. On Ubuntu it lints, typechecks, tests and builds the Web UI. It then runs `cargo test --workspace --locked` on Ubuntu and Windows against that build.
- **Releases** ([`release.yml`](.github/workflows/release.yml)) run when a `v<version>` tag is pushed. The tag has to match `workspace.package.version` in `Cargo.toml`, and [`CHANGELOG.md`](./CHANGELOG.md) has to have a `## v<version>` section. The workflow builds both binaries with `scripts/release.py`, writes `SHA256SUMS`, and publishes a GitHub release with that changelog section as its notes. Versions with a suffix such as `-rc` are published as pre-releases.

## Repository Layout

- `crates/`: the Rust workspace, 13 crates (`ail-cli`, `ail-desk`, `ail-daemon`, `ail-engine`, `ail-harness`, `ail-tools`, `ail-config`, `ail-store`, `ail-proto`, `ail-git`, `ail-telemetry`, `ail-ui`, `ail-testkit`)
- `web/`: the React 19 + TypeScript Desk Web UI, the report kit and `@ail/ui-sdk`
- `official/`: embedded default presets, prompts, scripts and ACP harness definitions
- `spec/contracts/`: data-driven contracts for the API, CLI, config, database, harnesses, MCP and protocol
- `scripts/release.py`: builds the release binaries and writes `SHA256SUMS`
- `.github/workflows/`: CI and release automation

## Author

aiL is built by [Gaoyukun](https://github.com/Gaoyukun). Its home page, [artislong.com](https://artislong.com), covers the ideas behind aiL and has the concept, architecture and usage docs.

## License

[MIT](./LICENSE)

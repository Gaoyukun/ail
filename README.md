# aiL

A single-binary Rust orchestrator and multi-machine workbench for AI coding agents.

`aiL` coordinates a central **Desk** server (`ail desk`) and one or more **Daemon** clients (`ail daemon`) across Windows and Linux machines over mTLS WebSocket, with an embedded offline Web UI and unified ACP (Agent Client Protocol) harness management.

## Highlights

- **Single self-contained binary (`ail`)**: Ships Desk, Daemon, CLI, MCP shim, embedded Web UI (`web/dist`), and built-in official presets (`official/`) with zero runtime Node.js requirement.
- **Multi-machine execution**: Pair Linux and Windows machines via one-time join codes and built-in mTLS CA; route sessions, git worktrees, and cross-machine file copies across hosts.
- **Unified ACP harness isolation**: Supports `claude`, `codex`, `antigravity`, `devin`, and `dsh` (plus a deterministic built-in `script-engine`) via declarative definitions in `official/harnesses/*.yaml`, isolating session tools behind aiL's MCP server while preserving web search/fetch and user rules without mutating user-level config files.
- **Workflow & Goal orchestration**: DAG goals, linear/looping workflow chains with rollback and isolated git worktrees, atomic squash landing, role-based permissions, and append-only SQLite transcripts & telemetry.
- **UI Plugin v1**: Native ESM import-map plugins sharing React and `@ail/ui-sdk` with the embedded Desk shell.

## Repository Layout

- `crates/` — Rust workspace (13 crates: `ail-cli`, `ail-desk`, `ail-daemon`, `ail-engine`, `ail-harness`, `ail-tools`, `ail-config`, `ail-store`, `ail-proto`, `ail-git`, `ail-telemetry`, `ail-ui`, `ail-testkit`)
- `web/` — React 19 + TypeScript Desk Web UI, report kit, and `@ail/ui-sdk`
- `official/` — Embedded default presets, prompts, scripts, and ACP harness definitions
- `spec/contracts/` — Data-driven API, CLI, config, database, harness, MCP, and protocol contracts
- `scripts/release.py` — Release artifact and `SHA256SUMS` helper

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

## Running Tests

```bash
# Backend workspace tests
cargo test --workspace --locked

# Frontend lint, typecheck, and unit tests
npm --prefix web run lint
npm --prefix web run typecheck
npm --prefix web test
```

## Quick Start

Create `./desk-data/desk.toml`:

```toml
[listen]
control = ["127.0.0.1:8040"]
join = ["127.0.0.1:8043"]
```

Then start Desk and join a Daemon:

```bash
# Start Desk
ail desk run --data-dir ./desk-data --instance local

# Generate a one-time pairing code and join a machine as a Daemon
ail desk join-code --control http://127.0.0.1:8040
ail join 127.0.0.1:8043 --code <code> --name workstation --state-dir ./daemon-state --projects-dir ./projects --instance local
ail daemon run --state-dir ./daemon-state --instance local
```

## License

[MIT](./LICENSE)

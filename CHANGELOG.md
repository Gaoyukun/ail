# Changelog

Each release of aiL has one section here, headed `## v<version> — <date>`. When a `v<version>` tag is pushed, the [release workflow](.github/workflows/release.yml) publishes the matching section as that release's notes on GitHub.

## v0.2.0-rc — 2026-12-08

aiL's first public release, published as a pre-release. aiL is a single-binary Rust orchestrator and multi-machine workbench for AI coding agents.

### Highlights

- **One binary for every role.** `ail` contains the central Desk (`ail desk run`), the per-machine Daemon (`ail daemon run`), the human CLI and the stdio MCP shim that agent harnesses talk to. The Web UI and the official presets are built into it, so nothing else (no Node.js) is needed at run time.
- **Runs across Windows and Linux machines.** Machines join a Desk with one-time join codes. The Desk issues client certificates from its built-in CA, and Daemons connect to it over mTLS WebSocket. Sessions, git worktrees and file copies can be placed on any joined machine.
- **Harnesses over ACP.** aiL drives Claude Code, Codex, Antigravity, Devin CLI and dsh through the Agent Client Protocol, using declarative definitions in `official/harnesses/`. A deterministic built-in script engine is also included. Each session can only use aiL's MCP tools, plus web search and fetch, and aiL never rewrites user-level harness config.
- **Goals and workflows.** Goals come in three kinds: Story, Epic and Playbook. Workflows run as chains of nodes with review loops and rollback. Each workflow works in its own git worktree and lands as exactly one squash commit. Every MCP tool checks role-based permissions.
- **Bounded and observable.** State lives in four SQLite stores: config, desk state, and append-only transcripts and telemetry, with whole-file rotation. Every read API is paginated and capped in size.
- **Web workbench.** A React 19 Desk UI with control, read-only and share surfaces, Review and Presentation reports, and UI Plugin v1: native ESM plugins that share React and `@ail/ui-sdk` with the shell.

### Downloads

| Asset | Platform |
| --- | --- |
| `ail-0.2.0-rc-x86_64-pc-windows-msvc.exe` | Windows x64 |
| `ail-0.2.0-rc-x86_64-unknown-linux-musl` | Linux x64, statically linked |
| `SHA256SUMS` | SHA-256 checksums of both binaries |

Check the binaries against `SHA256SUMS` before running them. The [README](https://github.com/Gaoyukun/ail#install) shows how, along with a quick start. Concept and usage docs are at [artislong.com](https://artislong.com).

### Known limitations

- This is a release candidate. Interfaces and on-disk formats may still change before `0.2.0`.
- Only x86_64 Windows and Linux are supported.
- aiL is built for one person on a private network. It has no user accounts; access is controlled by keeping the listeners (`control`, `readonly`, `share`, `join`) separate and by source CIDR allowlists.
- You install and sign in to the agent harnesses yourself. aiL does not install or configure them.

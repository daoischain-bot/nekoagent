# NekoAgent

An original AI agent optimized to run on Termux Android ARM64. One Rust
binary, a custom provider brain, Telegram and a full-screen TUI, persistent
memory, self-improving skills, and phone-aware power modes. No Python, no
Node, no heavy runtime.

[English](README.md) · [Bahasa Indonesia](README.id.md)

[![Build](https://github.com/daoischain-bot/nekoagent/actions/workflows/build.yml/badge.svg)](https://github.com/daoischain-bot/nekoagent/actions/workflows/build.yml)
[![Release](https://img.shields.io/github/v/release/daoischain-bot/nekoagent)](https://github.com/daoischain-bot/nekoagent/releases/latest)

There is no forced built-in provider. You choose the base URL, API key,
protocol, and model. NekoAgent is not tied to NekoRoute or any particular
gateway service.

Documented version: **v1.4.1**.

## Install on Termux

Official releases target `aarch64`/`arm64` devices:

```sh
curl -fsSL https://raw.githubusercontent.com/daoischain-bot/nekoagent/main/install.sh | sh
```

The installer checks the ARM64 architecture, downloads the latest release
binary, requires checksum verification, installs the binary as
`$PREFIX/bin/neko`, creates the data directory at `~/.nekoagent` without
deleting existing data, then runs interactive setup when a terminal is
available or `neko setup --skip-all` when it is not.

Download sources can be overridden with `NEKO_RELEASE_URL` and
`NEKO_CHECKSUM_URL`. The data directory can be overridden with `NEKO_HOME`.

## Two-step setup

```sh
neko setup
```

Setup only asks for what must come from you.

### 1. Provider

```text
[1/2] Provider
Base URL (Enter = skip): https://...
API key: ...
Fetching model list...
Choose main model: ...
```

- The API key is shown as typed, by design.
- The model list is fetched from the provider and chosen with type-to-search.
  If fetching fails or returns nothing, the model name can be typed manually.
- A saved model is distinguished from a proven working model. The provider
  step only completes after a successful provider probe.
- Pressing Enter on the base URL skips the provider. The agent cannot think
  until a provider is configured, but setup and doctor still open.

### 2. Telegram

```text
[2/2] Telegram
Bot token (Enter = skip): ...
Your user ID: ...
```

- The token and user ID are only needed for the Telegram bot.
- Pressing Enter skips Telegram; the CLI still works.
- Telegram is not enabled unless the token and allowlist are complete.

Everything else uses automatic defaults: the workspace is created by the
agent, tools and features follow provider and device capabilities, the
gateway uses Mixed mode, and heartbeat, cron, memory, learning, and logging
use built-in values. Advanced settings can be changed through `/settings`,
related CLI commands, or `config.toml`.

## Getting started

```sh
neko                 # enter the chat TUI
neko chat            # same as above
neko doctor          # passive diagnostics
neko doctor --deep   # active, deep diagnostics
neko status          # agent state summary
neko gateway start   # Telegram, heartbeat, cron, dashboard if enabled
```

One-shot tasks without opening chat:

```sh
neko run "summarize README.md"
printf '%s\n' "check this project status" | neko run
neko run --json "list the files in the workspace"
```

## Header D TUI

On an interactive terminal, `neko` enters a full-screen TUI using the
alternate screen. Shell history is not mixed into the chat area and returns
unchanged after exit.

```text
────────────────────────────────
NEKO AGENT  v1.4.1 · main session
────────────────────────────────
Scrollable chat area

────────────────────────────────
neko › type a message...
────────────────────────────────
model · Mixed · battery · tokens
```

- The top rule and title mark that you are inside NekoAgent.
- The prompt sits above the statusline, separated by a rule.
- The statusline shows model, gateway mode, battery, tokens, and the `/over`
  marker when active, adapting to screen width.
- Colored rendering with resize support, a mid-line cursor editor, input
  history, slash-command autocomplete, multi-line paste, streaming answers,
  compact tool cards, and one consistent notification style.
- `NO_COLOR` is honored. Non-TTY mode uses plain text output.
- The last session resumes automatically; `/new` starts a new session.

## Chat commands

| Command | Purpose |
|---|---|
| `/new` | Start a new session |
| `/session` | List sessions |
| `/session <id-prefix>` | Switch session by unique ID prefix |
| `/model` | Fetch the model list and choose the main model |
| `/model <name>` | Switch model directly without deleting the session |
| `/over` | Stop asking permission while active |
| `/over off` | Ask permission again |
| `/permissions` | View and revoke forever permissions |
| `/learn` | Ask the agent to learn from the last task |
| `/status` | Show agent status |
| `/stop` | Stop the running task |
| `/retry` | Retry the last task |
| `/settings` | View and change settings |
| `/skills` | View skills |
| `/memory` | View or search memory |
| `/cron` | View schedules |
| `/logs` | View logs |
| `/doctor` | Run diagnostics |
| `/browser resume` | Resume the browser after human handoff |
| `/exit` | Leave the TUI and return to the shell |

### `/over`

By default, risky actions ask permission in chat: allow once, allow forever
for that exact command, or reject.

`/over` skips permission prompts while active. Its marker shows in the
statusline. The state lives only in the running session/process and is never
saved permanently. `/over off` restores normal permission mode. On Telegram,
`/over` applies per authorized user.

### Learning from chat

Learning can be triggered by writing `pelajari itu`, `pahami itu`,
`ingat cara ini`, `jadikan skill`, or running `/learn`. Reflection on the
last task is queued immediately and the result is reported in chat.
Proposals are only promoted when evaluation against the real proposal
passes. New skills still go through human review and only activate after
explicit approval.

## Features

### Custom provider

- Four protocols: OpenAI Chat Completions, OpenAI Responses, Anthropic
  Messages, and Gemini GenerateContent.
- Multiple providers with `brain`, `judge`, `vision`, `transcription`,
  `tts`, `embedding`, and `fallback` roles.
- Streaming, tool-calling, vision, transcription, TTS, and embedding
  capabilities as `auto`, `true`, or `false`.
- Model lists are fetched from the provider; the model can be changed from
  setup, the CLI, or `/model` without deleting the session.
- Probing distinguishes saved configuration from a proven working model.
- Fallback only at safe boundaries, never in the middle of an unfinished
  tool call.

### Agent and tools

- Agent loop with streaming, intent log, per-task interrupt, and state that
  resumes after the process stops or Android kills it.
- Shell, file, git, web fetch, web search, browser, MCP, LSP, subagent, and
  Termux:API tools.
- Automatic workspace at `~/.nekoagent/workspace` unless configured
  otherwise.
- Approval is bound to the displayed action. Forever permission applies to
  the exact command and can be revoked through `/permissions`.
- Tool arguments are redacted before display in the CLI or Telegram.
- Subagents only receive a subset of the parent's tools.
- YAML recipes with TOML import for reusable workflows.

### Memory, skills, and learning

- Core, recall, and archival memory in Markdown plus SQLite FTS5, with
  optional provider embeddings.
- Core files whose hash changed are not loaded until reviewed and approved
  through `neko memory approve-core`.
- Memory search is limited to the owner's scope. Empty deletion is rejected
  and mass deletion requires confirmation.
- Skills are `SKILL.md` folders, hash-pinned, and go through review when
  changed. A new skill only activates after `neko skills approve <name>`.
- Learning runs outside the answer path for complex, failed, corrected, or
  explicitly requested tasks. Background reflection respects idle state,
  charging, battery, and token budgets.
- `candidate_code` never executes patches, Cargo, or binaries automatically;
  its result is a proposal awaiting human approval.

### Telegram and gateway

- Long polling, persistent inbox, allowlist, group policy, streaming status,
  approval, `/model`, `/session`, `/over`, `/learn`, and `/stop`.
- **Reliable**, **Battery saver**, and **Mixed** gateway modes; Mixed is the
  default.
- Heartbeat and cron respect battery, quiet hours, scheduler leases, the
  offline queue, and Android process limits.
- The gateway uses flock so it never runs twice.
- Optional local web dashboard, loopback only, with token/session auth and
  CSRF protection.

### Browser

Designed browsing order:

1. Internal fetch for static pages.
2. Obscura as the primary browser for JavaScript and general interaction.
3. Headless Chromium through CDP as the second browser.
4. Firefox or an external browser as fallback when configured.

The browser has per-owner sessions, idle-close, tab limits, ephemeral
profiles by default, accessibility snapshots, screenshots locked to the
workspace, and human handoff for CAPTCHA, 2FA, payment, or sensitive login.
Only a human can resume through `/browser resume`.

### Operations

- `neko doctor` checks configuration, provider, Telegram, SQLite, storage,
  browser, Android/Termux, battery, phantom processes, update, and
  unconfigured sections. Skipped sections are reported as unconfigured, not
  disguised as success.
- JSONL logging records errors from system to chat level with component,
  stable code, trace, task, and session. Raw logs are not printed into chat;
  details are available through `neko logs`.
- `tar.gz` backup with manifest and hashes, secrets only when explicitly
  requested, optional passphrase encryption.
- Restore uses staging and rollback, rejects files outside the manifest,
  removes forever permissions from the archive, clears old WAL files, pauses
  cron, and never silently overwrites active secrets.
- Verified update uses an Ed25519 manifest, pinned signer, checksum,
  anti-downgrade, atomic install, health check, and rollback. The channel
  and signer public key must be configured by the user.
- Termux/Android detection, battery, wake-lock, phantom processes, process
  budget, notifications, and opening URLs through Termux:API.

## CLI commands

```text
neko                         Interactive chat/TUI
neko run "command"           One headless task
neko setup                   Provider and Telegram setup
neko config [show|path]      Active configuration or config path
neko provider list|add|test  Manage and test custom providers
neko model                   View or switch the active model
neko gateway start|stop|restart|status
neko doctor [--active|--deep]
neko status
neko logs [--errors] [--follow] [--component X] [--task ID] [--session ID]
neko sessions
neko tasks
neko cron list|add|remove
neko skills list|show|test|approve <name>
neko memory search|show|forget <word> [--yes]|approve-core
neko mcp list|add|test|unfreeze <server> <hash>
neko browser status|doctor
neko eval [suite]
neko backup [--out path] [--include-secrets] [--passphrase PASSPHRASE]
neko restore <archive> [--dry-run] [--passphrase PASSPHRASE]
neko update [--check] [--channel URL] [--allow-downgrade]
neko version
```

Details are in [docs/CLI.md](docs/CLI.md).

Non-interactive setup:

```sh
neko setup --skip-all

NEKO_PROVIDER_KEY=... NEKO_TELEGRAM_TOKEN=... \
neko setup \
  --provider-url https://api.example.com/v1 \
  --provider-model MODEL \
  --provider-key-env NEKO_PROVIDER_KEY \
  --telegram-token-env NEKO_TELEGRAM_TOKEN \
  --allowlist 123456789
```

Secrets are read from the named environment variables and stored in
`secrets.toml`. Do not put API keys or tokens in `config.toml`.

## Data and security

Default state lives in `~/.nekoagent`:

```text
~/.nekoagent/
├── config.toml          Non-secret settings
├── secrets.toml         Secrets, mode 0600
├── state.sqlite         Sessions, tasks, intent, memory, runtime state
├── workspace/           Automatic work workspace
├── memory/              Markdown memory
├── skills/              Installed skills and skills awaiting review
├── recipes/             Recipes
├── artifacts/           Task artifacts
├── snapshots/           Recovery snapshots
└── logs/                Structured logs
```

- Secrets are separate from configuration and redacted before logs and
  notifications, including passwords and passphrases.
- Risky actions ask permission unless `/over` is active or forever
  permission was granted for that exact command.
- Reading secrets through shell expansion, file sweeps, and git diffs that
  could leak secrets requires permission unless `/over` is active.
- MCP tool definitions are hash-pinned; changes freeze until manually
  unfrozen with a reviewed hash.
- Changed skills go through review and never activate on their own.
- The browser is per-owner, handoff is resumed only by a human, and
  snapshots never contain password values.
- Restore never revives forever permissions, active cron, old queues, or
  archive secrets silently.
- The dashboard is loopback only and requires authentication.

NekoAgent runs as the same Termux user as the shell and tools it calls.
Approval is an application policy gate, not an operating-system sandbox or
container isolation. Use `/over` and forever permissions only when you trust
the task and the model.

## Architecture overview

```text
CLI/TUI ───────┐
Telegram ──────┼──> Agent loop ──> Custom provider
Cron/heartbeat ┘        │
                        ├── Tools, browser, MCP, LSP, subagent
                        ├── Memory, skills, learning, eval
                        └── SQLite state, intent log, scheduler

Gateway ──> Telegram polling, heartbeat, cron, optional dashboard
Doctor ───> Configuration, provider, storage, browser, Android
```

Main modules in `src/`:

- `agent.rs` — agent loop, approval, interrupt, subagents.
- `provider.rs` — custom provider protocols and capability probing.
- `tools.rs` — tool definitions, permission policy, execution.
- `ui.rs`, `setup.rs` — TUI, editor, picker, two-step setup.
- `telegram.rs`, `scheduler.rs` — gateway, cron, heartbeat, queues.
- `memory.rs`, `skills.rs`, `learning.rs` — memory, skills, reflection,
  eval.
- `browser.rs`, `mcp.rs` — CDP browser, MCP, LSP.
- `store.rs` — SQLite, sessions, tasks, intent.
- `backup.rs`, `doctor.rs`, `dashboard.rs`, `log.rs` — backup/restore/
  update, diagnostics, local dashboard, logging.

## Testing status and known limits

v1.4.1 went through reproduction tests, independent review, mock-provider PTY
smoke tests, GitHub Actions, and release binary and checksum verification.
Details are in [CHECKLIST-v1.4.1.md](CHECKLIST-v1.4.1.md) and
[CHANGELOG.md](CHANGELOG.md).

- **Real Telegram has not been tested end-to-end on a phone.** Telegram
  paths are tested through code, tests, and mocks, but not yet proven
  comprehensively with a real bot and device.
- **Obscura Android has not been tested end-to-end on a phone.** The
  integration and build/spike pipeline exist, but the Obscura Android binary
  has not yet been proven to run and pass contract tests on a device. Until
  that evidence exists, browsing may fall back to Chromium or internal fetch
  and doctor reports the state.
- Android can delay heartbeat/cron, kill background processes, or limit
  child processes through Doze and the phantom process killer. Gateway modes
  adapt behavior but do not promise server-like always-on processes.

## Documentation

- [docs/CLI.md](docs/CLI.md) — commands, slash commands, non-interactive
  setup, doctor, backup/restore/update, exit codes.
- [docs/CONFIG.md](docs/CONFIG.md) — provider, tools, browser, Telegram,
  gateway, memory, learning, dashboard, update, logging, MCP, LSP, and
  multi-agent configuration.
- [docs/LOGGING.md](docs/LOGGING.md) — log format, rotation, redaction.
- [CHANGELOG.md](CHANGELOG.md) — change history.
- [CHECKLIST-v1.4.1.md](CHECKLIST-v1.4.1.md) — v1.4.1 fix evidence and
  remaining testing.

## Build from source

```sh
cargo build --release
cargo test --release
cargo fmt --check
cargo clippy --all-targets -- -D warnings
```

The host binary is at `target/release/neko`.

Android releases target `aarch64-linux-android` API 24 with Android NDK r28
and 16 KB page alignment. The exact configuration is in
[`.github/workflows/build.yml`](.github/workflows/build.yml). The same
workflow runs x86_64 build/tests, ARM64 cross-build, checksum, a simple SBOM,
and GitHub Releases for `v*` tags.

The separate Obscura Android pipeline is available through
`scripts/build-obscura-android.sh` and `scripts/spike-obscura.sh`. Both are
sidecar evidence gates, not proof that Obscura Android has passed on a
device.

## License

Package metadata in `Cargo.toml` states the **MIT** license.

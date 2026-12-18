# NekoAgent

**Native Intelligence. Built for Android.**

A native Rust AI agent runtime engineered for Termux and ARM64 devices.

[English](README.md) · [Bahasa Indonesia](README.id.md)

[![Build](https://github.com/daoischain-bot/nekoagent/actions/workflows/build.yml/badge.svg)](https://github.com/daoischain-bot/nekoagent/actions/workflows/build.yml)
[![Release](https://img.shields.io/github/v/release/daoischain-bot/nekoagent)](https://github.com/daoischain-bot/nekoagent/releases/latest)
![Rust](https://img.shields.io/badge/Rust-stable-orange?logo=rust)
![Android ARM64](https://img.shields.io/badge/Android-ARM64%20%2F%20Termux-green?logo=android)

NekoAgent runs in Termux on Android ARM64 as one Rust binary, `neko`. The core needs no Python or Node. Data lives in `~/.nekoagent`.

You bring your own provider: base URL, API key, protocol, model. No provider is built in, and NekoRouter is not required. NekoAgent works independently of any gateway service.

Version documented here: v1.4.1.

## Key capabilities

- Custom providers with roles for brain, judge, vision, transcription, TTS, embedding, and fallback.
- Tool execution: shell, files, git, web fetch and search, browser, MCP, LSP, subagents, Termux:API.
- Persistent state in SQLite, with an intent log so interrupted tasks resume instead of repeating actions.
- Three-layer memory, hash-pinned skills that wait for review, and learning that runs outside the answer path.
- Full-screen TUI, plus Telegram and gateway operation with heartbeat and cron.
- Approval prompts tied to the exact action, with tool arguments redacted before display.

## Architecture

```text
CLI/TUI ───────┐
Telegram ──────┼──> Agent loop ──> Custom provider (your endpoint)
Cron/heartbeat ┘        │
                        ├── Tools, browser, MCP, LSP, subagent
                        ├── Memory, skills, learning, eval
                        └── SQLite state, intent log, scheduler

Gateway ──> Telegram polling, heartbeat, cron, optional dashboard
Doctor ───> Configuration, provider, storage, browser, Android
```

Modules in `src/`: `agent.rs` loop, approval, interrupt, subagents. `provider.rs` protocols and probing. `tools.rs` tool definitions and permission policy. `ui.rs` and `setup.rs` TUI and setup. `telegram.rs` and `scheduler.rs` gateway, cron, heartbeat. `memory.rs`, `skills.rs`, `learning.rs`. `browser.rs` and `mcp.rs` CDP browser, MCP, LSP. `store.rs` SQLite. `backup.rs`, `doctor.rs`, `dashboard.rs`, `log.rs`.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/daoischain-bot/nekoagent/main/install.sh | sh
```

The installer checks for ARM64, downloads the latest release, verifies its checksum, and puts the binary at `$PREFIX/bin/neko`. Existing data in `~/.nekoagent` is kept. If a terminal is available it runs setup; otherwise it runs `neko setup --skip-all`.

`NEKO_RELEASE_URL` and `NEKO_CHECKSUM_URL` override the download source. `NEKO_HOME` overrides the data directory. Obscura is optional at install time (`NEKO_OBSCURA_URL` plus its checksum). Without it, browsing uses Chromium or plain fetch.

## Setup

```sh
neko setup
```

Two steps. Both can be skipped and finished later.

Provider first. Enter the base URL and API key, pick a model from the list fetched from your provider, or type a model name if the fetch fails. The API key is shown as you type, so do this where nobody can see your screen. Setup probes the provider before it calls the model ready. A saved model that failed the probe is reported as saved, not working. Press Enter on the base URL to skip. Without a provider the agent cannot answer, but setup and `neko doctor` still open.

Telegram second. Bot token and your user ID, or Enter to skip. Telegram stays off until both are set.

Everything else has defaults: the workspace is created for you, gateway mode is Mixed, heartbeat, cron, memory, learning, and logging use built-in values. Change them later with `/settings`, CLI commands, or `config.toml`.

Non-interactive setup takes secrets from environment variables and stores them in `secrets.toml`. Keep keys and tokens out of `config.toml`.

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

## Quick start

```sh
neko                 # chat
neko doctor          # check config, provider, storage, browser, Android
neko doctor --deep   # active checks
neko status
neko gateway start   # Telegram, heartbeat, cron, dashboard if enabled
neko run "summarize README.md"
printf '%s\n' "check this project status" | neko run
neko run --json "list the files in the workspace"
```

## TUI

Chat opens a full-screen TUI on the alternate screen. Your shell history is untouched and comes back when you exit.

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

The last session resumes on its own. `/new` starts another one. The editor supports mid-line cursor movement, input history, slash-command autocomplete, and multi-line paste. Answers stream in. Tool calls show as one line each with their duration. `NO_COLOR` turns color off. Non-TTY output is plain text.

Risky actions ask first: allow once, allow forever for that exact command, or reject. `/over` stops the prompts until you run `/over off` or exit. The statusline shows when it is on. It is never saved to config. `/permissions` lists forever permissions and revokes them.

## Providers and models

Four protocols: OpenAI Chat Completions, OpenAI Responses, Anthropic Messages, Gemini GenerateContent. You can register several providers and give them roles: brain, judge, vision, transcription, tts, embedding, fallback.

Streaming, tool calling, vision, transcription, TTS, and embeddings depend on the provider and model you picked. Each capability can be set to `auto`, `true`, or `false`. Probing reports what was proven, separate from what was saved. `/model` switches models without deleting the session. Fallback to another provider happens between turns, never in the middle of a tool call.

## Tools, memory, skills, learning, browser

Shell, files, git, web fetch, web search, browser, MCP, LSP, subagents, Termux:API. The workspace is `~/.nekoagent/workspace` unless you configure another path.

Approval is tied to the exact action shown. Tool arguments are redacted before they appear in the CLI or Telegram. Subagents get a subset of the parent's tools, never more. Recipes are YAML, with TOML import.

State is SQLite with an intent log. If Android kills the process mid-task, the task resumes from recorded state instead of repeating actions whose result is unknown. `/stop` interrupts the running task.

Memory has three layers: core, recall, archival. Markdown files plus SQLite FTS5. Provider embeddings are optional. Search only returns the owner's scope. Deleting with an empty query is rejected. Mass deletion asks for confirmation. If a core memory file changes on disk, it is not loaded again until you approve it with `neko memory approve-core`.

Skills are folders with a `SKILL.md`. They are hash-pinned. A changed or new skill waits for review and only activates after `neko skills approve <name>`.

Learning does not run while you wait for an answer. Complex, failed, or corrected tasks queue a reflection. It runs later when the agent is idle, the phone is charging or the battery is high enough, and the token budget allows it. You can also ask directly: `/learn`, or say `pelajari itu` in chat. A proposal is promoted only if evaluation against the real proposal passes. New skills still need your approval. Candidate code is a proposal for you to read. It is never compiled or run automatically.

Browser order: internal fetch for static pages, Obscura for JavaScript pages, headless Chromium over CDP, then Firefox or an external browser if configured. Sessions are per owner. The browser closes when idle. Profiles are ephemeral by default. Screenshots can only be written inside the workspace. CAPTCHA, 2FA, payment, and sensitive logins hand off to you, and only you can resume with `/browser resume`. Snapshots do not contain password values.

## Telegram and gateway

Long polling with a persistent inbox, allowlist, group policy, streaming status, approvals, and chat commands (`/model`, `/session`, `/over`, `/learn`, `/stop`). `/over` on Telegram applies per authorized user.

Gateway modes: Reliable, Battery saver, Mixed. Mixed is the default. Heartbeat and cron account for battery, quiet hours, scheduler leases, the offline queue, and Android process limits. A flock keeps the gateway from running twice. The optional dashboard binds to loopback only and requires auth with CSRF protection.

## Commands

Slash commands: `/new`, `/session [id-prefix]`, `/model [name]`, `/over [off]`, `/permissions`, `/learn`, `/status`, `/stop`, `/retry`, `/settings`, `/skills`, `/memory`, `/cron`, `/logs`, `/doctor`, `/browser resume`, `/exit`.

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

Details: [docs/CLI.md](docs/CLI.md).

## Data and security

```text
~/.nekoagent/
├── config.toml          Non-secret settings
├── secrets.toml         Secrets, mode 0600
├── state.sqlite         Sessions, tasks, intent, memory, runtime state
├── workspace/           Work workspace
├── memory/              Markdown memory
├── skills/              Skills, including ones awaiting review
├── recipes/             Recipes
├── artifacts/           Task artifacts
├── snapshots/           Recovery snapshots
└── logs/                Structured logs
```

Secrets stay in `secrets.toml` and are redacted from logs and notifications, passphrases included. Reading secrets through shell expansion, file sweeps, or git diffs asks for permission unless `/over` is on. MCP tool definitions are hash-pinned. If a definition changes, the tool freezes until you unfreeze it with a hash you reviewed.

Backup is a `tar.gz` with a manifest and hashes. Secrets are included only if you ask, with optional passphrase encryption. Restore stages files first and rolls back on failure. It rejects files outside the manifest, drops forever permissions from the archive, clears old WAL files, pauses cron, and does not revive archive secrets, active cron, or old queues.

Logs are structured JSONL with component, error code, trace, task, and session. Raw log lines do not print into chat. Read them with `neko logs`.

This is not a sandbox. NekoAgent runs as your Termux user, same as the shell and tools it calls. Approval prompts are a policy check inside the app, not OS isolation. Use `/over` only when you trust the task and the model.

## Android behavior

`neko doctor` checks configuration, provider, Telegram, SQLite, storage, browser, Android and Termux, battery, phantom processes, update, and anything you skipped. Skipped sections are reported as unconfigured.

Updates use an Ed25519-signed manifest with a pinned signer, checksum, anti-downgrade, atomic install, health check, and rollback. You have to configure the channel and signer public key before any of that works.

Doze, process killing, and the phantom process killer can delay heartbeat and cron or stop background work outright. Gateway modes adjust to battery and process limits. None of them makes a phone behave like a server.

## Testing status and limitations

v1.4.1 went through reproduction tests, independent review, mock-provider PTY smoke tests, GitHub Actions, and release checksum verification. Evidence: [CHECKLIST-v1.4.1.md](CHECKLIST-v1.4.1.md), [CHANGELOG.md](CHANGELOG.md).

- Real Telegram has not been tested end-to-end on a physical phone. The code paths are covered by tests and mocks. That is not the same as a live bot on hardware.
- Obscura on Android has not been proven on a device. The integration and build pipeline exist. The Android binary has not passed contract tests on hardware. Browsing may fall back to Chromium or fetch, and `neko doctor` says which.
- Background work can be delayed or stopped by Android. Gateway modes do not change that.
- Vision, transcription, TTS, embeddings, and tool calling work only if your provider and model support them.

## Docs

- [docs/CLI.md](docs/CLI.md): commands, slash commands, non-interactive setup, doctor, backup, restore, update, exit codes.
- [docs/CONFIG.md](docs/CONFIG.md): provider, tools, browser, Telegram, gateway, memory, learning, dashboard, update, logging, MCP, LSP, multi-agent.
- [docs/LOGGING.md](docs/LOGGING.md): log format, rotation, redaction.
- [CHANGELOG.md](CHANGELOG.md)
- [CHECKLIST-v1.4.1.md](CHECKLIST-v1.4.1.md)
- [README.id.md](README.id.md): this document in Bahasa Indonesia.

## Build from source

```sh
cargo build --release
cargo test --release
cargo fmt --check
cargo clippy --all-targets -- -D warnings
```

Host binary: `target/release/neko`. Android releases target `aarch64-linux-android` API 24, NDK r28, 16 KB page alignment. The workflow in [`.github/workflows/build.yml`](.github/workflows/build.yml) runs x86_64 build and tests, the ARM64 cross-build, checksum, a crate list generated from `Cargo.lock` (`dist/sbom.json`), and GitHub Releases for `v*` tags.

`scripts/build-obscura-android.sh` builds Obscura for Android. `scripts/spike-obscura.sh` runs the contract checks on a device. Neither has passed on hardware yet.

## License

`Cargo.toml` declares MIT. There is no `LICENSE` file in the repository yet, so the full terms are not documented here.

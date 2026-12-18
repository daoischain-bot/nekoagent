# NekoAgent

**Native Intelligence. Built for Android.**

A native Rust AI agent runtime engineered for Termux and Android ARM64.

[English](README.md) · [Bahasa Indonesia](README.id.md)

[![Build](https://github.com/daoischain-bot/nekoagent/actions/workflows/build.yml/badge.svg)](https://github.com/daoischain-bot/nekoagent/actions/workflows/build.yml)
[![Release](https://img.shields.io/github/v/release/daoischain-bot/nekoagent)](https://github.com/daoischain-bot/nekoagent/releases/latest)
![Rust](https://img.shields.io/badge/Rust-stable-orange?logo=rust)
![Android ARM64](https://img.shields.io/badge/Android-ARM64%20%2F%20Termux-green?logo=android)

NekoAgent is a terminal-first AI agent runtime designed around the
constraints and capabilities of Android phones running Termux. It ships as a
single native Rust binary named `neko`, with configurable model providers,
tool execution, persistent state and memory, reviewed skills, a full-screen
terminal interface, and optional Telegram and gateway operation. The core
agent needs no Python or Node runtime.

There is no forced built-in provider. You configure your own endpoint, API
key, protocol, and model. NekoAgent works independently of NekoRouter and
every other gateway service; no NekoRouter server or account is required.

Documented version: **v1.4.1**.

> **Read this before relying on it**
>
> - **Telegram has not yet been tested end-to-end on a physical phone.**
>   The paths are covered by code, tests, and mocks, not by a proven live
>   bot on a real device.
> - **Obscura on Android has not yet been proven on a device.** The
>   integration and build pipeline exist, but the Android binary has not
>   passed contract tests on hardware. Browsing may fall back to Chromium
>   or internal fetch, and `neko doctor` reports the state.
> - **Android background limits apply.** Doze, process killing, and
>   phantom-process limits can delay heartbeat/cron or stop background
>   work. Gateway modes adapt; they do not promise server-like always-on
>   behavior.
> - **Approval is not sandboxing.** NekoAgent runs with the same Termux
>   user privileges as the shell and tools it invokes. Its permission
>   prompts are an application policy gate, not OS-level isolation.

## Key capabilities

- **Native runtime** — one Rust binary for Termux on Android ARM64
  (`aarch64`), local SQLite state, data in `~/.nekoagent` by default.
- **Your provider, your model** — OpenAI Chat Completions, OpenAI
  Responses, Anthropic Messages, and Gemini GenerateContent protocols,
  with capability-aware streaming, tool calling, vision, transcription,
  TTS, and embeddings.
- **Agent tools** — shell, files, git, web fetch and search, browser, MCP,
  LSP, subagents, and Termux:API, behind action-bound approval.
- **Memory and skills** — core, recall, and archival memory; `SKILL.md`
  skills that are hash-pinned and reviewed before activation; learning
  that proposes changes instead of applying them silently.
- **Terminal-first interface** — full-screen TUI with streaming answers,
  slash commands, session resume, and compact tool cards.
- **Phone-aware operation** — Telegram gateway with Reliable, Battery
  saver, and Mixed modes, heartbeat and cron that account for battery and
  Android process limits, structured logging, backup/restore, and
  diagnostics through `neko doctor`.

## Architecture overview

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

The gateway is the long-running process for Telegram, heartbeat, and cron,
and it holds a lock so it never runs twice. State lives in SQLite with an
intent log, so tasks can resume after the process stops or Android kills
it. Main modules in `src/`:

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

## Installation on Termux

Official releases target `aarch64`/`arm64` devices:

```sh
curl -fsSL https://raw.githubusercontent.com/daoischain-bot/nekoagent/main/install.sh | sh
```

The installer checks the ARM64 architecture, downloads the latest release
binary, requires checksum verification before installing, places the binary
at `$PREFIX/bin/neko`, creates the data directory at `~/.nekoagent` without
deleting existing data, then runs interactive setup when a terminal is
available or `neko setup --skip-all` when it is not.

Download sources can be overridden with `NEKO_RELEASE_URL` and
`NEKO_CHECKSUM_URL`. The data directory can be overridden with `NEKO_HOME`.
Obscura is optional at install time (`NEKO_OBSCURA_URL` plus its checksum);
without it, browsing falls back to Chromium or internal fetch.

## Initial setup

```sh
neko setup
```

Setup asks only for what must come from you, in two steps. Every step can
be skipped and finished later.

### 1. Provider

```text
[1/2] Provider
Base URL (Enter = skip): https://...
API key: ...
Fetching model list...
Choose main model: ...
```

- The API key is shown as typed, by design. Type it where nobody can see
  your screen.
- The model list is fetched from your provider and chosen with
  type-to-search. If fetching fails or returns nothing, the model name can
  be typed manually.
- A saved model is distinguished from a proven working model. The provider
  step only completes after a successful provider probe.
- Pressing Enter on the base URL skips the provider. The agent cannot
  think until a provider is configured, but setup and doctor still open.

### 2. Telegram

```text
[2/2] Telegram
Bot token (Enter = skip): ...
Your user ID: ...
```

- The token and user ID are only needed for the Telegram bot.
- Pressing Enter skips Telegram; the CLI still works.
- Telegram is not enabled unless the token and allowlist are complete.
- As noted above, real Telegram use on a phone is not yet validated
  end-to-end.

Everything else uses automatic defaults: the workspace is created by the
agent, tools and features follow provider and device capabilities, the
gateway uses Mixed mode, and heartbeat, cron, memory, learning, and logging
use built-in values. Advanced settings can be changed through `/settings`,
related CLI commands, or `config.toml`.

Non-interactive setup reads secrets from named environment variables and
stores them in `secrets.toml`. Do not put API keys or tokens in
`config.toml`.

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

## Terminal interface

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
- The statusline shows model, gateway mode, battery, tokens, and the
  `/over` marker when active, adapting to screen width.
- Colored rendering with resize support, a mid-line cursor editor, input
  history, slash-command autocomplete, multi-line paste, streaming
  answers, compact tool cards, and one consistent notification style.
- `NO_COLOR` is honored. Non-TTY mode uses plain text output.
- The last session resumes automatically; `/new` starts a new session.

## Provider and model support

NekoAgent has no built-in provider and no preferred gateway. Any endpoint
that speaks one of the supported protocols can be configured with your own
base URL, API key, and model:

- Four protocols: OpenAI Chat Completions, OpenAI Responses, Anthropic
  Messages, and Gemini GenerateContent.
- Multiple providers with `brain`, `judge`, `vision`, `transcription`,
  `tts`, `embedding`, and `fallback` roles.
- Streaming, tool-calling, vision, transcription, TTS, and embedding
  capabilities are capability-aware, each settable as `auto`, `true`, or
  `false`. A feature that depends on the provider only works when the
  provider actually supports it.
- Model lists are fetched from the provider; the model can be changed from
  setup, the CLI, or `/model` without deleting the session.
- Probing distinguishes saved configuration from a proven working model.
- Fallback happens only at safe boundaries, never in the middle of an
  unfinished tool call.

## Tools, memory, skills, learning, and browser

### Agent tools

- Agent loop with streaming, intent log, per-task interrupt, and state
  that resumes after the process stops or Android kills it.
- Shell, file, git, web fetch, web search, browser, MCP, LSP, subagent,
  and Termux:API tools.
- Automatic workspace at `~/.nekoagent/workspace` unless configured
  otherwise.
- Approval is bound to the displayed action. Forever permission applies to
  the exact command and can be revoked through `/permissions`.
- Tool arguments are redacted before display in the CLI or Telegram.
- Subagents only receive a restricted subset of the parent's tools.
- YAML recipes with TOML import for reusable workflows.

### Memory, skills, and learning

- Core, recall, and archival memory in Markdown plus SQLite FTS5, with
  optional provider embeddings.
- Core files whose hash changed are not loaded until reviewed and approved
  through `neko memory approve-core`.
- Memory search is limited to the owner's scope. Empty deletion is
  rejected and mass deletion requires confirmation.
- Skills are `SKILL.md` folders, hash-pinned, and go through review when
  changed. A new skill only activates after explicit approval with
  `neko skills approve <name>`.
- Learning runs outside the immediate answer path for complex, failed,
  corrected, or explicitly requested tasks. Background reflection respects
  idle state, charging, battery, and token budgets.
- Candidate code is a proposal awaiting human approval; patches, Cargo,
  and binaries are never executed automatically.
- Learning can also be triggered from chat with `/learn` or phrases such
  as `pelajari itu`. Proposals are only promoted when evaluation against
  the real proposal passes, and new skills still need human review.

### Browser

Designed browsing order:

1. Internal fetch for static pages.
2. Obscura as the intended primary browser for JavaScript and general
   interaction.
3. Headless Chromium through CDP as the second browser.
4. Firefox or an external browser as fallback when configured.

The browser has per-owner sessions, idle-close, tab limits, ephemeral
profiles by default, page snapshots, screenshots locked to the workspace,
and human handoff for CAPTCHA, 2FA, payment, or sensitive login. Only a
human can resume through `/browser resume`.

Obscura's Android binary has not yet been proven to run and pass contract
tests on a device, so treat that path as unverified until device evidence
exists. Until then, browsing may fall back to Chromium or internal fetch
and `neko doctor` reports the state.

## Telegram and gateway operation

- Telegram long polling, persistent inbox, allowlist, group policy,
  streaming status, approvals, and selected chat commands (`/model`,
  `/session`, `/over`, `/learn`, `/stop`).
- **Reliable**, **Battery saver**, and **Mixed** gateway modes; Mixed is
  the default.
- Heartbeat and cron respect battery, quiet hours, scheduler leases, the
  offline queue, and Android process limits.
- The gateway uses a lock (flock) so it never runs twice.
- Optional local web dashboard, loopback only, with token/session auth and
  CSRF protection.

Telegram support is implemented and mock-tested, but it has not yet been
validated end-to-end with a real bot on a physical phone. Treat live
Telegram operation as unverified until that test exists.

## CLI and slash-command reference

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

Chat slash commands: `/new`, `/session [id-prefix]`, `/model [name]`,
`/over [off]`, `/permissions`, `/learn`, `/status`, `/stop`, `/retry`,
`/settings`, `/skills`, `/memory`, `/cron`, `/logs`, `/doctor`,
`/browser resume`, `/exit`.

By default, risky actions ask permission in chat: allow once, allow
forever for that exact command, or reject. `/over` skips permission prompts
while active; its marker shows in the statusline, the state lives only in
the running session/process and is never saved permanently, and `/over off`
restores normal permission mode. On Telegram, `/over` applies per
authorized user.

Full details are in [docs/CLI.md](docs/CLI.md).

## Data layout and security model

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

- Secrets are separate from ordinary configuration in `secrets.toml` and
  redacted before logs and notifications, including passwords and
  passphrases.
- Risky actions ask permission unless `/over` is active or forever
  permission was granted for that exact command.
- Reading secrets through shell expansion, file sweeps, and git diffs that
  could leak secrets requires permission unless `/over` is active.
- MCP tool definitions are hash-pinned; changes freeze until manually
  unfrozen with a reviewed hash.
- Changed skills go through review and never activate on their own.
- The browser is per-owner, handoff is resumed only by a human, and
  snapshots never contain password values.
- Backup is a `tar.gz` archive with manifest and hashes; secrets are
  included only when explicitly requested, with optional passphrase
  encryption. Restore uses staging and rollback, rejects files outside the
  manifest, removes forever permissions from the archive, clears old WAL
  files, pauses cron, and never silently overwrites active secrets or
  revives archive secrets, active cron, or old queues.
- The dashboard is loopback only and requires authentication.
- Structured JSONL logging records errors from system to chat level with
  component, stable code, trace, task, and session. Raw logs are not
  printed into chat; details are available through `neko logs`.

**This is not a sandbox.** NekoAgent runs with the same Termux user
privileges as the shell and tools it invokes. Approval is an application
policy gate, not operating-system sandboxing or container isolation. Use
`/over` and forever permissions only when you trust the task and the model.

## Android behavior and operational limitations

- Termux/Android detection, battery state, wake-lock, phantom-process
  awareness, process budget, notifications, and opening URLs through
  Termux:API.
- `neko doctor` checks configuration, provider, Telegram, SQLite, storage,
  browser, Android/Termux, battery, phantom processes, update, and
  unconfigured sections. Skipped sections are reported as unconfigured,
  not disguised as success.
- Verified update design uses an Ed25519 manifest, pinned signer,
  checksum, anti-downgrade, atomic install, health check, and rollback.
  The channel and signer public key must be configured by the user before
  it can be used.
- Android can delay heartbeat/cron, kill background processes, or limit
  child processes through Doze and the phantom process killer. Gateway
  modes adapt behavior to battery and process limits, but no mode promises
  server-like always-on processes on a phone.

## Testing status and known limitations

v1.4.1 went through reproduction tests, independent review, mock-provider
PTY smoke tests, GitHub Actions, and release binary and checksum
verification. Details are in [CHECKLIST-v1.4.1.md](CHECKLIST-v1.4.1.md)
and [CHANGELOG.md](CHANGELOG.md).

- **Real Telegram has not been tested end-to-end on a phone.** Telegram
  paths are tested through code, tests, and mocks, but not yet proven
  comprehensively with a real bot and device.
- **Obscura Android has not been tested end-to-end on a phone.** The
  integration and build/spike pipeline exist, but the Obscura Android
  binary has not yet been proven to run and pass contract tests on a
  device. Until that evidence exists, browsing may fall back to Chromium
  or internal fetch and doctor reports the state.
- **Android background execution is best-effort.** Doze, process killing,
  and phantom-process limits can delay or stop heartbeat, cron, and other
  background work.
- **Approval is not OS sandboxing**, as described in the security model
  above.
- Provider-dependent features (vision, transcription, TTS, embeddings,
  tool calling) work only when the configured provider and model actually
  support them; probing reports what was proven, not what was saved.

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
- [README.id.md](README.id.md) — this document in Bahasa Indonesia.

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
workflow runs x86_64 build/tests, ARM64 cross-build, checksum, a simple
SBOM, and GitHub Releases for `v*` tags.

The separate Obscura Android pipeline is available through
`scripts/build-obscura-android.sh` and `scripts/spike-obscura.sh`. Both are
sidecar evidence gates, not proof that Obscura Android has passed on a
device.

## License

Package metadata in `Cargo.toml` declares the **MIT** license. The
repository does not yet contain a `LICENSE` file with the full license
text, so treat the exact terms as not yet fully documented here.

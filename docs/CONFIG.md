# Konfigurasi NekoAgent

Dua file di `~/.nekoagent` (override folder: env `NEKO_HOME`):

- `config.toml` — semua pengaturan non-rahasia.
- `secrets.toml` — rahasia saja, mode **0600**, format `NAMA = "nilai"`.
  Nilai juga boleh berasal dari environment variable bernama sama;
  `secrets.toml` didahulukan.

Cara termudah mengisi keduanya: `neko setup` (semua langkah bisa dilewati;
yang dilewati nonaktif dengan default aman). Contoh di bawah adalah nilai
default persis seperti yang ditulis setup.

```toml
[setup]
completed = false          # true setelah wizard selesai
skipped = []               # langkah yang dilewati dulu
# [setup.progress]         # langkah -> done|skipped (untuk melanjutkan)

[agent]
display_name = "NekoAgent"
persona = ""
language = "id"
timezone = "Asia/Jakarta"
permission_mode = "workspace"   # read-write; aksi berisiko minta izin di chat
theme = "neko"                  # neko | sakura | ocean | mono
workspace = ""                  # kosong = ~/.nekoagent/workspace
max_steps = 40
max_task_seconds = 1800
max_tokens_per_task = 400000
system_prompt_extra = ""

# Custom provider saja. Boleh lebih dari satu; peran menentukan pemakaian.
[[providers]]
name = "utama"
protocol = "openai-chat-completions"  # openai-chat-completions | openai-responses | anthropic-messages | gemini-generate-content
base_url = ""                          # mis. https://api.example.com/v1
api_key_env = "NEKO_PROVIDER_KEY"      # nama kunci di secrets.toml / env
model = ""
roles = ["brain"]                      # brain|judge|vision|transcription|tts|embedding|fallback
timeout_seconds = 180
max_retries = 2
price_input_per_mtok = 0.0
price_output_per_mtok = 0.0
# [providers.headers]                  # header non-rahasia
# secret_headers = []                  # nama header yang nilainya di secrets.toml
# quirks = []

[providers.capabilities]               # auto = diprobe, true/false = paksa
streaming = "auto"
tool_calling = "auto"
vision = "auto"
transcription = "auto"
text_to_speech = "auto"
embedding = "auto"
context_tokens = 128000

[features]
dashboard = false
heartbeat = true
learning = true
cron = true
voice = "auto"      # auto|true|false, mengikuti kemampuan provider
vision = "auto"
subagents = true
multi_agent = true

[tools]
shell = true
files = true
git = true
web_fetch = true
web_search = true
browsing = "auto"   # off|fetch|obscura|chromium|firefox|external|auto
termux_api = "auto"
mcp = true
lsp = "auto"
bash_timeout_seconds = 300
max_output_bytes = 60000

[web]
search_base_url = ""
search_api_key_env = "NEKO_SEARCH_KEY"
fetch_timeout_seconds = 30
max_fetch_bytes = 2000000
allow_private_network = false   # true membuka risiko SSRF ke LAN
user_agent = "NekoAgent/1.0 (Termux; +https://example.invalid/nekoagent)"

[browser]
primary_engine = "obscura"      # Obscura = browser utama
fallback_engine = "chromium"    # Chromium = browser kedua (CDP)
profile = "ephemeral"           # ephemeral | persistent
headless = true
cdp_transport = "pipe"          # pipe | loopback terbatas
idle_timeout_seconds = 120
max_tabs = 2
viewport = "mobile"
viewport_width = 412
viewport_height = 915
block_media = "auto"
human_handoff = true            # CAPTCHA/2FA/pembayaran ke manusia
obscura_path = ""               # kosong = cari di PATH
chromium_path = ""
firefox_path = ""
obscura_cdp_port = 0
download_max_bytes = 50000000
allow_private_network = false

[telegram]
enabled = false
token_env = "NEKO_TELEGRAM_TOKEN"
allowlist = []                  # user ID yang boleh memakai bot
group_policy = "mention"        # mention|command|all|off
group_allowlist = []
poll_timeout_seconds = 40
stream_edit_min_ms = 1200
max_download_bytes = 20000000

[power]
gateway_mode = "mixed"          # reliable (Andal) | battery_saver (Hemat) | mixed (Campuran, default)
heartbeat_min_battery = 25
heavy_work_min_battery = 40
quiet_hours = "23:00-06:30"
heartbeat_interval_seconds = 1800
process_budget = 14             # jaga di bawah batas phantom process Android
max_parallel_subagents = 2
wake_lock = "auto"              # auto|always|never

[memory]
core_max_chars = 12000
consolidation = true
embedding = "auto"

[learning]
auto_promote = true             # promosi otomatis setelah lulus eval
eval_budget_tokens = 200000
min_eval_cases = 6
candidate_build = "auto"        # auto|github-actions|local|queue
repo_path = ""

[dashboard]
enabled = false
port = 18789
token_env = "NEKO_DASHBOARD_TOKEN"

[update]
channel_url = ""                # URL manifest rilis JSON
pinned_signer_pubkey = ""       # base64 public key ed25519 signer (wajib untuk update)
auto_update = false
allow_downgrade = false

[logging]
debug = false                   # debug tidak pernah membuka redaksi secret
max_file_bytes = 5000000
keep_files = 5
retention_days = 30

[retention]
event_days = 180
trajectory_days = 90
artifact_days = 30
artifact_quota_bytes = 500000000
telemetry = false

# [[mcp_servers]]               # name, transport (stdio|http), command/args/url,
#                               # env, enabled, pinned_tools_hash, allowed_tools
# [lsp.servers]                 # bahasa -> perintah server LSP
# [[agents]]                    # profil multi-agent: name, persona, provider,
#                               # model, workspace, permission_mode, allowed_tools
[permissions]
allow = []
ask = []
deny = []
allowed_paths = []
denied_paths = []
```

## Catatan

- Kemampuan `auto` berarti: dipakai bila provider mendukungnya (hasil probe
  di-cache), dengan fallback atau antrean bila tidak. `true` memaksa,
  `false` mematikan.
- Mode gateway: **Andal** (`reliable`) wake-lock dan respons cepat;
  **Hemat** (`battery_saver`) tidur agresif; **Campuran** (`mixed`, default
  bila setup dilewati) adaptif mengikuti baterai/quiet hours.
- `neko doctor` melaporkan bagian yang belum diatur sebagai
  `belum_diatur` beserta dampak dan perbaikannya.
- Jangan menaruh API key/token di `config.toml`; gunakan `secrets.toml`.

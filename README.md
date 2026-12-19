# Cicerone

[![CI](https://github.com/Fabiett/cicerone/actions/workflows/ci.yml/badge.svg)](https://github.com/Fabiett/cicerone/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-d4a359.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-1.80%2B-orange.svg)](https://www.rust-lang.org/)

A lightweight, hardened **Rust** Telegram bot and embedded **Token Consumption Dashboard** for personal DMs, group conflict mediation, classical rhetorical personas, and strict Bring-Your-Own-Key (BYOK) multi-provider inference.

Runs cleanly on private VPSs with **zero public inbound ports** (outbound HTTPS Long Polling to Telegram + Tailscale-only web dashboard).

---

## Architecture

```mermaid
flowchart LR
    TG["Telegram Cloud API\n(api.telegram.org)"] <-->|Outbound HTTPS\nLong Polling| Bot["Cicerone Rust Binary\n(teloxide + axum)"]
    Bot -->|Per-User BYOK HTTPS| LLM["LLM Providers\n(Gemini · OpenAI · Anthropic · OpenRouter)"]
    Bot <--> DB[("SQLite (WAL)\n/data/cicerone.db\nAES-256-GCM Keys")]

    TS["Phone / Laptop\n(Tailscale Mesh)"] -->|HTTPS\ncicerone.ops.example.com| Traefik["Traefik v3\n(Tailscale-Only)"]
    Traefik -->|http://tailscale_ip:8090| Bot

    Bot -.->|Structured JSON stdout| Journald["systemd-journald"] -.-> Logs["Vector / VictoriaLogs"]
```

---

## Features

- **Direct DM, Inline Mode & Group Mediation**:
  - **Inline Bot (`@gif`-style)**: Type `@<bot_username> <prompt>` in **any** Telegram chat (even where Cicerone isn't a member) — after a 1.2s debounce, a single compact card appears and streams the formatted HTML response live in place, driven directly by your prompt (and capturing `reply_to_message` in groups where Cicerone is a member).
  - **One-shot `/ask`** (or `@mention`) gives a single clean answer without trapping you in an ongoing loop.
  - **Continuous `/chat`** starts a persistent multi-turn conversation (in DM or groups) until explicitly stopped with `/stop` (or `/chat off` / tapping **Stop Chat**).
  - **Live Token Streaming**: Streams LLM tokens via SSE across Gemini, OpenAI/OpenRouter/compat, and Anthropic, updating Telegram messages in place with throttled HTML edits (including Inline Mode) and clean overflow chunking.
  - Clean **Telegram HTML formatting** (`<b>`, `<i>`, `<code>`, `<pre>`, `<blockquote>`) converted reliably from LLM Markdown with fence-aware chunking and plain-text fallback.
  - Maintains a bounded, privacy-respecting rolling buffer of group messages with speaker and reply-chain attribution.
  - **Consent-based context expansion (`/context ask`)**: Optionally starts minimal and asks explicit permission via inline buttons (`Allow N msgs` / `Allow All` / `No Thanks`) whenever earlier group messages look relevant — including cross-group requests in private DM (verified via Telegram `getChatMember`).
  - Full mediation & debate toolkit: `/mediate`, `/verdict`, `/recap`, `/debate`, `/steelman`, `/fallacy`, and native Telegram `/poll` generation.
- **Rhetorical Personas & Intensity Dial**:
  - Built-in voices via `/style`: `cicero` (default), `plato`, `aurelius`, `aristotle`, `machiavelli`, `neutral`, plus `custom <description>`.
  - Tone intensity via `/tone`: `subtle`, `balanced`, `theatrical`.
  - Per-command inline overrides: `/ask --style plato --tone theatrical ...`.
- **Gemini-First Multi-Provider BYOK (Strict Per-User Gating)**:
  - Supports **Google Gemini** (`gemini-2.5-flash` default, `gemini-2.5-pro`, `gemini-2.5-flash-lite`, etc.), **OpenAI**, **Anthropic**, **OpenRouter**, and custom **OpenAI-compatible** endpoints (Groq, Ollama, vLLM, etc.).
  - **Live model discovery**: `/setmodel` (or `/setmodel <provider>` / `/setmodel search <keyword>`) queries your provider's live Models API and presents one-tap inline buttons to switch models.
  - **Only users who submit a personal API key** in private DM (`/setkey`) can invoke bot actions — in both DMs and groups (group invocations always use the invoking user's key).
  - Keys are encrypted at rest using **AES-256-GCM** with random 96-bit nonces and AAD bound to `(telegram_user_id, provider)`. Decrypted keys zeroize on drop and are never logged.
  - **Group leak protection**: pasting `/setkey` or API key patterns in a group triggers immediate deletion (when bot has delete rights) and a key-rotation warning without buffering.
- **Opt-In Proactive Tension Detector (`/watch`)**:
  - Strictly **OFF** by default in every group.
  - Only activates when a key-holding user runs `/watch on [minutes]`. Uses a zero-token local heuristic and posts non-intrusive inline buttons (`Mediate`, `Spot Fallacies`, `Create Poll`, `Dismiss`); clicking an action bills strictly to the clicking user's API key.
- **Token Tracking on Telegram & Embedded Web Dashboard**:
  - **On Telegram**:
    - `/usage` — your own consumption (24h / 7d / 30d / all-time, current group share, provider/model & command breakdowns).
    - `/usage @username`, `/usage <telegram_user_id>`, or replying to a user's message with `/usage` — that specific user's consumption report.
    - `/usage users [24h|7d|30d|all] [global]` — ranked per-user token consumption breakdown.
  - **Web Dashboard**: Embedded zero-CDN dark-mode UI (`axum`) on port `8080` (`/`, `/healthz`, `/api/stats/*`) tracking prompt/completion tokens, estimated USD cost, latency, error rate, time-series charts, and per-user/model/command/chat breakdowns (metadata only — zero message content stored in telemetry).
- **Privacy, Budget & Admin Controls**:
  - `/forget` clears buffered messages for a chat; `/ignoreme` opts a user out of message buffering and purges their stored messages.
  - `/setbudget <daily_tokens|off>` caps personal 24h token usage; server-side sliding-window rate limits prevent abuse.
  - **Admin Toolbox (`ADMIN_USER_ID` / `ADMIN_USER_IDS`)**: When configured, Cicerone automatically DMs every admin when it comes **online** (`🟢`) and when it goes **offline** on container stop/restart (`🔴` via `SIGTERM`/`SIGINT`), and unlocks `/admin` (interactive status panel, error logs, users/chats overview, prune, chat wipe, emergency stop-all `/chat` & `/watch`, broadcast, direct notify). Run `/myid` to see your Telegram numeric ID.

---

## Commands Reference

| Command | Scope | Requires Key? | Description |
| :--- | :--- | :---: | :--- |
| `/start`, `/help` | DM & Group | No | Onboarding guide and command reference |
| `/setkey <provider> <key> [base_url]` | **DM Only** | No | Validates & encrypts your personal API key |
| `/delkey <provider\|all>` | DM Only | No | Permanently deletes stored encrypted key(s) |
| `/setmodel [provider] [model\|search q]` | DM & Group | Yes | Queries provider API for live models (tap-to-select) or switches directly |
| `/status` | DM & Group | No | Shows active provider, masked key hint, model, persona, tone & chat mode |
| `/style [persona\|custom <desc>]` | DM & Group | Yes | Sets rhetorical persona for the current chat |
| `/tone <subtle\|balanced\|theatrical>` | DM & Group | Yes | Controls persona intensity |
| `/ask <question>` | DM & Group | Yes | One-shot answer to a single question (or `@bot <question>`) |
| `/chat [initial message]` | DM & Group | Yes | Starts continuous multi-turn conversation until `/stop` |
| `/stop` | DM & Group | No | Ends active continuous `/chat` conversation |
| `/mediate [count\|focus]` | Group | Yes | Mediates conflict fairly using attributed recent messages |
| `/verdict [topic]` | Group | Yes | Weighs group arguments and issues a reasoned ruling |
| `/recap [count]` | Group | Yes | Summarizes recent topics, stances, decisions & open dilemmas |
| `/debate [topic]` | DM & Group | Yes | Dialectical Thesis / Antithesis / Synthesis breakdown |
| `/steelman [@user\|reply]` | Group | Yes | Restates someone's argument in its strongest form |
| `/fallacy [reply]` | Group | Yes | Identifies logical fallacies with classical wit |
| `/poll [topic]` | Group | Yes | Distills competing options into a native Telegram Poll |
| `/watch <on [mins]\|off\|status>` | Group | Yes | Toggles opt-in zero-token tension detector (OFF by default) |
| `/context <auto\|ask\|off\|status>` | DM & Group | Yes | Controls whether Cicerone asks permission before pulling group messages |
| `/usage [@user\|users [range]]` | DM & Group | Self: No / Others: Yes | Token usage for yourself, a specific user, or ranked leaderboard |
| `/setbudget <daily_tokens\|off>` | DM & Group | Yes | Sets personal 24h token budget cap |
| `/forget` | DM & Group | No | Wipes buffered message history for the current chat |
| `/ignoreme` | DM & Group | No | Toggles opt-out of message buffering & purges your messages |
| `/myid` | DM & Group | No | Displays your numeric Telegram user ID and current chat ID |
| `/admin [subcmd]` | DM & Group | Admin | Interactive admin panel, errors, users/chats, prune, wipe, stopall, restart, broadcast |

---

## BotFather Setup (Groups & Inline Mode)

1. Create a bot via `@BotFather` and copy `TELEGRAM_BOT_TOKEN`.
2. **Disable Group Privacy Mode** so Cicerone can observe regular group messages for mediation, recaps, fallacies, polls, and `/watch`:
   - In `@BotFather`: `/mybots` → select your bot → **Bot Settings** → **Group Privacy** → **Turn off**.
   - If the bot was already in a group before disabling Privacy Mode, remove and re-add it so Telegram applies the change.
3. **Enable Inline Mode (`@gif`-style)** so you can invoke `@<bot_username> <question>` from any chat:
   - In `@BotFather`: `/setinline` → select your bot → set a placeholder (e.g. `Ask Cicerone anything...`).
   - Run `/setinlinefeedback` → select your bot → **`100%`** (required so Telegram notifies Cicerone to stream the answer into the chosen inline message).

---

## Environment Variables

Copy [`.env.example`](.env.example) to `.env` and configure:

| Variable | Required | Default | Description |
| :--- | :---: | :--- | :--- |
| `TELEGRAM_BOT_TOKEN` | Yes | — | Bot token from `@BotFather` |
| `CICERONE_MASTER_KEY` | Yes | — | 32-byte hex key (`openssl rand -hex 32`) for AES-256-GCM encryption |
| `DATABASE_URL` | No | `sqlite:///data/cicerone.db?mode=rwc` | SQLite connection string |
| `DASHBOARD_BIND` | No | `0.0.0.0:8080` | Bind address for embedded Axum dashboard & `/healthz` |
| `DASHBOARD_PUBLIC_URL` | No | *(empty)* | Optional URL displayed in `/usage` replies |
| `BUFFER_MAX_MESSAGES` | No | `100` | Max rolling buffered messages per group (`10..=500`) |
| `BUFFER_MAX_AGE_HOURS` | No | `24` | Max age of buffered messages before pruning (`1..=168`) |
| `RATE_LIMIT_USER_PER_MIN` | No | `10` | Per-user sliding-window requests per minute |
| `RATE_LIMIT_CHAT_PER_MIN` | No | `20` | Per-chat sliding-window requests per minute |
| `DEFAULT_DAILY_TOKEN_BUDGET` | No | `0` | Optional server-wide 24h token cap (`0` = unlimited) |
| `WATCH_COOLDOWN_MINUTES` | No | `15` | Minimum minutes between `/watch` tension nudges per group |
| `ADMIN_USER_ID` / `ADMIN_USER_IDS` | No | *(empty)* | Numeric Telegram user ID(s) receiving "bot online" startup DMs & `/admin` access |
| `LOG_FORMAT` | No | `json` | `json` (structured stdout for Vector/VictoriaLogs) or `pretty` |
| `RUST_LOG` | No | `cicerone=info,teloxide=warn` | Tracing filter directive |

---

## Local Development

```bash
cp .env.example .env
# Generate a 32-byte hex master key:
openssl rand -hex 32
# Fill TELEGRAM_BOT_TOKEN and CICERONE_MASTER_KEY in .env
mkdir -p data
cargo run
```

Open the local dashboard at `http://127.0.0.1:8080/` and check `http://127.0.0.1:8080/healthz`.

Run the test suite:

```bash
cargo test
```

---

## Containerization & Private VPS Deployment (Podman Quadlets + Tailscale Traefik)

Because Cicerone uses **outbound HTTPS Long Polling** to Telegram, your VPS requires **zero public inbound ports**.

### 1. Pull Prebuilt Image from GHCR (or Build Locally)

GitHub Actions automatically builds and publishes `ghcr.io/fabiett/cicerone:latest` (plus `sha-*` and `v*` tags) on every push to `main`:

```bash
podman pull ghcr.io/fabiett/cicerone:latest
```

Or build locally:

```bash
podman build -f Containerfile -t localhost/cicerone:local .
```

### 2. Prepare Data & Secrets on the VPS

```bash
sudo mkdir -p /opt/stacks/cicerone/data
sudo chown -R 1000:1000 /opt/stacks/cicerone/data
sudo install -m 0600 .env.example /opt/stacks/cicerone/.env
# Edit /opt/stacks/cicerone/.env with TELEGRAM_BOT_TOKEN, CICERONE_MASTER_KEY,
# and DASHBOARD_PUBLIC_URL=https://cicerone.ops.<your-domain>
```

### 3. Install Hardened Podman Quadlets & Traefik Route

Replace `<TAILSCALE_IPV4>` and `<ROOT_DOMAIN>` in `deploy/quadlet/`, then install:

```bash
sudo install -m 0644 deploy/quadlet/cicerone-isolated.network /etc/containers/systemd/
sudo install -m 0644 deploy/quadlet/cicerone.container /etc/containers/systemd/
sudo install -m 0644 deploy/quadlet/traefik-cicerone.yml /opt/stacks/traefik/dynamic/cicerone.yml

sudo systemctl daemon-reload
sudo systemctl enable --now cicerone.service
sudo journalctl -u cicerone -f
```

The container runs with `User=1000:1000`, `DropCapability=all`, `NoNewPrivileges=true`, `ReadOnly=true`, `PidsLimit=64`, `--memory=256m --cpus=0.5`, and an isolated Podman bridge network.

---

## License

Licensed under the [MIT License](LICENSE).

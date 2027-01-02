# Skein BYOM & Ollama Setup Guide

*Applies to version 3.3.0, checked January 2, 2027.*

### *Who writes the memory notes, and what it costs.*

Skein runs the full 5-hook memory pipeline (`SessionStart` → `UserPromptSubmit` → `PostToolUse` → `Stop` → `SessionEnd`) in the background. A hook only stores what happened in Skein Server's database, and a worker writes the notes one after the other, also after a restart. That means your coding agents never wait while a note is written. What the notes cost depends on who writes them: a free model on your own hardware (Ollama, LM Studio) or fixed rules use nothing of your Claude, Codex or Gemini coding plan. An API key is billed by its provider. If you let Claude Code or Codex on one of your computers write the notes (`skein runner memory on --with claude` or `--with codex`), they do count toward the limits of that plan.

---

## 1. Recommended Ollama Models by Hardware

| Hardware Profile | Recommended Model | Pull Size / VRAM | Tuning Notes |
| :--- | :--- | :--- | :--- |
| **8 GB graphics card, 12 GB of memory, or a Mac with 12 GB** | **`gemma4:e2b`** *(the setup picks it)* | ~4.6 GB | On the laptop we tested, four times as fast as `qwen3:4b`, and it invented less |
| **8 GB Dedicated / Code-Heavy** | **`qwen2.5-coder:7b`** | ~4.7 GB | Excels at git diffs, stack traces, and API schemas; set `num_ctx = 8192` to avoid CPU offload. |
| **12–16 GB+ VRAM** | **`qwen3:8b`** *(or `qwen2.5-coder:14b`)* | ~5.2–9.0 GB | Richer synthesis across multi-file refactors and long debugging sessions. |
| **Smaller computers** | **`qwen3:1.7b`** | ~1.4 GB | Notes are written in the background, so a slow model never makes an agent wait |
| **Another model for search by meaning** | **`nomic-embed-text`** | ~274 MB | Not needed: Skein has a small English model built in. Fits next to `qwen3:4b` in 8 GB VRAM. |

---

## 2. Quickstart with Host Ollama (macOS / Linux / Windows)

### Step 1: Pull your model(s)
```sh
# Recommended default
ollama pull gemma4:e2b

# Optional: code-heavy alternative
# ollama pull qwen2.5-coder:7b

# Optional: another model for search by meaning. Then switch it on in Settings, Brain, Advanced
ollama pull nomic-embed-text
```

### Step 2: Configure Shared-GPU VRAM Hygiene
On a workstation or server sharing a GPU with other workloads, configure Ollama to release VRAM automatically after idle memory flushes:

```sh
export OLLAMA_KEEP_ALIVE=3m
export OLLAMA_FLASH_ATTENTION=1
export OLLAMA_KV_CACHE_TYPE=q8_0
```

- **`OLLAMA_KEEP_ALIVE=3m`**: Keeps the model hot during active coding bursts, then frees VRAM 3 minutes after the last observation/summary.
- **`OLLAMA_FLASH_ATTENTION=1` + `OLLAMA_KV_CACHE_TYPE=q8_0`**: Cuts KV-cache VRAM footprint roughly in half so 8k–16k contexts stay 100% resident on an 8 GB GPU.

On Linux `systemd`, add these under `[Service]` via `sudo systemctl edit ollama`:
```ini
[Service]
Environment="OLLAMA_KEEP_ALIVE=3m"
Environment="OLLAMA_FLASH_ATTENTION=1"
Environment="OLLAMA_KV_CACHE_TYPE=q8_0"
```

### Step 3: Configure Skein
Run the interactive BYOM wizard:
```sh
skein init
```

Or configure `~/.skein/config.toml` directly:
```toml
[memory]
provider = "ollama"
base_url = "http://127.0.0.1:11434"
model = "qwen3:4b"
disable_thinking = true
temperature = 0.1
num_ctx = 8192
enable_vectors = false
embedding_model = "nomic-embed-text"
daily_token_cap = 250000
```

---

## 3. Why `"think": false` + Structured JSON `format` Matters

Qwen3 / Qwen3.5 models emit chain-of-thought `<think>` tokens by default, which can add 5–15 seconds of latency and break strict JSON parsers during high-frequency `PostToolUse` extraction.

Skein's Ollama worker automatically sends:
- **`"think": false`** (when `disable_thinking = true`, the default) — suppresses verbose thinking tokens for sub-second extraction.
- **`"format": { ... }`** — passes Ollama's native JSON Schema constraint so every `observations` record (`type`, `title`, `subtitle`, `facts`, `narrative`, `concepts`, `files_read`, `files_modified`) and every 5-part `session_summaries` record (`request`, `investigated`, `learned`, `completed`, `next_steps`) parses cleanly on the first try.
- **`"options": { "temperature": 0.1, "num_ctx": 8192 }`** — keeps extractions deterministic and VRAM-bounded.

### Verify Your Ollama Endpoint Manually
```sh
curl -sS http://127.0.0.1:11434/api/chat -d '{
  "model": "qwen3:4b",
  "stream": false,
  "think": false,
  "format": {
    "type": "object",
    "properties": {
      "type": {"type": "string"},
      "title": {"type": "string"},
      "facts": {"type": "array", "items": {"type": "string"}}
    },
    "required": ["type", "title", "facts"]
  },
  "options": {"temperature": 0.1, "num_ctx": 8192},
  "messages": [
    {"role": "user", "content": "Extract a structured observation: Fixed CAS revision conflict retry in task claim handler."}
  ]
}'
```

---

## 4. Skein in Docker
<a id="docker"></a>

### Give Skein an Ollama of its own
In a terminal, in the folder with Skein's `docker-compose.yml`:
```sh
docker compose --profile ollama up -d
```
In Portainer, add the variable `COMPOSE_PROFILES` with the value `ollama` to the stack and update it.

This is a download of several GB. It works next to an Ollama that you have already, because it opens no port: Ollama has no password, so only Skein Server can reach this one. Its own commands work like this: `docker compose exec ollama ollama list`.

### Or use the Ollama that runs on this computer already
**Mac and Windows with Docker Desktop:** start Ollama. Skein Server finds it at `http://host.docker.internal:11434`.

**Linux:** Ollama only listens to programs on the computer itself, and a container does not count as one. Do not set `OLLAMA_HOST=0.0.0.0`: everybody in your network could then use it, without a password. Open a door for Docker alone. systemd passes on what arrives at Docker's own address, and Ollama stays as it is:

```sh
sudo tee /etc/systemd/system/ollama-docker.socket >/dev/null <<'EOF'
[Socket]
ListenStream=172.17.0.1:11434
FreeBind=true

[Install]
WantedBy=sockets.target
EOF
sudo tee /etc/systemd/system/ollama-docker.service >/dev/null <<'EOF'
[Unit]
Requires=ollama-docker.socket

[Service]
ExecStart=/usr/lib/systemd/systemd-socket-proxyd 127.0.0.1:11434
EOF
sudo systemctl daemon-reload
sudo systemctl enable --now ollama-docker.socket
```

`172.17.0.1` is Docker's usual address. `ip -4 addr show docker0` shows yours.

If Skein Server still does not find it, a firewall is in the way. With `ufw`, let the containers through to this one port:

```sh
sudo ufw allow from 172.16.0.0/12 to 172.17.0.1 port 11434 proto tcp
```

### Then open your Skein
The last step of the setup (later: **Settings → Brain**, "Ollama", "This server") first checks what the machine can run, then finds Ollama either way, downloads a model that fits the machine, and uses it.

---

## 5. Other Supported BYOM Providers

You can switch providers anytime via `skein init`, `~/.skein/config.toml`, or **Settings → Brain** in the web page (`PATCH /api/v1/memory/config`).

There you can also paste an API key instead of setting an environment variable: it is stored encrypted and never shown again. **Effort** (`Off / Low / Medium / High`) sets how much the model thinks first. `Off` is the default, and is the fastest and cheapest.

| Provider Key | Example `base_url` | Example `model` | Notes |
| :--- | :--- | :--- | :--- |
| `ollama` | `http://127.0.0.1:11434` | `qwen3:4b` | Local, free, strict JSON schema + `"think": false` |
| `lmstudio` | `http://127.0.0.1:1234/v1` | `qwen2.5-coder-7b-instruct` | LM Studio, or any other server that speaks the OpenAI format |
| `openai` | `https://api.openai.com/v1` | `gpt-6-luna` | Set `OPENAI_API_KEY` env var |
| `gemini` | `https://generativelanguage.googleapis.com` | `gemini-2.5-flash-lite` | Set `GEMINI_API_KEY` env var |
| `openrouter` | `https://openrouter.ai/api/v1` | `anthropic/claude-haiku-5.5` | Set `OPENROUTER_API_KEY` env var |
| `opencode` | `https://opencode.ai/inference/openai/v1` | `glm-5.3-flash` | Set `OPENCODE_API_KEY` env var |
| `anthropic` | `https://api.anthropic.com` | `claude-haiku-5-5` | Separate pay-as-you-go API key (`ANTHROPIC_API_KEY`) |
| `deterministic` | *(none)* | `rule-based` | Tier-0 zero-LLM heuristic extractor (0 GPU, 0 API cost) |

> **Check that a local model or fixed rules spend nothing of your coding plan:** open your Skein (`http://127.0.0.1:8787`) or query `GET /api/v1/metrics` and look for:
> - `"primary_quota_mem_tokens": 0`
> - `"buckets.byom_memory_offload"` increments on every summarized session.

---

More: [all guides](./README.md), [command reference](./COMMANDS.md), [settings reference](./SETTINGS.md), [troubleshooting](./TROUBLESHOOTING.md), [glossary](./GLOSSARY.md).

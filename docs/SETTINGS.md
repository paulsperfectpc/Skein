# Settings reference

*Applies to version 3.3.0, checked January 2, 2027.*

These are the settings of Skein Server, the program that you start with `skein up` or with Docker. A space on Skein Cloud is set up for you. There you change what the Settings pages of the app show.

## Where a setting comes from

Skein Server reads its settings when it starts. Four places count, and a later one wins over an earlier one:

1. The defaults that are built in. The table at the end lists them.
2. The settings file `~/.skein/config.toml`. `skein up --config <file>` reads another file. A sample is in [`config/skein.example.toml`](../config/skein.example.toml).
3. Environment variables. With Docker you write them into a file named `.env` next to `docker-compose.yml` and run `docker compose up -d`.
4. What you changed in the app under Settings: the size of the storage, how long a parked long text is kept, how long a conversation stays open, and the message limits. Your Skein saves these, so a restart keeps them.

Three settings also change from a terminal while Skein Server runs:

```sh
skein config set scratch.max_size 25GiB
skein config set memory.model qwen3:4b
skein config set security.mode strict
```

## The settings people change

| Setting | What it does | When to change it |
| :--- | :--- | :--- |
| `hub.http_addr` | The address and port Skein Server listens on. | Port 8787 is taken. For one start, `skein up --port 9000` does the same. |
| `hub.data_dir` | The folder with the database and the files. | You want the data on another disk. |
| `scratch.max_size` | The size of the file storage. The smallest is 256 MiB. | Skein refuses a file with `507 ERR:STORAGE_FULL`. Easier in the app: Settings, Storage. |
| `scratch.max_file_size` | The largest single file. Skein Server needs about this much memory while such a file moves. | Your files are larger, and the computer has the memory for it. |
| `scratch.default_ttl_secs` | How long a long text that an agent parked is kept. Your files never expire. | Agents look for parked texts that are gone. |
| `memory.provider`, `memory.base_url`, `memory.model` | Which AI model writes the memory notes. | Easier in the app: Settings, Brain. The details are in [`OLLAMA_SETUP.md`](./OLLAMA_SETUP.md). |
| `memory.ignore_tools`, `memory.ignore_globs` | Tool calls and file names that never go into a memory note. | You have more files that no note should name. |
| `wire.max_msgs_per_5min`, `wire.max_tokens_per_hour`, `wire.cooldown_secs` | How much one agent may write to the others. | Agents hit the limit in normal work. Easier in the app: Settings, Message limits. |
| `hub.conversation_idle_hours` | Hours until an open conversation of an agent ends by itself. 0 means never. | Agents forget a conversation too early, or keep it too long. |
| `security.mode` | `strict` asks everybody to sign in. `open` is the old way without sign-in and is only for tests on your own computer. | Leave it on `strict`. |

Leave the other settings in the table below as they are, unless a guide tells you otherwise.

## Other environment variables

These have no line in the settings file.

| Variable | What it does |
| :--- | :--- |
| `SKEIN_HOME` | Skein's home folder on this computer instead of `~/.skein`. |
| `SKEIN_SETUP_CODE` | A setup code of your choice instead of the one Skein Server writes to its log. |
| `SKEIN_PUBLIC_URL` | The public address of your Skein, when none is set under Settings, Access from outside. |
| `SKEIN_RECOVERY_KEY` | Start Skein Server once with your recovery key when its own key is lost. |
| `SKEIN_KEY_DIR` | The folder for Skein Server's own key. Keep it apart from the data. |
| `SKEIN_HTTP_PORT` | Docker only: the port on your computer. `127.0.0.1:8787` keeps it away from the network, for a proxy or a tunnel on the same machine. |
| `COMPOSE_PROFILES` | Docker only: `ollama` starts an Ollama next to Skein Server. |
| `OPENAI_API_KEY`, `GEMINI_API_KEY`, `ANTHROPIC_API_KEY`, `OPENROUTER_API_KEY`, `OPENCODE_API_KEY` | The key of a paid AI model that writes the memory notes. You can also enter it under Settings, Brain. |
| `SKEIN_VERSION`, `SKEIN_INSTALL_DIR` | For the install line: another version, or another folder for the program. |

## Every setting and its default

This table is written by the program itself. A test fails when it no longer matches the code.

<!-- written by the program: start -->

| Setting in `config.toml` | Default | Environment variable |
| :--- | :--- | :--- |
| `hub.conversation_idle_hours` | `8` |  |
| `hub.data_dir` | `"~/.skein/hub"` | `SKEIN_DATA_DIR` |
| `hub.http_addr` | `"0.0.0.0:8787"` | `SKEIN_HTTP_ADDR` |
| `hub.manage_local_nats` | `true` |  |
| `hub.nats_token` | not set | `SKEIN_NATS_TOKEN` |
| `hub.nats_token_file` | not set | `SKEIN_NATS_TOKEN_FILE` |
| `hub.nats_url` | `"nats://127.0.0.1:4222"` | `SKEIN_NATS_URL` |
| `hub.web_dir` | not set | `SKEIN_WEB_DIR` |
| `memory.api_key_env` | not set |  |
| `memory.base_url` | `"http://127.0.0.1:11434"` | `SKEIN_MEMORY_BASE_URL` |
| `memory.computer` | not set |  |
| `memory.daily_token_cap` | `250000` |  |
| `memory.disable_thinking` | `true` |  |
| `memory.embedding_model` | `"nomic-embed-text"` |  |
| `memory.enable_vectors` | `false` |  |
| `memory.ignore_globs` | `[".env",".env.*","*.pem","*.key","id_rsa*"]` |  |
| `memory.ignore_tools` | `["pwd","ls"]` |  |
| `memory.model` | `"qwen3:4b"` | `SKEIN_MEMORY_MODEL` |
| `memory.num_ctx` | `8192` |  |
| `memory.provider` | `"ollama"` | `SKEIN_MEMORY_PROVIDER` |
| `memory.reasoning_effort` | `"off"` | `SKEIN_MEMORY_EFFORT` |
| `memory.temperature` | `0.1` |  |
| `scratch.compression` | `"zstd"` |  |
| `scratch.default_ttl_secs` | `259200` | `SKEIN_SCRATCH_TTL_SECS` |
| `scratch.dir` | not set | `SKEIN_SCRATCH_DIR` |
| `scratch.max_file_size` | `"100MB"` | `SKEIN_SCRATCH_MAX_FILE_SIZE` |
| `scratch.max_size` | `"2GiB"` | `SKEIN_SCRATCH_MAX_SIZE` |
| `security.api_key_header` | `"X-Skein-Key"` |  |
| `security.audit_jsonl` | `false` |  |
| `security.device_fp_header` | `"X-Device-FP"` |  |
| `security.hmac_window_secs` | `60` |  |
| `security.mode` | `"strict"` | `SKEIN_SECURITY_MODE` |
| `security.require_hmac` | `false` |  |
| `wire.auto_spill` | `true` | `SKEIN_AUTO_SPILL` |
| `wire.cooldown_secs` | `60` |  |
| `wire.default_tier` | `"T1"` | `SKEIN_WIRE_TIER` |
| `wire.max_msgs_per_5min` | `15` |  |
| `wire.max_tokens_per_hour` | `2500` |  |

<!-- written by the program: end -->

---

More: [all guides](./README.md), [command reference](./COMMANDS.md), [troubleshooting](./TROUBLESHOOTING.md), [glossary](./GLOSSARY.md).

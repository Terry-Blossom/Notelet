[English](README.md) | [日本語](README.ja.md)

# Notelet

Notelet is a local-first note app for recording, transcription, AI summaries, and organizing notes. On desktop, it can record microphone and system audio. Transcription can use local models, explicitly configured cloud APIs, or Notelet-Server ASR. Notes are stored in SQLite, with optional cross-device sync through Cloudflare D1 or a self-hosted Notelet-Server over Tailscale.

Notelet does not join meetings as a bot. The UI is available in English and Japanese, with English as the initial language.

## Screenshots

![Home](docs/screenshots/home.png)

![Note details](docs/screenshots/note-summary.png)

![In-note chat](docs/screenshots/note-chat-popup.png)

![Cross-note chat](docs/screenshots/chat.png)

![AI settings](docs/screenshots/settings-llm.png)

## Features

- **Recording**: Select the microphone, system audio, or both. Recording supports pause/resume, input-level monitoring, and a global shortcut. Available audio inputs depend on the OS and device configuration.
- **Transcription**: Local Whisper.cpp and Parakeet / Qwen3-ASR models through sherpa-onnx. Install the runtime and models from Settings. Cloud and remote transcription supports OpenAI, Google Cloud Speech-to-Text, Google AI Studio, Groq, Deepgram, StepFun, Soniox, and self-hosted Notelet-Server ASR. Enable and configure a provider to use it; supported services can also transcribe during recording.
- **Notes and AI**: Edit transcripts, handwritten notes, summaries, decisions, and action items. Use summary presets, chat about notes with source-linked answers, and play back recordings.
- **LLM providers**: OpenAI, Anthropic, Google Gemini, OpenAI-compatible APIs (such as OpenRouter), and Ollama. Ollama uses a locally running LLM server.
- **Import and export**: Import Granola CSV / JSON / Markdown / ZIP files. Export Obsidian-compatible Markdown ZIP files and create or restore JSON backups.
- **Integrations**: ICS calendars, filing action items as GitHub Issues / Linear / Jira issues, Slack Incoming Webhooks, and generic webhooks.
- **Cross-device sync**: Configure Cloudflare D1 or a Notelet-Server URL (Tailscale / self-hosted) as the sync destination. With Notelet-Server v0.3.0+, sync adds `sync_seq` incremental tracking, `manifest` checks, empty-transcript overwrite protection, and revision history. The app remains fully local when sync is not configured.

## Supported platforms and packages

| Platform | Package | Notes |
|---|---|---|
| Windows x64 | Setup EXE | Microphone and WASAPI audio inputs |
| macOS Apple Silicon / Intel | DMG | System-audio recording may require a virtual audio device |
| Linux x86_64 | AppImage / Debian package | Depends on available microphone and audio-monitor inputs |
| Android arm64-v8a | APK | Local ASR is unavailable. Android 10+ can capture system audio after permission is granted |

Download installers from [GitHub Releases](../../releases). The Android APK includes arm64-v8a only; armeabi-v7a / x86 / x86_64 are not included.

## Getting started

1. Download and install the package for your platform from Releases.
2. In **Settings → Speech Recognition**, choose a language, ASR engine, and model. For local ASR, install the required runtime and model from the same screen. On Android, configure a cloud ASR provider or Notelet-Server ASR.
3. To use AI summaries or chat, configure a provider, model, and any required API key in **Settings → AI**. For Ollama, start an Ollama server separately.
4. For cross-device sync, open **Settings → Sync**, choose Cloudflare D1 or Notelet-Server, enter the required fields, and test the connection.

## Data and privacy

- The note database is stored at `Notelet/notelet.db` in the OS application-data directory. Recordings and models are stored in the app data directory as well.
- Set `NOTELET_DATA_DIR` to change the app data location.
- API keys and other credentials are stored in the OS credential store or encrypted storage.
- Local ASR and Ollama can process audio or LLM requests locally. When cloud ASR, cloud LLMs, Cloudflare D1 sync, or Notelet-Server sync/ASR are enabled, the audio, text, or note data needed for those operations is sent to the selected service. Review each service's terms and privacy policy.

## MCP server

`mcp-server/index.mjs` is a read-only MCP server for Node.js 24 (recommended) or 22+. It reads `notelet.db` in the app data directory when present, otherwise falls back to legacy `notelet_data.json`. Override paths with `NOTELET_DB_PATH` or `NOTELET_DATA_PATH`.

## Development

### Requirements

- Node.js 24 (recommended to match CI)
- Rust stable
- Platform-specific Tauri build dependencies
- Linux (Debian / Ubuntu): `libwebkit2gtk-4.1-dev libappindicator3-dev librsvg2-dev patchelf libasound2-dev libssl-dev libsecret-1-dev`

### Commands

```bash
npm ci
npm run tauri dev

# Frontend build, tests, and type check
npm run build
npm test
npm run check:ui

# Rust tests
cargo test --manifest-path src-tauri/Cargo.toml --lib

# Desktop release build
npx tauri build

# Android APK (arm64-v8a; requires Android SDK / NDK / JDK 17+)
npx tauri android build --apk --target aarch64
```

## Architecture

- `src/`: React 19 / TypeScript UI, screen components, and import/export
- `src-tauri/`: Tauri v2 / Rust audio, ASR (including Soniox and Notelet-Server), AI, SQLite storage, integrations, and Cloudflare D1 / Notelet-Server (Tailscale) sync
- `mcp-server/`: Read-only MCP server
- `.github/workflows/`: Build/test CI and release automation

## Limitations

- Local speech-recognition engines are unavailable on Android. System-audio capture requires Android 10+ and OS permission.
- macOS system-audio recording may require a virtual audio device such as BlackHole and appropriate input/output configuration.
- The MCP server requires Node.js 22+ (`node:sqlite`) to read the live SQLite database; older Node versions need a JSON export via `NOTELET_DATA_PATH`.
- Notelet does not provide server-side SSO, SCIM, or centralized administration.

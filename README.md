[English](README.md) | [日本語](README.ja.md)

# Notelet

Notelet is a local-first note app for recording, transcription, AI summaries, and organizing notes. On desktop, it can record microphone and system audio. Transcription can use local models or explicitly configured cloud APIs. Notes are stored in SQLite, with optional cross-device sync through Cloudflare D1.

Notelet does not join meetings as a bot. The UI is available in English and Japanese, with English as the initial language.

## Screenshots

![Home](docs/screenshots/home.png)

![Note details](docs/screenshots/note-summary.png)

![In-note chat](docs/screenshots/note-chat-popup.png)

![Cross-note chat](docs/screenshots/chat.png)

![AI settings](docs/screenshots/settings-llm.png)

## Features

- **Recording**: Select the microphone, system audio, or both. Recording supports pause/resume, input-level monitoring, and a global shortcut. Available audio inputs depend on the OS and device configuration.
- **Transcription**: Local Whisper.cpp and Parakeet / Qwen3-ASR models through sherpa-onnx. Install the runtime and models from Settings. Cloud transcription supports OpenAI, Google Cloud Speech-to-Text, Google AI Studio, Groq, Deepgram, and StepFun. Enable and configure a provider to use it; supported services can also transcribe during recording.
- **Notes and AI**: Edit transcripts, handwritten notes, summaries, decisions, and action items. Use summary presets, chat about notes with source-linked answers, and play back recordings.
- **LLM providers**: OpenAI, Anthropic, Google Gemini, OpenAI-compatible APIs (such as OpenRouter), and Ollama. Ollama uses a locally running LLM server.
- **Import and export**: Import Granola CSV / JSON / Markdown / ZIP files and read-only imports from Notion. Export Obsidian-compatible Markdown ZIP files and create or restore JSON backups.
- **Integrations**: ICS calendars, filing action items as GitHub Issues / Linear / Jira issues, Slack Incoming Webhooks, and generic webhooks.
- **Cross-device sync**: Configure Cloudflare D1 as the sync destination. You provide the Cloudflare account, database, and API token. The app remains local when sync is not configured.

## Supported platforms and packages

| Platform | Package | Notes |
|---|---|---|
| Windows x64 | Setup EXE | Microphone and WASAPI audio inputs |
| macOS Apple Silicon / Intel | DMG | System-audio recording may require a virtual audio device |
| Linux x86_64 | AppImage / Debian package | Depends on available microphone and audio-monitor inputs |
| Android arm64-v8a / armeabi-v7a | APK | Local ASR is unavailable. Android 10+ can capture system audio after permission is granted |

Download installers from [GitHub Releases](../../releases). The Android universal APK includes arm64-v8a and armeabi-v7a only; x86 / x86_64 are not included.

## Getting started

1. Download and install the package for your platform from Releases.
2. In **Settings → Speech Recognition**, choose a language, ASR engine, and model. For local ASR, install the required runtime and model from the same screen. On Android, configure a cloud ASR provider.
3. To use AI summaries or chat, configure a provider, model, and any required API key in **Settings → AI**. For Ollama, start an Ollama server separately.
4. For cross-device sync, select Cloudflare D1 in **Settings → Sync**, enter the Account ID, Database ID, and API Token, and test the connection.

## Data and privacy

- The note database is stored at `Notelet/notelet.db` in the OS application-data directory. Recordings and models are stored in the app data directory as well.
- Set `NOTELET_DATA_DIR` to change the app data location. Migration from legacy KoeNote data is supported.
- API keys and other credentials are stored in the OS credential store or encrypted storage.
- Local ASR and Ollama can process audio or LLM requests locally. When cloud ASR, cloud LLMs, or Cloudflare D1 sync are enabled, the audio, text, or note data needed for those operations is sent to the selected service. Review each service's terms and privacy policy.

## MCP server

`mcp-server/index.mjs` is a read-only MCP server that runs on Node.js 18 or later. It does not read the current app database (`notelet.db`); it reads data in the `notelet_data.json` format. To use it, set `NOTELET_DATA_PATH` to a compatible JSON file. The MCP configuration shown in Settings does not provide direct access to SQLite notes.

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

# Android APK (requires Android SDK / NDK / JDK 17+)
npx tauri android build --apk --target aarch64 --target armv7
```

## Architecture

- `src/`: React 19 / TypeScript UI, screen components, and import/export
- `src-tauri/`: Tauri v2 / Rust audio, ASR, AI, SQLite storage, integrations, and Cloudflare D1 sync
- `mcp-server/`: Read-only MCP server
- `.github/workflows/`: Build/test CI and release automation

## Limitations

- Local speech-recognition engines are unavailable on Android. System-audio capture requires Android 10+ and OS permission.
- macOS system-audio recording may require a virtual audio device such as BlackHole and appropriate input/output configuration.
- The MCP server does not read the current SQLite database; it can only use a compatible JSON data file.
- Notelet does not provide server-side SSO, SCIM, or centralized administration.

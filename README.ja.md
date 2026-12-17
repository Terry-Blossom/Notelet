[English](README.md) | [日本語](README.ja.md)

# Notelet

Notelet は、録音・文字起こし・AI による要約とノート整理を行うローカルファーストのノートアプリです。デスクトップではマイクやシステム音声を録音でき、文字起こしにはローカルモデル、設定したクラウド API、または Notelet-Server ASR を選べます。ノートは SQLite に保存し、必要に応じて Cloudflare D1 またはセルフホストの Notelet-Server（Tailscale 経由）を使って端末間で同期できます。

会議に Bot として参加するアプリではありません。UI は日本語・英語に対応し、初期設定は英語です。

## スクリーンショット

![ホーム画面](docs/screenshots/home.png)

![ノート詳細](docs/screenshots/note-summary.png)

![ノート内チャット](docs/screenshots/note-chat-popup.png)

![ノート横断チャット](docs/screenshots/chat.png)

![AI 設定](docs/screenshots/settings-llm.png)

## 主な機能

- **録音**: マイク、システム音声、または両方を選択して録音。一時停止・再開、入力レベル表示、グローバルショートカットに対応します。利用できる音声入力は OS とデバイスの設定によって異なります。
- **文字起こし**: Whisper.cpp、sherpa-onnx を使う Parakeet / Qwen3-ASR のローカルモデルに対応。実行エンジンとモデルは設定画面から導入できます。クラウド・リモート音声認識は OpenAI、Google Cloud Speech-to-Text、Google AI Studio、Groq、Deepgram、StepFun、Soniox、およびセルフホストの Notelet-Server ASR に対応し、明示的に有効化して設定した場合に利用できます。対応サービスでは録音中の逐次文字起こしも行います。
- **ノートと AI**: 文字起こし、手入力メモ、要約、決定事項、アクション項目を編集・整理できます。AI 要約プリセット、ノートに関するチャット、引用元へ移動できる回答、音声の再生にも対応します。
- **LLM 接続先**: OpenAI、Anthropic、Google Gemini、OpenAI 互換 API（OpenRouter など）、Ollama。Ollama はローカルの LLM サーバーを利用します。
- **インポートとエクスポート**: Granola の CSV / JSON / Markdown / ZIP、Obsidian 形式の Markdown ZIP 出力、JSON バックアップの作成・復元に対応します。
- **連携**: 任意の ICS カレンダー、GitHub Issues / Linear / Jira へのアクション項目の起票、Slack Incoming Webhook と汎用 Webhook を利用できます。
- **端末間同期**: Cloudflare D1 または Notelet-Server（Tailscale / 自前ホスト）を同期先に設定できます。Notelet-Server v0.3.0 以降との同期では `sync_seq` 差分追跡・`manifest` 照合・空文字起こし上書き保護・リビジョン履歴に対応します。同期を設定しない場合はローカルで利用できます。

## 対応環境と配布形式

| 環境 | 配布形式 | 備考 |
|---|---|---|
| Windows x64 | セットアップ EXE | マイクと WASAPI 音声入力 |
| macOS Apple Silicon / Intel | DMG | システム音声の録音には仮想オーディオデバイス等の設定が必要な場合があります |
| Linux x86_64 | AppImage / Debian パッケージ | 利用可能なマイク・音声モニター入力に依存します |
| Android arm64-v8a | APK | ローカル ASR は利用できません。Android 10 以降では権限の許可後にシステム音声キャプチャも利用できます |

インストーラーは [GitHub Releases](../../releases) からダウンロードできます。Android 版 APK は arm64-v8a のみを収録し、armeabi-v7a / x86 / x86_64 は対象外です。

## 初回セットアップ

1. お使いの環境に合うビルドを Releases からダウンロードしてインストールします。
2. **設定 → 音声認識**で認識言語、ASR エンジン、モデルを選びます。ローカル ASR では、必要な実行エンジンとモデルを同画面から導入してください。Android ではクラウド ASR または Notelet-Server ASR を設定します。
3. AI 要約やチャットを使う場合は、**設定 → AI** でプロバイダー、モデル、必要な API キーを設定します。Ollama を選ぶ場合は、別途 Ollama サーバーを起動してください。
4. 端末間同期が必要な場合は **設定 → 同期** で Cloudflare D1 または Notelet-Server を選び、必要な項目を登録して接続を確認します。

## データとプライバシー

- ノートのデータベースは OS のアプリケーションデータ領域にある `Notelet/notelet.db` に保存されます。録音ファイルやモデルもアプリのデータ領域に保存されます。
- `NOTELET_DATA_DIR` 環境変数でアプリデータの保存先を変更できます。
- API キーなどの資格情報は OS の資格情報ストアまたは暗号化ストレージに保存されます。
- ローカル ASR と Ollama を選べば、音声認識や LLM 処理をローカルで実行できます。クラウド ASR、クラウド LLM、Cloudflare D1 同期、または Notelet-Server（同期 / ASR）を有効にした場合、処理に必要な音声・テキスト・ノートデータが選択したサービスへ送信されます。各サービスの利用条件とプライバシーポリシーを確認してください。

## MCP サーバーについて

`mcp-server/index.mjs` は Node.js 24（推奨）または 22 以降で動作する読み取り専用 MCP サーバーです。アプリデータ内の `notelet.db` を優先して読み取り、無い場合は従来の `notelet_data.json` にフォールバックします。`NOTELET_DB_PATH` または `NOTELET_DATA_PATH` でパスを上書きできます。

## 開発

### 必要なツール

- Node.js 24（CI と同じバージョンを推奨）
- Rust stable
- Tauri v2 の各 OS 向けビルド依存関係
- Linux (Debian / Ubuntu): `libwebkit2gtk-4.1-dev libappindicator3-dev librsvg2-dev patchelf libasound2-dev libssl-dev libsecret-1-dev`

### コマンド

```bash
npm ci
npm run tauri dev

# フロントエンドのビルド、テスト、型チェック
npm run build
npm test
npm run check:ui

# Rust のテスト
cargo test --manifest-path src-tauri/Cargo.toml --lib

# デスクトップ向けリリースビルド
npx tauri build

# Android APK（arm64-v8a、Android SDK / NDK / JDK 17 以降が必要）
npx tauri android build --apk --target aarch64
```

## アーキテクチャ

- `src/`: React 19 / TypeScript の UI、画面コンポーネント、インポート・エクスポート処理
- `src-tauri/`: Tauri v2 / Rust の音声、ASR（Soniox・Notelet-Server を含む）、AI、SQLite ストレージ、連携、Cloudflare D1 / Notelet-Server（Tailscale）同期
- `mcp-server/`: 読み取り専用 MCP サーバー
- `.github/workflows/`: ビルド・テスト CI とリリース作成

## 制限事項

- Android ではローカル音声認識エンジンを利用できません。システム音声キャプチャは Android 10 以降が対象で、OS の権限が必要です。
- macOS のシステム音声録音には、BlackHole などの仮想オーディオデバイスと適切な入出力設定が必要になる場合があります。
- MCP サーバーが SQLite を読むには Node.js 22 以降（`node:sqlite`）が必要です。それ未満の Node では JSON エクスポート（`NOTELET_DATA_PATH`）を使ってください。
- Notelet が提供するサーバー側の SSO、SCIM、集中管理機能はありません。

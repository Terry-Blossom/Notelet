export const dict: Record<string, string> = {
  // Settings navigation
  AIモデル: 'AI models',
  データ管理: 'Data',
  一般: 'General',
  'ショートカット・再生': 'Shortcuts & playback',
  設定メニュー: 'Settings menu',

  // Microphone test / audio status
  'マイクテスト失敗: {0}': 'Microphone test failed: {0}',
  'マイク入力元の更新に失敗しました: {0}': 'Failed to refresh microphone inputs: {0}',
  設定を保存しました: 'Settings saved',
  'APIキーを保存し、クラウド音声認識を有効化しました': 'API key saved and cloud speech recognition enabled',
  'APIキーを暗号化して保存しました': 'API key encrypted and saved',
  'APIキーの保存に失敗しました: {0}': 'Failed to save API key: {0}',
  'クラウド API 利用概算': 'Estimated cloud API usage',
  '記録されたリクエストから概算コストを表示します（ベンダー請求とは一致しません）。':
    'Estimated costs from recorded requests (may differ from vendor billing).',
  '累計（推定）': 'Total (est.)',
  ASR: 'ASR',
  LLM: 'LLM',
  '直近の利用推移': 'Recent usage trend',
  'カスタム API エンドポイント（ASR・任意）': 'Custom API endpoint (ASR, optional)',
  'カスタム API エンドポイント（LLM・任意）': 'Custom API endpoint (LLM, optional)',
  '接続先からモデル一覧を取得': 'Fetch models from endpoint',
  '既定モデルを使用': 'Use default model',
  '取得した ASR モデル': 'Fetched ASR models',
  '取得した LLM モデル': 'Fetched LLM models',
  '{0} 件の ASR モデルを取得しました': 'Fetched {0} ASR models',
  '{0} 件の LLM モデルを取得しました': 'Fetched {0} LLM models',
  'Granola などの外部ノートアプリからのデータ取り込みを行います。':
    'Import data from external note apps such as Granola.',
  '録音音声を軽量化しました': 'Recording audio compressed',
  'JSON バックアップを復元・マージしました': 'JSON backup restored and merged',
  '全ノートを消去しました': 'All notes erased',

  // Sync settings
  同期: 'Sync',
  'ローカルの SQLite に保存しつつ、選択したクラウド DB で端末間同期を行います。':
    'Notes are saved locally in SQLite and synced across devices via the selected cloud DB.',
  クラウド同期設定: 'Cloud sync settings',
  同期プロバイダ: 'Sync provider',
  '同期なし（この端末のみ）でもすべての機能を利用できます。':
    'All features work even with sync off (this device only).',
  'なし（この端末のみ）': 'None (this device only)',
  'アカウント ID': 'Account ID',
  'データベース ID': 'Database ID',
  'API トークン': 'API Token',
  設定済み: 'Configured',
  '設定済み（変更する場合のみ入力）': 'Configured (enter only to change)',
  クラウドのみモード: 'Cloud-only mode',
  '同期済みのノートの本文をローカルに保持せず、閲覧時にクラウドから読み込みます。':
    'Do not keep synced note bodies locally; load them from the cloud when opened.',
  同期設定を保存しました: 'Sync settings saved',
  接続に成功しました: 'Connection succeeded',
  同期が完了しました: 'Sync completed',
  今すぐ同期: 'Sync now',
  同期ステータス: 'Sync status',
  '最終同期時刻:': 'Last synced:',
  'セルフホストサーバー (Notelet-Server)': 'Self-hosted server (Notelet-Server)',
  'セルフホストサーバー URL (Notelet-Server)': 'Self-hosted server URL (Notelet-Server)',
  'Tailscale・LAN・Caddy・Nginx・Cloudflare Tunnel など経由で接続できるセルフホスト Notelet-Server の URL を入力します。':
    'Enter the URL of a self-hosted Notelet-Server reachable via Tailscale, LAN, Caddy, Nginx, or Cloudflare Tunnel.',
  '「設定 ＞ 同期 ＞ セルフホストサーバー (Notelet-Server)」に登録したサーバーURLとトークンを使用します。':
    'Uses the server URL and token registered under Settings → Sync → Self-hosted server (Notelet-Server).',
  'サーバーバージョン:': 'Server version:',
  'プロトコル:': 'Protocol:',
  '認証:': 'Auth:',
  'ノート件数:': 'Notes:',
  'v1 互換': 'v1 compatible',
  認証あり: 'Required',
  認証不要: 'Not required',
  診断と復旧: 'Diagnostics & recovery',
  リアルタイム接続中: 'Realtime connected',
  再接続中: 'Reconnecting',
  オフライン: 'Offline',
  'v1 互換（ポーリング）': 'v1 compatible (polling)',
  'Outbox 待機:': 'Outbox pending:',
  'リトライ待ち:': 'Outbox retrying:',
  '競合件数:': 'Conflicts:',
  '{0} 件の競合を解決': 'Resolve {0} conflict(s)',
  '最新シーケンス:': 'Last server seq:',
  強制フル再同期: 'Force full resync',
  失敗を再試行: 'Retry failed',
  エラーログをコピー: 'Copy error log',
  エラーログをコピーしました: 'Copied redacted error log',
  'クリップボードへのコピーに失敗しました': 'Failed to copy to clipboard',
  '強制フル再同期を開始・完了しました': 'Full resync completed',
  '失敗した同期の再試行を実行しました': 'Retried failed sync items',

  // ASR models
  '高精度・推奨': 'High accuracy · Recommended',
  '最高精度 (FP16)': 'Best accuracy (FP16)',
  上位モデル: 'Higher-tier model',
  '軽量・省メモリ': 'Lightweight · low memory',
  '日本語対応・推奨': 'Japanese support · Recommended',
  '中英特化（日本語時は3-Maxへ自動切替）': 'Chinese/English focused (switches to 3-Max for Japanese)',
  '多言語対応・自動判定': 'Multilingual · auto-detect',
  クラウドAPI: 'Cloud API',
  リアルタイム対応: 'Live support',
  ダウンロード: 'Download',
  使用中: 'In use',
  選択する: 'Select',
  'モデル容量 {0}MB': 'Model size {0} MB',
  'メモリ目安 {0}MB': 'Memory ~{0} MB',
  キー保存済み: 'Key saved',
  キー未設定: 'No key set',
  '{0}（更新する場合のみ入力）': '{0} (enter only to update)',
  '{0} を入力': 'Enter {0}',
  '確認中...': 'Checking...',
  接続テスト: 'Test connection',
  'OpenAI互換 API Key': 'OpenAI-compatible API Key',

  // ASR tab headings
  '音声認識 (ASR) モデル': 'Speech recognition (ASR) models',
  'エンジン別にカテゴリ分けされています。用途に合わせて選択してください。':
    'Models are grouped by engine. Choose the one that fits your use.',
  'ASRモデルが未選択です。利用するモデルを選択してください。': 'No ASR model selected. Choose a model to use.',
  '認識言語（全モデル共通）': 'Recognition language (all models)',
  'リアルタイム文字起こしを有効にする': 'Enable live transcription',
  'ON: 録音中に 1 セッション WebSocket でリアルタイム文字起こし（完了後の二重送信なし）。OFF: 非リアルタイム（録音停止後にまとめて文字起こし）。':
    'ON: Transcribe live over a single WebSocket session while recording (no duplicate upload when done). OFF: Transcribe once after recording stops.',
  '日本語 (ja)': 'Japanese (ja)',
  '英語 (en)': 'English (en)',
  自動判定: 'Auto-detect',
  'ローカル文字起こしで簡易話者分離を行う（無音の間隔と疑問文から話者A/Bを推定）':
    'Estimate speakers in local transcription (infers speaker A/B from silence gaps and questions)',
  'マイク入力テスト & 音量バランス': 'Microphone test & level balance',
  '録音前にマイクの反応と、マイク／PC音声（両方録音時）の音量倍率を確認・調整できます':
    'Check microphone response and mic/system audio gain (when recording both) before recording',
  'テストを停止': 'Stop test',
  'マイクをテスト': 'Test microphone',
  マイク入力元: 'Microphone input',
  '既定のマイク (自動)': 'Default microphone (auto)',
  マイク入力元を再読み込み: 'Reload microphone inputs',
  'テスト中 {0}s': 'Testing {0}s',
  '入力なし/極小': 'No/very low input',
  正常に検出: 'Detected',
  'マイク音量倍率: {0}x': 'Mic gain: {0}x',
  'システム音声倍率: {0}x': 'System audio gain: {0}x',
  音声認識エンジンカテゴリ: 'Speech recognition engine categories',
  'クラウド API ({0})': 'Cloud API ({0})',

  // Local runtimes
  'whisper.cpp 実行エンジン': 'whisper.cpp runtime',
  導入済み: 'Installed',
  未導入: 'Not installed',
  '導入中 ({0}%)': 'Installing ({0}%)',
  'GPU/OpenBLAS版へ更新・再導入': 'Update/reinstall GPU/OpenBLAS build',
  ワンクリック導入: 'One-click install',
  'GPU アクセラレータを有効にする（CUDA / Metal・エラー時は自動でCPUへフォールバック）':
    'Enable GPU acceleration (CUDA / Metal; falls back to CPU on error)',
  '検出: {0}': 'Detected: {0}',
  実行バイナリのパスを手動で指定する: 'Specify the executable path manually',
  '例: {0}': 'e.g. {0}',
  'sherpa-onnx 実行エンジン': 'sherpa-onnx runtime',
  '実行エンジン（sherpa-onnx-offline）': 'Runtime (sherpa-onnx-offline)',
  '設定済み: {0}': 'Configured: {0}',
  'Qwen3-ASR は Parakeet と共通の sherpa-onnx-offline 実行エンジンが必要です':
    'Qwen3-ASR needs the sherpa-onnx-offline runtime shared with Parakeet',

  // Cloud ASR
  'クラウド音声認識の使い方（3ステップ）': 'Using cloud speech recognition (3 steps)',
  '① 下のスイッチを ON（または下のAPIキーを保存すると自動ON） → ② 使いたいサービスのAPIキーを保存 → ③「選択する」をクリック':
    '① Turn on the switch below (saving an API key below also turns it on) → ② Save the API key for the service you want → ③ Click "Select"',
  'クラウド音声認識を有効にする': 'Enable cloud speech recognition',
  '有効時のみ、選択したクラウドAPIへ音声を送信します（録音中は約3秒ごとにリアルタイム文字起こし、停止時に全体で最終確定します）':
    'Audio is sent to the selected cloud API only when enabled (realtime transcription about every 3 seconds while recording, finalized on stop)',

  // LLM tab
  'エージェント (LLM) 設定': 'Agent (LLM) settings',
  '要約・チャット検索・ノート操作エージェントで使用するプロバイダーを選択してください（音声ファイルは送信されません）。':
    'Choose the provider used for summaries, chat search, and note actions (audio files are never sent).',
  LLMプロバイダー選択: 'Select LLM provider',
  'OpenAI互換 (OpenRouter等)': 'OpenAI-compatible (OpenRouter etc.)',
  'ローカル Ollama': 'Local Ollama',
  オフ: 'Off',
  'AI機能はオフになっています。チャット画面ではノート内のキーワード検索結果が表示されます。':
    'AI features are off. Chat shows keyword search results from your notes.',
  'ベース URL': 'Base URL',
  'LM Studio (ローカル)': 'LM Studio (local)',
  'Ollama エンドポイント URL': 'Ollama endpoint URL',
  モデル名: 'Model name',
  '例: openai/gpt-4o-mini / google/gemini-2.5-flash': 'e.g. openai/gpt-4o-mini / google/gemini-2.5-flash',
  モデル名を入力: 'Enter a model name',
  保存済み: 'Saved',
  未設定: 'Not set',
  '保存済み（更新する場合のみ新しいキーを入力）': 'Saved (enter a new key only to update)',
  'APIキーを入力（入力後に保存を押してください）': 'Enter API key (press Save after entering)',

  // Custom prompt
  '独自ルール・カスタムプロンプト（事前設定可）': 'Custom rules & prompt (can be set in advance)',
  'AIプロバイダー設定前でも事前にルールを保存できます。要約・チャット実行時に毎回適用されます。':
    'You can save rules before configuring an AI provider. They apply to every summary and chat run.',
  '独自ルール・カスタムプロンプト': 'Custom rules & prompt',
  '例: 回答は常に結論から箇条書きで記述してください。専門用語には簡単な補足を添えてください。':
    'e.g. Always lead with the conclusion in bullet points. Add a brief note for technical terms.',

  // Summary presets
  '要約プリセットの作成・編集': 'Create & edit summary presets',
  'ノートの要約生成時に選べるプリセットを自由に作成・編集できます。':
    'Create and edit the presets you can choose from when summarizing notes.',
  新しいプリセット: 'New preset',
  'summaryフィールドには「## 概要」「## 重要ポイント」「## ネクストアクション」の見出しを使って整理してください。':
    'Organize the summary field with the headings "## Overview", "## Key points", and "## Next actions".',
  プリセットを追加: 'Add preset',
  デフォルトに戻す: 'Reset to defaults',
  'プリセット名 ({0})': 'Preset name ({0})',
  プリセット名: 'Preset name',
  既定のプリセット: 'Default preset',
  既定にする: 'Make default',
  '{0}を削除': 'Delete {0}',
  'プリセット指示 ({0})': 'Preset instructions ({0})',
  '要約の構成やフォーマットの指示を入力...': 'Enter instructions for summary structure and format...',

  // Shortcuts / appearance
  ショートカットキー: 'Keyboard shortcuts',
  'どのアプリを開いていても録音や音声入力を呼び出せます。': 'Trigger recording or voice typing from any app.',
  '録音開始 / 停止': 'Start / stop recording',
  '音声入力 (Voice Typing)': 'Voice typing',
  '外観・通知・音声再生設定': 'Appearance, notifications & playback',
  カラーテーマ: 'Color theme',
  ライト: 'Light',
  ダーク: 'Dark',
  OS設定に合わせる: 'Match system',
  'カレンダー予定の開始前に録音リマインダーを表示する': 'Show a recording reminder before calendar events start',
  '無音スキップ機能を有効にする（クラウド送信時の無音トリミング・再生時早送り）':
    'Enable silence skipping (trims silence sent to the cloud; fast-forwards during playback)',
  '録音中の通知': 'Recording notification',
  '録音中は文字起こしを通知バーに常時表示します。':
    'While recording, the transcript stays visible in the notification bar.',
  'ロック画面に文字起こし内容を表示': 'Show transcript on lock screen',
  'OFF のときはロック画面に「録音中」だけを表示します（既定 OFF）。':
    'When off, only "Recording" is shown on the lock screen (default off).',
  '録音中のライブアラート': 'Live alert while recording',
  '録音中に他アプリの上部へ波形と経過時間を常時表示します（既定 OFF）。':
    'While recording, a waveform and elapsed time stay on top of other apps (default off).',
  '表示をタップすると展開し、一時停止・再開・停止を操作できます。':
    'Tap it to expand and pause, resume or stop the recording.',
  'この端末の Android バージョンではフローティング表示に対応していません。':
    'This Android version does not support the floating alert.',
  'オーバーレイ権限が必要です': 'Overlay permission required',
  '「他のアプリの上に重ねて表示」を許可するとアイランドが表示されます。':
    'Allow "Display over other apps" to show the island.',
  '権限を許可する': 'Grant permission',

  // Storage
  ストレージ管理: 'Storage',
  '録音ファイルの容量管理・軽量化やデータの暗号化・バックアップを管理します。':
    'Manage recording size and compression, plus encryption and backups.',
  ストレージ使用状況: 'Storage usage',
  保存フォルダを開く: 'Open storage folder',
  '{0} 件の録音を軽量化しました（-{1}）': 'Compressed {0} recordings (-{1})',
  'すべての録音ファイルは既に最適化されています': 'All recording files are already optimized',
  '軽量化中...': 'Compressing...',
  '録音音声を軽量化（容量圧縮）': 'Compress recording audio',
  '録音音声: {0} ({1}件)': 'Recording audio: {0} ({1} files)',
  'ローカルモデル: {0}': 'Local models: {0}',
  '保持する音声ファイルを AES-256-GCM で暗号化する': 'Encrypt retained audio files with AES-256-GCM',
  '文字起こし完了後に保持音声を削除する（テキストのみ保存）':
    'Delete retained audio after transcription (keep text only)',
  '全データをJSONエクスポート': 'Export all data as JSON',
  'Markdown / Obsidian 一括エクスポート (ZIP)': 'Bulk export Markdown / Obsidian (ZIP)',
  'JSON バックアップから復元': 'Restore from JSON backup',
  全ノートを初期化: 'Reset all notes',
  消去を確定: 'Confirm erase',
  キャンセル: 'Cancel',

  // Import
  データインポート: 'Import data',
  'Notion や Granola などの外部ノートアプリからのデータ取り込みを行います。':
    'Import data from external note apps such as Notion and Granola.',
  'Notion から取り込む': 'Import from Notion',
  '既存の Notion データベースまたはページからノートを取り込みます。読み取り専用のため、Notion には書き込みません。':
    'Import notes from an existing Notion database or page. Read-only — nothing is written to Notion.',
  'Notion トークン': 'Notion token',
  '内部インテグレーショントークン（空欄なら保存済みトークンを使用）':
    'Internal integration token (leave blank to use saved token)',
  'Notion 検索キーワード': 'Notion search query',
  'データベース名またはページ名で検索（空欄で一覧取得）':
    'Search by database or page name (leave blank to list all)',
  '検索中...': 'Searching...',
  検索: 'Search',
  '取り込み対象のデータベースまたはページが見つかりませんでした。':
    'No databases or pages found to import.',
  取り込み対象一覧: 'Import targets',
  データベース: 'Database',
  ページ: 'Page',
  '取り込み中...': 'Importing...',
  取り込みを実行: 'Run import',
  '取り込み完了: 新規 {0} 件 / 更新 {1} 件 / スキップ {2} 件 / 失敗 {3} 件':
    'Import complete: {0} imported / {1} updated / {2} skipped / {3} failed',
  'Notion から {0} 件のノートを取り込みました': 'Imported {0} notes from Notion',

  // App updates
  アプリ更新: 'App updates',
  'GitHub Releases から最新バージョンを確認してワンクリックで更新できます。':
    'Check the latest version on GitHub Releases and update in one click.',
  '現在のバージョン:': 'Current version:',
  最新リリースを確認: 'Check for latest release',
  '新しいバージョン v{0} が利用可能です': 'Version v{0} is available',
  '最新の状態です (v{0})': 'Up to date (v{0})',
  'ダウンロード中 ({0}%)': 'Downloading ({0}%)',
  '更新中...': 'Updating...',
  'v{0} に今すぐアップデート': 'Update to v{0} now',
  リリースページを開く: 'Open release page',
  'この形式（deb など）ではアプリ内で自動更新できません。リリースページから新しいパッケージを入れてください。':
    'This format (deb, etc.) cannot auto-update in the app. Install the new package from the release page.',

  // Settings hierarchy headings & sections (#110)
  基本設定: 'Basic settings',
  モデル選択: 'Model selection',
  '高度な音声・認識設定（音量倍率・GPU・話者分離・手動パス）':
    'Advanced audio & ASR settings (gain, GPU, diarization, manual paths)',
  '高度な AI カスタマイズ（カスタムプロンプト・要約プリセット）':
    'Advanced AI customization (custom prompt & summary presets)',
  '高度な再生・通知設定（リマインダー・無音スキップ）':
    'Advanced playback & reminder settings (reminders & silence skip)',
  '高度なデータ管理（暗号化・バックアップ・初期化）':
    'Advanced data management (encryption, backup & reset)',
  '外観・言語': 'Appearance & language',
  'マイク入力レベル': 'Microphone input level',
  '検出ライン': 'Detection threshold',
};

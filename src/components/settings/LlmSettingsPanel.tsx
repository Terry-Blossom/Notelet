import React, { useState } from 'react';
import { Key, Plus, Trash2 } from 'lucide-react';
import {
  AppSettings,
  DEFAULT_SUMMARY_PRESETS,
  SecretStatus,
  SummaryPreset,
} from '../../types';
import {
  apiListLlmModels,
  apiTestLlmConnection,
  isTauriRuntime,
} from '../../lib/tauri';
import { sanitizeUserErrorText } from '../../lib/format';
import { t } from '../../i18n';

export interface LlmSettingsPanelProps {
  settings: AppSettings;
  secretStatus: SecretStatus | null;
  secretInputs: Record<string, string>;
  setSecretInputs: React.Dispatch<React.SetStateAction<Record<string, string>>>;
  onUpdate: (patch: Partial<AppSettings>) => void;
  onSaveKey: (keyName: string) => Promise<void>;
  flash: (msg: string) => void;
}

export const LlmSettingsPanel: React.FC<LlmSettingsPanelProps> = ({
  settings,
  secretStatus,
  secretInputs,
  setSecretInputs,
  onUpdate,
  onSaveKey,
  flash,
}) => {
  const [remoteLlmModels, setRemoteLlmModels] = useState<string[]>([]);
  const [testingProvider, setTestingProvider] = useState<string | null>(null);
  const [testFeedback, setTestFeedback] = useState<Record<string, { ok: boolean; msg: string }>>({});

  const activeLlmSecretMeta =
    settings.llm_provider === 'openai'
      ? {
          key: 'llm_openai_api_key',
          label: 'OpenAI API Key',
          saved: secretStatus?.llm_openai_api_key || secretStatus?.openai_api_key,
        }
      : settings.llm_provider === 'openai_compatible'
      ? {
          key: 'llm_openai_compatible_api_key',
          label: t('OpenAI互換 API Key'),
          saved:
            secretStatus?.llm_openai_compatible_api_key ||
            secretStatus?.llm_openai_api_key ||
            secretStatus?.openai_api_key,
        }
      : settings.llm_provider === 'anthropic'
      ? { key: 'llm_anthropic_api_key', label: 'Anthropic API Key', saved: secretStatus?.llm_anthropic_api_key }
      : settings.llm_provider === 'gemini'
      ? { key: 'llm_gemini_api_key', label: 'Gemini API Key', saved: secretStatus?.llm_gemini_api_key }
      : null;

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: '20px' }}>
      <div>
        <h2 className="section-title">{t('エージェント (LLM) 設定')}</h2>
        <p className="text-muted" style={{ margin: '4px 0 0' }}>
          {t('要約・チャット検索・ノート操作エージェントで使用するプロバイダーを選択してください（音声ファイルは送信されません）。')}
        </p>
      </div>

      <div className="category-tabs" role="tablist" aria-label={t('LLMプロバイダー選択')}>
        {(
          [
            { id: 'openai_compatible', label: t('OpenAI互換 (OpenRouter等)') },
            { id: 'openai', label: 'OpenAI' },
            { id: 'gemini', label: 'Google Gemini' },
            { id: 'anthropic', label: 'Anthropic' },
            { id: 'ollama', label: t('ローカル Ollama') },
            { id: 'none', label: t('オフ') },
          ] as const
        ).map((p) => (
          <button
            key={p.id}
            type="button"
            className={`category-tab ${settings.llm_provider === p.id ? 'active' : ''}`}
            onClick={() => {
              const patch: Partial<AppSettings> = { llm_provider: p.id };
              const curModel = (settings.llm_model || '').trim();
              const defaultModelsByProvider: Record<string, string> = {
                openai: 'gpt-6.2-sol',
                openai_compatible: 'openai/gpt-6.2-sol',
                gemini: 'gemini-3.8-flash',
                anthropic: 'claude-sonnet-5-5',
                ollama: 'qwen3:8b',
              };
              const knownDefaults = new Set([
                'gpt-6.2-sol',
                'gpt-6.2-astra',
                'gpt-5.4',
                'gpt-4o-mini',
                'gpt-4o',
                'openai/gpt-6.2-sol',
                'openai/gpt-4o-mini',
                'gemini-3.8-flash',
                'gemini-3.5-flash-lite',
                'gemini-2.5-flash',
                'gemini-2.5-pro',
                'claude-sonnet-5-5',
                'claude-haiku-5-5',
                'claude-opus-5-5',
                'claude-3-5-sonnet-latest',
                'claude-3-5-haiku-latest',
                'qwen3:8b',
                'gemma3:4b',
                'llama3.3',
                'qwen2.5:7b',
                'llama3.2',
              ]);
              if (p.id === 'ollama') {
                if (
                  !settings.llm_endpoint ||
                  settings.llm_endpoint.includes('openrouter.ai') ||
                  settings.llm_endpoint.includes('groq.com')
                ) {
                  patch.llm_endpoint = 'http://localhost:11434';
                }
                if (!curModel || knownDefaults.has(curModel) || curModel.includes('/')) {
                  patch.llm_model = defaultModelsByProvider.ollama;
                }
              } else if (p.id === 'openai_compatible') {
                if (!settings.llm_endpoint || settings.llm_endpoint === 'http://localhost:11434') {
                  patch.llm_endpoint = 'https://openrouter.ai/api/v1';
                }
                if (!curModel || knownDefaults.has(curModel)) {
                  patch.llm_model = defaultModelsByProvider.openai_compatible;
                }
              } else if (p.id in defaultModelsByProvider) {
                if (!curModel || knownDefaults.has(curModel) || curModel.includes('/') || curModel.includes(':')) {
                  patch.llm_model = defaultModelsByProvider[p.id];
                }
              }
              onUpdate(patch);
            }}
          >
            {p.label}
          </button>
        ))}
      </div>

      {settings.llm_provider === 'none' ? (
        <div className="surface-subtle">
          <p className="text-secondary" style={{ margin: '0px' }}>
            {t('AI機能はオフになっています。チャット画面ではノート内のキーワード検索結果が表示されます。')}
          </p>
        </div>
      ) : (
        <div className="surface-card" style={{ display: 'flex', flexDirection: 'column', gap: '16px' }}>
          {settings.llm_provider === 'openai_compatible' && (
            <div style={{ display: 'flex', flexDirection: 'column', gap: '8px' }}>
              <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', flexWrap: 'wrap', gap: '8px' }}>
                <label className="text-muted">{t('ベース URL')}</label>
                <div style={{ display: 'flex', gap: '4px', flexWrap: 'wrap' }}>
                  <button
                    type="button"
                    className="chip-filter"
                    onClick={() => onUpdate({ llm_endpoint: 'https://openrouter.ai/api/v1' })}
                  >
                    OpenRouter
                  </button>
                  <button
                    type="button"
                    className="chip-filter"
                    onClick={() => onUpdate({ llm_endpoint: 'https://api.groq.com/openai/v1' })}
                  >
                    Groq
                  </button>
                  <button
                    type="button"
                    className="chip-filter"
                    onClick={() => onUpdate({ llm_endpoint: 'http://localhost:1234/v1' })}
                  >
                    {t('LM Studio (ローカル)')}
                  </button>
                </div>
              </div>
              <input
                type="url"
                className="input"
                placeholder="https://openrouter.ai/api/v1"
                value={settings.llm_endpoint}
                onChange={(e) => onUpdate({ llm_endpoint: e.target.value })}
              />
            </div>
          )}

          {settings.llm_provider === 'ollama' && (
            <div style={{ display: 'flex', flexDirection: 'column', gap: '8px' }}>
              <label className="text-muted">{t('Ollama エンドポイント URL')}</label>
              <input
                type="url"
                className="input"
                placeholder="http://localhost:11434"
                value={settings.llm_endpoint}
                onChange={(e) => onUpdate({ llm_endpoint: e.target.value })}
              />
            </div>
          )}

          {(settings.llm_provider === 'openai' ||
            settings.llm_provider === 'gemini' ||
            settings.llm_provider === 'anthropic') && (
            <div style={{ display: 'flex', flexDirection: 'column', gap: '8px' }}>
              <label className="text-muted">{t('カスタム API エンドポイント（LLM・任意）')}</label>
              <input
                type="url"
                className="input"
                value={settings.llm_endpoint}
                onChange={(e) => onUpdate({ llm_endpoint: e.target.value })}
                placeholder={
                  settings.llm_provider === 'openai'
                    ? 'https://api.openai.com/v1'
                    : settings.llm_provider === 'gemini'
                      ? 'https://generativelanguage.googleapis.com/v1beta'
                      : 'https://api.anthropic.com/v1'
                }
              />
            </div>
          )}

          <div style={{ display: 'flex', flexDirection: 'column', gap: '8px' }}>
            <label className="text-muted">{t('使用モデル（接続先ごとに1つ）')}</label>
            <input
              type="text"
              className="input"
              value={settings.llm_model}
              onChange={(e) => onUpdate({ llm_model: e.target.value })}
              placeholder={
                settings.llm_provider === 'openai_compatible'
                  ? t('例: openai/gpt-6.2-sol / google/gemini-3.8-flash')
                  : t('任意のモデルIDを直接入力可能')
              }
            />
          </div>

          {activeLlmSecretMeta && (
            <div style={{ display: 'flex', flexDirection: 'column', gap: '8px' }}>
              <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
                <label className="text-muted">{activeLlmSecretMeta.label}</label>
                <span className={`status-chip ${activeLlmSecretMeta.saved ? 'ok' : 'warn'}`}>
                  {activeLlmSecretMeta.saved ? t('保存済み') : t('未設定')}
                </span>
              </div>
              <div style={{ display: 'flex', gap: '8px', flexWrap: 'wrap' }}>
                <input
                  type="password"
                  className="input"
                  style={{ flex: '1 1 200px', minWidth: 0 }}
                  placeholder={
                    activeLlmSecretMeta.saved
                      ? t('保存済み（更新する場合のみ新しいキーを入力）')
                      : t('APIキーを入力（入力後に保存を押してください）')
                  }
                  value={secretInputs[activeLlmSecretMeta.key] || ''}
                  onChange={(e) =>
                    setSecretInputs((p) => ({
                      ...p,
                      [activeLlmSecretMeta.key]: e.target.value,
                    }))
                  }
                  onBlur={() => {
                    if ((secretInputs[activeLlmSecretMeta.key] || '').trim()) {
                      void onSaveKey(activeLlmSecretMeta.key);
                    }
                  }}
                />
                <button
                  type="button"
                  className="btn btn-primary"
                  onClick={() => onSaveKey(activeLlmSecretMeta.key)}
                >
                  <Key size={14} strokeWidth={1.5} />
                  {t('保存')}
                </button>
                {isTauriRuntime() && (
                  <button
                    type="button"
                    className="btn btn-secondary"
                    disabled={testingProvider === 'llm'}
                    onClick={async () => {
                      setTestingProvider('llm');
                      try {
                        const msg = await apiTestLlmConnection();
                        setTestFeedback((p) => ({ ...p, llm: { ok: true, msg } }));
                      } catch (e) {
                        setTestFeedback((p) => ({
                          ...p,
                          llm: { ok: false, msg: sanitizeUserErrorText(e) },
                        }));
                      } finally {
                        setTestingProvider(null);
                      }
                    }}
                  >
                    {testingProvider === 'llm' ? t('確認中...') : t('接続テスト')}
                  </button>
                )}
                {isTauriRuntime() && (
                  <button
                    type="button"
                    className="btn btn-secondary"
                    onClick={async () => {
                      try {
                        const list = await apiListLlmModels();
                        setRemoteLlmModels(list);
                        flash(t('{0} 件の LLM モデルを取得しました', [list.length]));
                      } catch (e) {
                        flash(sanitizeUserErrorText(e));
                      }
                    }}
                  >
                    {t('接続先からモデル一覧を取得')}
                  </button>
                )}
              </div>
              {remoteLlmModels.length > 0 && (
                <select
                  className="input"
                  aria-label={t('取得した LLM モデル')}
                  value={settings.llm_model}
                  onChange={(e) => onUpdate({ llm_model: e.target.value })}
                >
                  {remoteLlmModels.map((id) => (
                    <option key={id} value={id}>
                      {id}
                    </option>
                  ))}
                </select>
              )}
              {testFeedback['llm'] && (
                <div
                  className={`status-chip ${testFeedback['llm'].ok ? 'ok' : 'danger'}`}
                  style={{ alignSelf: 'flex-start', height: 'auto', padding: '4px 12px', whiteSpace: 'normal' }}
                >
                  {testFeedback['llm'].msg}
                </div>
              )}
            </div>
          )}

        </div>
      )}

      <details className="settings-advanced">
        <summary className="settings-advanced-summary">
          {t('高度な AI カスタマイズ（カスタムプロンプト・要約プリセット）')}
        </summary>
        <div className="settings-advanced-body">
          <div className="settings-group-card">
            <label className="settings-row-title">
              {t('独自ルール・カスタムプロンプト（事前設定可）')}
            </label>
            <p className="text-muted" style={{ margin: 0 }}>
              {t('AIプロバイダー設定前でも事前にルールを保存できます。要約・チャット実行時に毎回適用されます。')}
            </p>
            <textarea
              aria-label={t('独自ルール・カスタムプロンプト')}
              className="textarea"
              rows={3}
              placeholder={t('例: 回答は常に結論から箇条書きで記述してください。専門用語には簡単な補足を添えてください。')}
              value={settings.llm_custom_prompt || ''}
              onChange={(e) => onUpdate({ llm_custom_prompt: e.target.value })}
            />
          </div>

          {(() => {
            const presets: SummaryPreset[] =
              settings.summary_presets && settings.summary_presets.length > 0
                ? settings.summary_presets
                : DEFAULT_SUMMARY_PRESETS;
            const updatePresets = (nextPresets: SummaryPreset[], nextActiveId?: string) => {
              onUpdate({
                summary_presets: nextPresets,
                ...(nextActiveId ? { active_template_id: nextActiveId } : {}),
              });
            };
            return (
              <div className="settings-group-card">
                <div className="row-between row-wrap">
                  <div>
                    <strong className="settings-row-title">{t('要約プリセットの作成・編集')}</strong>
                    <p className="text-muted" style={{ margin: '2px 0 0' }}>
                      {t('ノートの要約生成時に選べるプリセットを自由に作成・編集できます。')}
                    </p>
                  </div>
                  <div className="row-center">
                    <button
                      type="button"
                      className="btn btn-secondary btn-sm"
                      onClick={() => {
                        const newPreset: SummaryPreset = {
                          id: `custom-${Date.now()}`,
                          name: t('新しいプリセット'),
                          prompt: t('summaryフィールドには「## 概要」「## 重要ポイント」「## ネクストアクション」の見出しを使って整理してください。'),
                        };
                        updatePresets([...presets, newPreset]);
                      }}
                    >
                      <Plus size={13} strokeWidth={1.75} />
                      {t('プリセットを追加')}
                    </button>
                    <button
                      type="button"
                      className="btn btn-ghost btn-sm"
                      onClick={() => updatePresets(DEFAULT_SUMMARY_PRESETS, 'standard')}
                    >
                      {t('デフォルトに戻す')}
                    </button>
                  </div>
                </div>

                <div className="stack-sm">
                  {presets.map((preset) => {
                    const isDefault = (settings.active_template_id || 'standard') === preset.id;
                    return (
                      <div
                        key={preset.id}
                        className="surface-subtle stack-sm"
                      >
                        <div className="row-center row-wrap">
                          <input
                            type="text"
                            aria-label={t('プリセット名 ({0})', [preset.name])}
                            className="input input-sm flex-1-min"
                            style={{ minWidth: '160px' }}
                            value={preset.name}
                            placeholder={t('プリセット名')}
                            onChange={(e) => {
                              const next = presets.map((p) =>
                                p.id === preset.id ? { ...p, name: e.target.value } : p
                              );
                              updatePresets(next);
                            }}
                          />
                          <button
                            type="button"
                            className={`chip-filter btn-sm ${isDefault ? 'active' : ''}`}
                            onClick={() => onUpdate({ active_template_id: preset.id })}
                          >
                            {isDefault ? t('既定のプリセット') : t('既定にする')}
                          </button>
                          {presets.length > 1 && (
                            <button
                              type="button"
                              className="btn btn-ghost btn-icon"
                              aria-label={t('{0}を削除', [preset.name])}
                              style={{ color: 'var(--danger)' }}
                              onClick={() => {
                                const next = presets.filter((p) => p.id !== preset.id);
                                const nextActive = isDefault ? next[0]?.id : undefined;
                                updatePresets(next, nextActive);
                              }}
                            >
                              <Trash2 size={13} strokeWidth={1.75} />
                            </button>
                          )}
                        </div>
                        <textarea
                          aria-label={t('プリセット指示 ({0})', [preset.name])}
                          className="textarea"
                          rows={2}
                          value={preset.prompt}
                          placeholder={t('要約の構成やフォーマットの指示を入力...')}
                          onChange={(e) => {
                            const next = presets.map((p) =>
                              p.id === preset.id ? { ...p, prompt: e.target.value } : p
                            );
                            updatePresets(next);
                          }}
                        />
                      </div>
                    );
                  })}
                </div>
              </div>
            );
          })()}
        </div>
      </details>
    </div>
  );
};

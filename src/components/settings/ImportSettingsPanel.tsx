import React from 'react';
import { Folder, Note } from '../../types';
import { GranolaImportCard } from '../GranolaImportCard';
import { t } from '../../i18n';

export interface ImportSettingsPanelProps {
  folders: Folder[];
  notes: Note[];
  onImportNotes: (notes: Note[]) => Promise<void>;
}

export const ImportSettingsPanel: React.FC<ImportSettingsPanelProps> = ({ folders, notes, onImportNotes }) => (
  <div style={{ display: 'flex', flexDirection: 'column', gap: '20px' }}>
    <div>
      <h2 className="section-title">{t('データインポート')}</h2>
      <p className="text-muted" style={{ margin: '4px 0 0' }}>
        {t('Granola などの外部ノートアプリからのデータ取り込みを行います。')}
      </p>
    </div>
    <GranolaImportCard folders={folders} existingNotes={notes} onImportNotes={onImportNotes} />
  </div>
);
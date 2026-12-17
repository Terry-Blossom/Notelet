import React from 'react';
import { BookOpen, Link2, Settings, Upload } from 'lucide-react';
import { t } from '../i18n';
import { NavView } from './constants';

export interface MobileMoreSheetProps {
  open: boolean;
  view: NavView;
  onNavigate: (view: NavView) => void;
  onOpenSettings: () => void;
  onClose: () => void;
}

export const MobileMoreSheet: React.FC<MobileMoreSheetProps> = ({
  open,
  view,
  onNavigate,
  onOpenSettings,
  onClose,
}) => {
  if (!open) return null;

  return (
    <div className="mobile-more-backdrop" onClick={onClose}>
      <div
        className="mobile-more-sheet"
        role="dialog"
        aria-label={t('その他のメニュー')}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="mobile-more-grid">
          {(
            [
              { id: 'upload', label: t('アップロード'), icon: Upload },
              { id: 'dictionary', label: t('辞書'), icon: BookOpen },
              { id: 'integrations', label: t('連携'), icon: Link2 },
            ] as const
          ).map((item) => {
            const Icon = item.icon;
            return (
              <button
                key={item.id}
                type="button"
                className={`mobile-more-item ${view === item.id ? 'active' : ''}`}
                onClick={() => {
                  onNavigate(item.id);
                  onClose();
                }}
              >
                <Icon size={20} strokeWidth={1.5} />
                <span>{item.label}</span>
              </button>
            );
          })}
          <button
            type="button"
            className="mobile-more-item"
            onClick={() => {
              onOpenSettings();
              onClose();
            }}
          >
            <Settings size={20} strokeWidth={1.5} />
            <span>{t('設定')}</span>
          </button>
        </div>
      </div>
    </div>
  );
};

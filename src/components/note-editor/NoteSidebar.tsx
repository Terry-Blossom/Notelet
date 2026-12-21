import React, { useState } from 'react';
import { ChevronDown, FileText, Folder as FolderIcon, Loader2, Plus } from 'lucide-react';
import { Folder, Note } from '../../types';
import { formatFolderName } from '../../lib/format';
import { t } from '../../i18n';

interface NoteSidebarProps {
  drawerOpen: boolean;
  onSetDrawerOpen: (open: boolean) => void;
  sidebarFolders: Folder[];
  notesByFolder: Map<string, Note[]>;
  viewingFolderId: string | null;
  onSetViewingFolderId: (folderId: string | null) => void;
  activeNoteId: string;
  recordingNoteId: string | null;
  isRecording: boolean;
  onSelectNote?: (noteId: string) => void;
  onCreateNoteInFolder?: (folderId: string) => void;
  onSaveFolder?: (folder: Folder) => Promise<void>;
  onOpenNoteContextMenu: (menu: { noteId: string; x: number; y: number }) => void;
}

export const NoteSidebar: React.FC<NoteSidebarProps> = ({
  drawerOpen,
  onSetDrawerOpen,
  sidebarFolders,
  notesByFolder,
  viewingFolderId,
  onSetViewingFolderId,
  activeNoteId,
  recordingNoteId,
  isRecording,
  onSelectNote,
  onCreateNoteInFolder,
  onSaveFolder,
  onOpenNoteContextMenu,
}) => {
  const [expandedFolders, setExpandedFolders] = useState<Record<string, boolean>>({});
  const [newSpaceName, setNewSpaceName] = useState('');

  return (
    <>
      {/* Mobile drawer backdrop */}
      <div
        className={`note-sidebar-backdrop ${drawerOpen ? 'open' : ''}`}
        onClick={() => onSetDrawerOpen(false)}
        aria-hidden="true"
      />

      {/* Sidebar (272px): Parent Folder (Space) -> Child File (Note) Tree */}
      <aside
        id="note-list-drawer"
        className={`note-sidebar ${drawerOpen ? 'drawer-open' : ''}`}
        aria-label={t('スペース')}
      >
        <div className="note-sidebar-heading">
          <FolderIcon size={16} strokeWidth={1.75} aria-hidden="true" />
          <span className="note-sidebar-heading-text">{t('スペースとノート')}</span>
        </div>

        <nav className="note-sidebar-list" aria-label={t('スペース一覧')}>
          {sidebarFolders.map((f) => {
            const childNotes = notesByFolder.get(f.id) ?? [];
            const isExpanded = expandedFolders[f.id] ?? true;
            const isFolderActive = viewingFolderId === f.id;
            return (
              <div key={f.id} style={{ display: 'flex', flexDirection: 'column', gap: '4px' }}>
                <div
                  className={`note-sidebar-item ${isFolderActive ? 'selected' : ''}`}
                  style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', paddingRight: '8px' }}
                >
                  <button
                    type="button"
                    onClick={() => {
                      setExpandedFolders((prev) => ({
                        ...prev,
                        [f.id]: viewingFolderId === f.id ? !(prev[f.id] ?? true) : true,
                      }));
                      onSetViewingFolderId(f.id);
                      onSetDrawerOpen(false);
                    }}
                    style={{
                      display: 'flex',
                      alignItems: 'center',
                      gap: '8px',
                      flex: 1,
                      minWidth: 0,
                      textAlign: 'left',
                      fontWeight: 600,
                    }}
                    title={t('{0}（スペースを開く）', [formatFolderName(f.name)])}
                  >
                    <ChevronDown
                      size={14}
                      strokeWidth={1.75}
                      style={{
                        transform: isExpanded ? 'rotate(0deg)' : 'rotate(-90deg)',
                        transition: 'transform 150ms ease',
                        flexShrink: 0,
                      }}
                    />
                    <FolderIcon size={16} strokeWidth={1.75} aria-hidden="true" style={{ flexShrink: 0 }} />
                    <span className="note-sidebar-item-label">{formatFolderName(f.name)}</span>
                    <span className="text-muted mono-num" style={{ marginLeft: 'auto' }}>
                      {childNotes.length}
                    </span>
                  </button>
                  {onCreateNoteInFolder && (
                    <button
                      type="button"
                      aria-label={t('{0}に新規ノートを作成', [formatFolderName(f.name)])}
                      title={t('{0}に新規ノートを作成', [formatFolderName(f.name)])}
                      className="btn btn-ghost btn-icon shrink-0"
                      onClick={() => {
                        onSetViewingFolderId(null);
                        onCreateNoteInFolder(f.id);
                        onSetDrawerOpen(false);
                      }}
                    >
                      <Plus size={14} strokeWidth={1.75} />
                    </button>
                  )}
                </div>

                {isExpanded && (
                  <div style={{ display: 'flex', flexDirection: 'column', gap: '4px', paddingLeft: '20px' }}>
                    {childNotes.length === 0 ? (
                      <div style={{ padding: '4px 8px', fontSize: '12px', color: 'var(--text-muted)' }}>
                        {t('ノートなし')}
                      </div>
                    ) : (
                      childNotes.map((cn) => {
                        const isCurrentNote = !viewingFolderId && cn.id === activeNoteId;
                        const isChildRecording =
                          recordingNoteId === cn.id || (cn.id === activeNoteId && isRecording);
                        return (
                          <button
                            key={cn.id}
                            type="button"
                            className={`note-sidebar-item ${isCurrentNote ? 'selected' : ''}`}
                            style={{ height: '32px', padding: '0 8px' }}
                            onClick={() => {
                              onSetViewingFolderId(null);
                              onSelectNote?.(cn.id);
                              onSetDrawerOpen(false);
                            }}
                            onContextMenu={(e) => {
                              e.preventDefault();
                              onOpenNoteContextMenu({ noteId: cn.id, x: e.clientX, y: e.clientY });
                            }}
                            title={cn.title.trim() || t('無題のノート')}
                          >
                            <FileText size={14} strokeWidth={1.75} style={{ flexShrink: 0 }} />
                            <span className="note-sidebar-item-label" style={{ fontSize: '12px' }}>
                              {cn.title.trim() || t('無題のノート')}
                            </span>
                            {isChildRecording && (
                              <span
                                title={t('録音中')}
                                aria-label={t('録音中')}
                                style={{
                                  display: 'inline-flex',
                                  alignItems: 'center',
                                  marginLeft: 'auto',
                                  flexShrink: 0,
                                  color: 'var(--danger)',
                                }}
                              >
                                <Loader2 size={14} strokeWidth={2} className="spin" />
                              </span>
                            )}
                          </button>
                        );
                      })
                    )}
                  </div>
                )}
              </div>
            );
          })}
        </nav>

        {onSaveFolder && (
          <form
            onSubmit={async (e) => {
              e.preventDefault();
              if (!newSpaceName.trim()) return;
              const newFolder: Folder = {
                id: crypto.randomUUID(),
                name: newSpaceName.trim(),
                is_shared: false,
                permission: 'owner',
              };
              await onSaveFolder(newFolder);
              setExpandedFolders((prev) => ({ ...prev, [newFolder.id]: true }));
              onSetViewingFolderId(newFolder.id);
              setNewSpaceName('');
              onSetDrawerOpen(false);
            }}
            style={{ display: 'flex', gap: '8px', padding: '8px 4px' }}
          >
            <input
              type="text"
              className="input"
              style={{ height: '32px' }}
              placeholder={t('スペースを追加')}
              value={newSpaceName}
              onChange={(e) => setNewSpaceName(e.target.value)}
            />
            <button type="submit" className="btn btn-secondary" style={{ height: '32px', padding: '0 8px' }} disabled={!newSpaceName.trim()}>
              <Plus size={14} strokeWidth={1.75} />
            </button>
          </form>
        )}
      </aside>
    </>
  );
};

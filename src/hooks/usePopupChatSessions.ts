import { useCallback, useEffect, useRef, useState } from 'react';
import { PopupChatMessage, PopupChatSession } from '../types';
import { useTauriEvent } from '../lib/tauriEvents';
import { t } from '../i18n';

const CHAT_SESSIONS_KEY = 'notelet_chat_sessions_v1';

function loadChatSessions(): PopupChatSession[] {
  try {
    const raw = localStorage.getItem(CHAT_SESSIONS_KEY);
    return raw ? (JSON.parse(raw) as PopupChatSession[]) : [];
  } catch {
    return [];
  }
}

interface UsePopupChatSessionsOptions {
  currentScopeKey: string;
  popupChatSessions?: PopupChatSession[];
  onSavePopupChatSessions?: (sessions: PopupChatSession[]) => Promise<void> | void;
}

export function usePopupChatSessions({
  currentScopeKey,
  popupChatSessions,
  onSavePopupChatSessions,
}: UsePopupChatSessionsOptions) {
  const chatReqSeqRef = useRef(0);
  const [streamingChatText, setStreamingChatText] = useState<string>('');

  useTauriEvent<string>('chat-stream-chunk', (payload) => {
    if (typeof payload === 'string') {
      setStreamingChatText(payload);
    }
  });

  // Persistent popup chat sessions (synced with AppDataSnapshot + one-time localStorage migration)
  const [chatSessions, setChatSessions] = useState<PopupChatSession[]>(() =>
    popupChatSessions && popupChatSessions.length > 0 ? popupChatSessions : loadChatSessions()
  );
  const chatSessionsRef = useRef(chatSessions);
  chatSessionsRef.current = chatSessions;
  const migratedPopupRef = useRef(false);

  useEffect(() => {
    if (popupChatSessions && popupChatSessions.length > 0) {
      setChatSessions((prev) => {
        if (prev.length === 0) return popupChatSessions;
        const byId = new Map<string, PopupChatSession>();
        for (const s of popupChatSessions) {
          byId.set(s.id, s);
        }
        for (const s of prev) {
          const inc = byId.get(s.id);
          if (
            !inc ||
            s.messages.length > inc.messages.length ||
            (s.messages.length === inc.messages.length && s.updatedAt > inc.updatedAt)
          ) {
            byId.set(s.id, s);
          }
        }
        return Array.from(byId.values()).sort((a, b) => b.updatedAt.localeCompare(a.updatedAt));
      });
      migratedPopupRef.current = true;
      try {
        localStorage.removeItem(CHAT_SESSIONS_KEY);
      } catch {
        // ignore storage errors
      }
    } else if (!migratedPopupRef.current && popupChatSessions && popupChatSessions.length === 0) {
      const legacy = loadChatSessions();
      if (legacy.length > 0 && onSavePopupChatSessions) {
        migratedPopupRef.current = true;
        try {
          void Promise.resolve(onSavePopupChatSessions(legacy.slice(0, 100)))
            .then(() => {
              localStorage.removeItem(CHAT_SESSIONS_KEY);
            })
            .catch(() => {
              migratedPopupRef.current = false;
            });
        } catch {
          migratedPopupRef.current = false;
        }
      } else if (legacy.length === 0) {
        migratedPopupRef.current = true;
        try {
          localStorage.removeItem(CHAT_SESSIONS_KEY);
        } catch {
          // ignore storage errors
        }
      }
    }
  }, [popupChatSessions, onSavePopupChatSessions]);

  const [lastSessionByScope, setLastSessionByScope] = useState<Record<string, string>>({});
  const [chatPopupOpen, setChatPopupOpen] = useState<boolean>(false);
  const [chatHistoryOpen, setChatHistoryOpen] = useState(false);
  const composerUnifiedRef = useRef<HTMLDivElement | null>(null);

  const persistPopupSessions = useCallback(
    (next: PopupChatSession[]) => {
      if (onSavePopupChatSessions) {
        void onSavePopupChatSessions(next.slice(0, 100));
      }
    },
    [onSavePopupChatSessions]
  );

  // バックエンド永続化済み popup_chat_sessions から scope ごとの最新セッションを導出する（localStorage は使わない）
  useEffect(() => {
    setLastSessionByScope((prev) => {
      const selected = prev[currentScopeKey];
      if (selected) {
        const exists = chatSessions.some((s) => s.id === selected && s.scopeKey === currentScopeKey);
        if (exists) return prev;
      }
      const latest = chatSessions
        .filter((s) => s.scopeKey === currentScopeKey)
        .sort((a, b) => b.updatedAt.localeCompare(a.updatedAt))[0];
      if (!latest) {
        if (!(currentScopeKey in prev)) return prev;
        const next = { ...prev };
        delete next[currentScopeKey];
        return next;
      }
      if (prev[currentScopeKey] === latest.id) return prev;
      return { ...prev, [currentScopeKey]: latest.id };
    });
  }, [chatSessions, currentScopeKey]);

  // Close popup when switching notes/spaces (tapping the textbox reopens the last session)
  useEffect(() => {
    setChatHistoryOpen(false);
    setChatPopupOpen(false);
  }, [currentScopeKey]);

  // Close popup when clicking outside the unified popup + composer container
  useEffect(() => {
    if (!chatPopupOpen) return;
    const onDown = (e: MouseEvent) => {
      if (composerUnifiedRef.current && !composerUnifiedRef.current.contains(e.target as Node)) {
        setChatPopupOpen(false);
        setChatHistoryOpen(false);
      }
    };
    document.addEventListener('mousedown', onDown);
    return () => document.removeEventListener('mousedown', onDown);
  }, [chatPopupOpen]);

  const appendToSession = useCallback(
    (scopeKey: string, userText: string, assistantText?: string) => {
      const now = new Date().toISOString();
      const existingId = lastSessionByScope[scopeKey];
      const existing = chatSessionsRef.current.find((s) => s.id === existingId);
      if (existing) {
        const next = chatSessionsRef.current.map((s) => {
          if (s.id !== existing.id) return s;
          const nextMsgs = [...s.messages];
          if (userText) {
            nextMsgs.push({ role: 'user', text: userText, createdAt: now });
          }
          if (assistantText !== undefined) {
            nextMsgs.push({ role: 'assistant', text: assistantText, createdAt: now });
          }
          return { ...s, updatedAt: now, messages: nextMsgs };
        });
        chatSessionsRef.current = next;
        setChatSessions(next);
        persistPopupSessions(next);
        return existing.id;
      } else {
        const newId = crypto.randomUUID();
        const newSession: PopupChatSession = {
          id: newId,
          scopeKey,
          title: userText.slice(0, 28) || t('新しいチャット'),
          updatedAt: now,
          messages: userText ? [{ role: 'user', text: userText, createdAt: now }] : [],
        };
        const next = [newSession, ...chatSessionsRef.current];
        chatSessionsRef.current = next;
        setChatSessions(next);
        persistPopupSessions(next);
        setLastSessionByScope((prev) => ({ ...prev, [scopeKey]: newId }));
        return newId;
      }
    },
    [lastSessionByScope, persistPopupSessions]
  );

  const appendAssistantMessage = useCallback(
    (sid: string, scopeKey: string, titleText: string, assistantMsg: PopupChatMessage) => {
      const now = assistantMsg.createdAt;
      const prevSessions = chatSessionsRef.current;
      const hasTarget = prevSessions.some((s) => s.id === sid);
      const next: PopupChatSession[] = hasTarget
        ? prevSessions.map((s) =>
            s.id === sid
              ? {
                  ...s,
                  updatedAt: now,
                  messages: [...s.messages, assistantMsg],
                }
              : s
          )
        : [
            {
              id: sid,
              scopeKey,
              title: titleText.slice(0, 28) || t('新しいチャット'),
              updatedAt: now,
              messages: [{ role: 'user', text: titleText, createdAt: now }, assistantMsg],
            },
            ...prevSessions,
          ];
      chatSessionsRef.current = next;
      setChatSessions(next);
      persistPopupSessions(next);
    },
    [persistPopupSessions]
  );

  return {
    chatReqSeqRef,
    streamingChatText,
    setStreamingChatText,
    chatSessions,
    lastSessionByScope,
    setLastSessionByScope,
    chatPopupOpen,
    setChatPopupOpen,
    chatHistoryOpen,
    setChatHistoryOpen,
    composerUnifiedRef,
    appendToSession,
    appendAssistantMessage,
  };
}

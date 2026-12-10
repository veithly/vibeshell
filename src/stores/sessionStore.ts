import { create } from 'zustand';
import { safeInvoke, TauriError, sendInputBatched } from '../lib/tauri';
import { useNotificationStore } from './notificationStore';
import { useFileWorkspaceStore } from './fileWorkspaceStore';
import { usePluginWorkspaceStore } from './pluginWorkspaceStore';
import { useServerStore } from './serverStore';
import { useFingerprintStore, parseHostKeyError } from './fingerprintStore';
// Single source of truth for the local_shell_* Tauri wrappers lives in
// localShellStore; the sessionStore local-shell methods delegate to it.
import { isSessionMissingError, useLocalShellStore } from './localShellStore';
import type { CodingAgentLaunchRequest } from '../types/codingAgent';

/**
 * Helper to show error notification
 */
function showError(title: string, error: TauriError): void {
  const { error: notifyError } = useNotificationStore.getState();
  // Skip notification for Tauri unavailable errors (handled by banner)
  if (!error.isTauriUnavailable) {
    notifyError(title, error.message);
  }
}

function mapSessionInfo(info: SessionInfo): Session {
  return {
    id: info.id,
    serverId: info.server_id,
    serverName: info.server_name,
    state: info.state,
    createdAt: info.created_at * 1000,
    sessionType: 'ssh',
    container: info.container,
  };
}

const localStateMap: Record<LocalShellSessionInfo['state'], SessionState> = {
  starting: 'connecting',
  running: 'connected',
  stopped: 'disconnected',
  error: 'error',
};

function mapLocalSessionInfo(info: LocalShellSessionInfo): Session {
  return {
    id: info.id,
    serverId: info.shellId,
    serverName: info.shellName,
    state: localStateMap[info.state],
    createdAt: info.createdAt * 1000,
    sessionType: 'local',
    purpose: info.agentId ? 'coding_agent' : 'shell',
    agentId: info.agentId ?? undefined,
    cwd: info.cwd ?? undefined,
  };
}

function upsertSession(sessions: Session[], session: Session): Session[] {
  const index = sessions.findIndex((existing) => existing.id === session.id);
  if (index === -1) {
    return [...sessions, session];
  }

  return sessions.map((existing, existingIndex) =>
    existingIndex === index ? { ...existing, ...session } : existing
  );
}

/**
 * Detect backend errors that mean the session no longer exists server-side
 * (e.g. "Session not found: <id>" from the session manager / IPC relay).
 * Defined in localShellStore.ts (shared with the local shell kill flow) and
 * re-exported here to keep the existing import path stable.
 */
export { isSessionMissingError };

/**
 * Session type: SSH or Local Shell
 */
export type SessionType = 'ssh' | 'local';

/**
 * Session info returned from the backend
 */
export interface SessionInfo {
  container?: { parent_session_id: string; container_id: string; name: string; user?: string; workdir?: string; shell: string };
  id: string;
  server_id: string;
  server_name: string;
  state: 'connecting' | 'connected' | 'disconnected' | 'error';
  created_at: number;
  clients: number;
}

/**
 * Local shell session info returned from the backend
 */
export interface LocalShellSessionInfo {
  id: string;
  shellId: string;
  shellName: string;
  cwd?: string | null;
  agentId?: string | null;
  state: 'starting' | 'running' | 'stopped' | 'error';
  createdAt: number;
  clients: number;
}

/**
 * Connection state for a session
 */
export type SessionState = 'connecting' | 'connected' | 'disconnected' | 'error';
export type SessionPurpose = 'shell' | 'coding_agent';

/**
 * Represents an active session (SSH or Local Shell)
 */
export interface Session {
  container?: SessionInfo['container'];
  /** Unique identifier for the session */
  id: string;
  /** Server ID this session is connected to (for SSH) or shell ID (for local) */
  serverId: string;
  /** Display name from the server or shell name */
  serverName: string;
  /** Current connection state */
  state: SessionState;
  /** Timestamp when session was created */
  createdAt: number;
  /** Error message if state is 'error' */
  errorMessage?: string;
  /** A failed workspace restore has no PTY. Keep its retry tab across syncs. */
  restoreFailed?: boolean;
  /** Session type: SSH or Local Shell */
  sessionType: SessionType;
  /** What the local PTY is being used for. SSH sessions omit this. */
  purpose?: SessionPurpose;
  /** Coding agent adapter ID for embedded agent sessions. */
  agentId?: string;
  /** Workspace selected when the coding agent was launched. */
  cwd?: string;
}

/**
 * Session store state and actions
 */
interface SessionStore {
  /** List of all sessions */
  sessions: Session[];
  /** Currently active session ID */
  activeSessionId: string | null;
  /** Loading state */
  loading: boolean;
  /** Error message */
  error: string | null;

  /** Set the active session */
  setActiveSession: (id: string | null) => void;
  /** Add a new session */
  addSession: (session: Session) => void;
  moveSessionBefore: (fromId: string, toId: string) => void;
  /** Remove a session by ID */
  removeSession: (id: string) => void;
  /** Update a session's properties */
  updateSession: (id: string, updates: Partial<Session>) => void;
  /** Get session by ID */
  getSession: (id: string) => Session | undefined;
  /** Get sessions for a specific server */
  getSessionsByServer: (serverId: string) => Session[];
  /** Clear all sessions */
  clearAllSessions: () => void;
  /** Clear error */
  clearError: () => void;

  // Tauri backend integration
  /** Open an independent SSH shell using the owner's saved credentials. */
  connectSession: (serverName: string) => Promise<Session | null>;
  /** Connect to a server with credentials and start SSH session */
  connectWithCredentials: (
    serverName: string,
    authType: 'password' | 'key',
    credential: string,
    passphrase?: string,
    cols?: number,
    rows?: number,
    forceNew?: boolean
  ) => Promise<Session | null>;
  /** Attach to an existing session and start receiving output */
  attachSession: (sessionId: string, attachmentId?: string) => Promise<boolean>;
  /** Attach to a local shell session (replays buffered output) */
  attachLocalShellSession: (sessionId: string) => Promise<boolean>;
  /** Detach a terminal view from a local PTY session. */
  detachLocalShellSession: (sessionId: string) => Promise<boolean>;
  /** Detach from a session */
  detachSession: (sessionId: string, attachmentId?: string) => Promise<boolean>;
  /** Send input data to a session */
  sendInput: (sessionId: string, data: string) => Promise<boolean>;
  /**
   * Fast input send for performance-critical paths (typing).
   * Uses fire-and-forget with batching for minimal latency.
   * Does NOT return success/failure - use sendInput if you need confirmation.
   */
  sendInputFast: (sessionId: string, data: string) => void;
  /** Send raw bytes to a session */
  sendBytes: (sessionId: string, data: Uint8Array) => Promise<boolean>;
  /** Kill a session on the backend */
  killSession: (sessionId: string) => Promise<boolean>;
  /** Resize a session's terminal */
  resizeSession: (sessionId: string, cols: number, rows: number) => Promise<boolean>;
  /** Fetch all sessions from the backend */
  fetchSessions: () => Promise<void>;
  /** Sync remote (CLI-created) sessions into the local store without losing local shell sessions */
  syncRemoteSessions: () => Promise<void>;

  // Local shell session methods
  /** Create a local shell session */
  createLocalShellSession: (
    shellId?: string,
    cols?: number,
    rows?: number
  ) => Promise<Session | null>;
  /** Launch a local coding agent inside a PTY-backed session. */
  launchCodingAgentSession: (request: CodingAgentLaunchRequest) => Promise<Session | null>;
  /** Send input to a local shell session (delegates to localShellStore) */
  sendLocalShellInput: (sessionId: string, data: string) => Promise<boolean>;
  /** Send input fast to a local shell session (fire-and-forget; delegates to localShellStore) */
  sendLocalShellInputFast: (sessionId: string, data: string) => void;
  /** Resize a local shell session (delegates to localShellStore) */
  resizeLocalShellSession: (sessionId: string, cols: number, rows: number) => Promise<boolean>;
  /** Kill a local shell session (delegates to localShellStore; session-not-found removes the tab and returns true) */
  killLocalShellSession: (sessionId: string) => Promise<boolean>;
}

/**
 * Zustand store for managing SSH sessions
 */
export const useSessionStore = create<SessionStore>((set, get) => ({
  sessions: [],
  activeSessionId: null,
  loading: false,
  error: null,

  setActiveSession: (id) => {
    set({ activeSessionId: id });
  },

  addSession: (session) => {
    set((state) => ({
      sessions: [...state.sessions, session],
      // Auto-activate the new session if no active session exists
      activeSessionId: state.activeSessionId ?? session.id,
    }));
  },

  /** Drag-reorder: move `fromId` directly before `toId` in the tab strip. */
  moveSessionBefore: (fromId, toId) => set((state) => {
    if (fromId === toId) return state;
    const fromIndex = state.sessions.findIndex((session) => session.id === fromId);
    const toIndex = state.sessions.findIndex((session) => session.id === toId);
    if (fromIndex === -1 || toIndex === -1) return state;

    const sessions = [...state.sessions];
    const [moved] = sessions.splice(fromIndex, 1);
    sessions.splice(fromIndex < toIndex ? toIndex - 1 : toIndex, 0, moved);
    return { sessions };
  }),

  removeSession: (id) => {
    useFileWorkspaceStore.getState().closeTabsForSession(id);
    usePluginWorkspaceStore.getState().closeTabsForSession(id);
    set((state) => {
      const newSessions = state.sessions.filter((s) => s.id !== id);
      let newActiveId = state.activeSessionId;

      // If we're removing the active session, switch to another one
      if (state.activeSessionId === id) {
        // Find the session index
        const removedIndex = state.sessions.findIndex((s) => s.id === id);
        // Try to select the previous session, or the next one, or null
        if (newSessions.length > 0) {
          const newIndex = Math.min(removedIndex, newSessions.length - 1);
          newActiveId = newSessions[newIndex].id;
        } else {
          newActiveId = null;
        }
      }

      return {
        sessions: newSessions,
        activeSessionId: newActiveId,
      };
    });
  },

  updateSession: (id, updates) => {
    set((state) => ({
      sessions: state.sessions.map((s) =>
        s.id === id ? { ...s, ...updates } : s
      ),
    }));
  },

  getSession: (id) => {
    return get().sessions.find((s) => s.id === id);
  },

  getSessionsByServer: (serverId) => {
    return get().sessions.filter((s) => s.serverId === serverId);
  },

  clearAllSessions: () => {
    useFileWorkspaceStore.getState().retainTabsForSessions([]);
    usePluginWorkspaceStore.getState().retainTabsForSessions([]);
    set({ sessions: [], activeSessionId: null });
  },

  clearError: () => {
    set({ error: null });
  },

  // Tauri backend integration methods
  connectSession: async (serverName: string) => {
    set({ loading: true, error: null });

    const result = await safeInvoke<SessionInfo>('session_create', {
      request: {
        serverName: serverName,
      },
    });

    if (result.success && result.data.state !== 'connected') {
      set({ loading: false, error: 'Saved SSH session did not connect' });
      return null;
    }
    if (result.success) {
      const session = mapSessionInfo(result.data);

      set((state) => ({
        sessions: upsertSession(state.sessions, session),
        activeSessionId: state.activeSessionId ?? session.id,
        loading: false,
      }));

      return session;
    } else {
      set({
        error: result.error.message,
        loading: false,
      });
      showError('Failed to Create Session', result.error);
      return null;
    }
  },

  connectWithCredentials: async (
    serverName: string,
    authType: 'password' | 'key',
    credential: string,
    passphrase?: string,
    cols?: number,
    rows?: number,
    forceNew = false
  ) => {
    set({ loading: true, error: null });

    const connectRequest = {
      serverName: serverName,
      authType: authType,
      credential,
      // An empty passphrase means "unencrypted key" — send null so the
      // backend never tries to decrypt the key with an empty string.
      passphrase: passphrase ? passphrase : null,
      cols: cols ?? 80,
      rows: rows ?? 24,
      forceNew,
    };

    const finishSuccess = (info: SessionInfo): Session => {
      const session = mapSessionInfo(info);
      set((state) => ({
        sessions: upsertSession(state.sessions, session),
        activeSessionId: state.activeSessionId ?? session.id,
        loading: false,
      }));
      return session;
    };

    const finishFailure = (error: TauriError): null => {
      console.error('[sessionStore] session_connect failed:', error.message);
      set({ error: error.message, loading: false });
      showError('Connection Failed', error);
      return null;
    };

    // === TOFU: verify the server's host key BEFORE any credentials are sent. ===
    // The probe performs an SSH handshake only (no authentication). The
    // backend enforces the same policy during the real connect, so skipping
    // this probe (e.g. when the probe cannot run) can never leak credentials.
    const server = useServerStore
      .getState()
      .servers.find((candidate) => candidate.name === serverName);

    // A jump target may not be reachable (or resolve identically) from this
    // machine. Let the backend verify its identity through the actual route.
    if (server && !server.jump_host_id) {
      const { probeHostKey, requestHostKeyApproval } = useFingerprintStore.getState();
      const probe = await probeHostKey(server.host, server.port);

      if (probe && probe.status !== 'known') {
        const approved = await requestHostKeyApproval({
          host: server.host,
          port: server.port,
          fingerprint: probe.fingerprint ?? '',
          algorithm: probe.keyType ?? 'unknown',
          serverName,
          status: probe.status,
          storedFingerprint: probe.storedFingerprint ?? undefined,
          storedAlgorithm: probe.storedKeyType ?? undefined,
          storedAt: probe.storedAt ?? undefined,
        });

        if (!approved) {
          useNotificationStore
            .getState()
            .warning(
              'Connection Cancelled',
              `Host key for ${server.host}:${server.port} was not trusted — no credentials were sent.`
            );
          set({ loading: false, error: 'Connection cancelled: host key not trusted' });
          return null;
        }
        // Approved: acceptPendingVerification persisted the fingerprint, so
        // the backend policy will trust the key during the connect below.
      }
    }

    let result = await safeInvoke<SessionInfo>('session_connect', {
      request: connectRequest,
    });

    // Host-key refusal at the backend — covers a key that changed between the
    // probe and the connect, and untrusted jump-host keys (which the frontend
    // cannot probe because the jump chain is resolved backend-side). Offer
    // the verification dialog with the details from the structured error and
    // A single-hop route may need separate approvals for the jump and target.
    // Never repeatedly approve the same identity in one connection attempt.
    const approvedHosts = new Set<string>();
    for (let approvals = 0; !result.success && approvals < 2; approvals += 1) {
      const hostKeyError = parseHostKeyError(result.error.message);
      if (hostKeyError && hostKeyError.host && hostKeyError.port && hostKeyError.fingerprint) {
        const identity = JSON.stringify([hostKeyError.host, hostKeyError.port]);
        if (approvedHosts.has(identity)) break;
        approvedHosts.add(identity);
        const approved = await useFingerprintStore.getState().requestHostKeyApproval({
          host: hostKeyError.host,
          port: hostKeyError.port,
          fingerprint: hostKeyError.fingerprint,
          algorithm: hostKeyError.keyType ?? 'unknown',
          serverName,
          status: hostKeyError.kind,
          storedFingerprint: hostKeyError.storedFingerprint,
          storedAlgorithm: hostKeyError.storedKeyType,
        });

        if (!approved) {
          set({ loading: false, error: 'Connection cancelled: host key not trusted' });
          return null;
        }

        result = await safeInvoke<SessionInfo>('session_connect', {
          request: connectRequest,
        });
      } else {
        break;
      }
    }

    if (result.success) {
      return finishSuccess(result.data);
    }
    return finishFailure(result.error);
  },

  attachSession: async (sessionId: string, attachmentId?: string) => {
    const result = await safeInvoke<SessionInfo>('session_attach', {
      request: {
        sessionId: sessionId,
        attachmentId,
      },
    });

    if (result.success) {
      // Update session state if needed
      const { updateSession } = get();
      updateSession(sessionId, { state: result.data.state });
      return true;
    }
    console.warn('[sessionStore] session_attach failed:', result.error.message);
    showError('Failed to Attach Session', result.error);
    return false;
  },

  attachLocalShellSession: async (sessionId: string) => {
    // local_shell_attach replays the buffered output (recent history +
    // initial prompt) via session-output events and spawns a forwarder for
    // subsequent live output. The listener must already be registered before
    // this call so replayed chunks are not lost.
    const result = await safeInvoke('local_shell_attach', {
      request: {
        sessionId: sessionId,
      },
    });
    if (!result.success) {
      console.warn('[sessionStore] local_shell_attach failed:', result.error.message);
    }
    return result.success;
  },

  detachLocalShellSession: async (sessionId: string) => {
    const result = await safeInvoke('local_shell_detach', {
      request: { sessionId },
    });
    if (!result.success) {
      console.warn('[sessionStore] local_shell_detach failed:', result.error.message);
    }
    return result.success;
  },

  detachSession: async (sessionId: string, attachmentId?: string) => {
    const result = await safeInvoke('session_detach', {
      request: {
        sessionId: sessionId,
        attachmentId,
      },
    });
    if (!result.success) {
      console.warn('Failed to detach from session:', result.error.message);
      // Don't show toast for detach failures - usually not critical
    }
    return result.success;
  },

  sendInput: async (sessionId: string, data: string) => {
    const result = await safeInvoke('session_send_input', {
      request: {
        sessionId: sessionId,
        data,
      },
    });
    if (!result.success) {
      console.warn('Failed to send input:', result.error.message);
      // Only show toast for non-Tauri-unavailable errors
      if (!result.error.isTauriUnavailable) {
        showError('Input Failed', result.error);
      }
    }
    return result.success;
  },

  // PERFORMANCE OPTIMIZED: Fire-and-forget with batching for instant input
  sendInputFast: (sessionId: string, data: string) => {
    sendInputBatched(sessionId, data);
  },

  sendBytes: async (sessionId: string, data: Uint8Array) => {
    const result = await safeInvoke('session_send_bytes', {
      request: {
        sessionId: sessionId,
        data: Array.from(data),
      },
    });
    if (!result.success) {
      console.warn('Failed to send bytes:', result.error.message);
      // Don't show toast for every byte send failure - too noisy
    }
    return result.success;
  },

  killSession: async (sessionId: string) => {
    if (get().getSession(sessionId)?.restoreFailed) {
      get().removeSession(sessionId);
      return true;
    }
    const result = await safeInvoke('session_kill', {
      request: {
        sessionId: sessionId,
      },
    });

    if (result.success) {
      // Remove the session from the local store
      get().removeSession(sessionId);
      return true;
    }

    if (isSessionMissingError(result.error.message)) {
      // The backend already dropped the session: removing the local tab is
      // safe because the sync poll cannot resurrect it.
      console.warn('Session already gone on backend, removing local tab:', sessionId);
      get().removeSession(sessionId);
      return true;
    }

    // The session may still be alive backend-side. Keep the tab and let the
    // periodic sync reconcile instead of force-removing (which caused the
    // sync poll to resurrect the tab a moment later).
    showError('Failed to Close Session', result.error);
    return false;
  },

  resizeSession: async (sessionId: string, cols: number, rows: number) => {
    const result = await safeInvoke('session_resize', {
      request: {
        sessionId: sessionId,
        cols,
        rows,
      },
    });
    if (!result.success) {
      console.warn('Failed to resize session:', result.error.message);
      // Don't show toast for resize failures - usually not critical
    }
    return result.success;
  },

  fetchSessions: async () => {
    set({ loading: true, error: null });

    const result = await safeInvoke<SessionInfo[]>('session_list');

    if (result.success) {
      // A full SSH refresh must not discard independent local PTYs.
      const sessions: Session[] = [
        ...get().sessions.filter((session) => session.sessionType === 'local' || session.restoreFailed),
        ...result.data.filter((s) => s.state === 'connected').map(mapSessionInfo),
      ];

      useFileWorkspaceStore
        .getState()
        .retainTabsForSessions(sessions.map((session) => session.id));
      usePluginWorkspaceStore
        .getState()
        .retainTabsForSessions(sessions.map((session) => session.id));

      set((state) => {
        const activeSessionStillExists = state.activeSessionId
          ? sessions.some((session) => session.id === state.activeSessionId)
          : false;

        return {
          sessions,
          loading: false,
          activeSessionId: activeSessionStillExists
            ? state.activeSessionId
            : (sessions[0]?.id ?? null),
        };
      });
    } else {
      // Set empty state but track the error
      const errorMsg = result.error.isTauriUnavailable
        ? 'Running in browser mode'
        : result.error.message;
      // A transient IPC failure is not evidence that sessions disappeared.
      // Keep terminal and editor state, including unsaved file contents.
      set({ loading: false, error: errorMsg });
      // Don't show toast for initial fetch failures when Tauri unavailable
      if (!result.error.isTauriUnavailable) {
        showError('Failed to Load Sessions', result.error);
      }
    }
  },

  syncRemoteSessions: async () => {
    const requestedSshIds = new Set(
      get().sessions.filter((session) => session.sessionType === 'ssh').map((session) => session.id)
    );
    const [result, localResult] = await Promise.all([
      safeInvoke<SessionInfo[]>('session_list'),
      safeInvoke<LocalShellSessionInfo[]>('local_shell_list_sessions'),
    ]);
    if (!result.success) return;

    const backendSessions = result.data;
    const backendById = new Map(backendSessions.map((session) => [session.id, session]));
    const backendLocalById = localResult.success
      ? new Map(localResult.data.map((session) => [session.id, session]))
      : null;

    // Merge against the latest state after the async IPC call so a local shell
    // created while session_list is in flight cannot be overwritten.
    set((state) => {
      const knownSshIds = new Set(
        state.sessions.filter((session) => session.sessionType === 'ssh').map((session) => session.id)
      );
      const knownLocalIds = new Set(
        state.sessions.filter((session) => session.sessionType === 'local').map((session) => session.id)
      );
      let changed = false;
      const merged = state.sessions.flatMap((session) => {
        if (session.restoreFailed) return [session];
        if (session.sessionType === 'local') {
          const backend = backendLocalById?.get(session.id);
          if (!backend) return [session];
          const mapped = mapLocalSessionInfo(backend);
          if (
            mapped.state !== session.state
            || mapped.serverName !== session.serverName
            || mapped.cwd !== session.cwd
            || mapped.agentId !== session.agentId
          ) {
            changed = true;
            return [{ ...session, ...mapped }];
          }
          return [session];
        }
        const backend = backendById.get(session.id);
        if (!backend) {
          // The snapshot predates sessions created while IPC was in flight.
          if (!requestedSshIds.has(session.id)) return [session];
          changed = true;
          return [];
        }
        if (backend.state !== session.state) {
          changed = true;
          return [{ ...session, state: backend.state }];
        }
        return [session];
      });

      // Never reintroduce an obsolete Connecting/disconnected runtime after
      // workspace recovery replaced it. Existing tabs still receive all states.
      const newSessions = backendSessions
        .filter((info) => info.state === 'connected' && !knownSshIds.has(info.id))
        .map(mapSessionInfo);
      const newLocalSessions = localResult.success
        ? localResult.data.filter((info) => !knownLocalIds.has(info.id)).map(mapLocalSessionInfo)
        : [];
      if (newSessions.length > 0) {
        changed = true;
        merged.push(...newSessions);
      }
      if (newLocalSessions.length > 0) {
        changed = true;
        merged.push(...newLocalSessions);
      }

      const nextActiveSessionId =
        state.activeSessionId && merged.some((session) => session.id === state.activeSessionId)
          ? state.activeSessionId
          : (merged[0]?.id ?? null);

      if (!changed && nextActiveSessionId === state.activeSessionId) return state;
      return { sessions: merged, activeSessionId: nextActiveSessionId };
    });
    useFileWorkspaceStore
      .getState()
      .retainTabsForSessions(get().sessions.map((session) => session.id));
    usePluginWorkspaceStore
      .getState()
      .retainTabsForSessions(get().sessions.map((session) => session.id));
  },

  // Local shell session methods
  createLocalShellSession: async (shellId?: string, cols?: number, rows?: number) => {
    set({ loading: true, error: null });

    const result = await safeInvoke<LocalShellSessionInfo>('local_shell_create', {
      request: {
        shellId: shellId ?? null,
        cols: cols ?? 80,
        rows: rows ?? 24,
      },
    });

    if (result.success) {
      const session = mapLocalSessionInfo(result.data);

      set((state) => ({
        sessions: [...state.sessions, session],
        activeSessionId: state.activeSessionId ?? session.id,
        loading: false,
      }));

      return session;
    } else {
      set({
        error: result.error.message,
        loading: false,
      });
      showError('Failed to Create Local Shell', result.error);
      return null;
    }
  },

  launchCodingAgentSession: async (request: CodingAgentLaunchRequest) => {
    set({ loading: true, error: null });
    const result = await safeInvoke<LocalShellSessionInfo>('coding_agent_launch', { request });

    if (!result.success) {
      set({ loading: false, error: result.error.message });
      showError('Failed to Start Coding Agent', result.error);
      return null;
    }

    const session = mapLocalSessionInfo(result.data);
    set((state) => ({
      sessions: upsertSession(state.sessions, session),
      activeSessionId: session.id,
      loading: false,
    }));
    return session;
  },

  sendLocalShellInput: async (sessionId: string, data: string) => {
    // Thin delegator: localShellStore owns the local_shell_send_input wrapper.
    return useLocalShellStore.getState().sendInput(sessionId, data);
  },

  sendLocalShellInputFast: (sessionId: string, data: string) => {
    useLocalShellStore.getState().sendInputFast(sessionId, data);
  },

  resizeLocalShellSession: async (sessionId: string, cols: number, rows: number) => {
    return useLocalShellStore.getState().resizeSession(sessionId, cols, rows);
  },

  killLocalShellSession: async (sessionId: string) => {
    // localShellStore.killSession is the single implementation of
    // local_shell_kill and already treats "session not found" as closed.
    // On success (or when the backend already dropped the session) also
    // remove the tab here, which closes any file/plugin workspace tabs
    // bound to the session.
    const killed = await useLocalShellStore.getState().killSession(sessionId);
    if (killed) {
      get().removeSession(sessionId);
    }
    return killed;
  },
}));

/**
 * Helper function to generate a unique session ID
 */
export function generateSessionId(): string {
  return `session-${Date.now()}-${Math.random().toString(36).substring(2, 9)}`;
}

/**
 * Helper function to create a new session object
 */
export function createSession(
  serverId: string,
  serverName: string,
  sessionType: SessionType = 'ssh'
): Session {
  return {
    id: generateSessionId(),
    serverId,
    serverName,
    state: 'connecting',
    createdAt: Date.now(),
    sessionType,
  };
}

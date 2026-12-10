import { create } from 'zustand';
import { safeInvoke } from '../lib/tauri';

/**
 * A pending approval request emitted by the backend Agent Gateway when the AI
 * tries to run a command classified as dangerous.
 */
export interface AgentApprovalRequest {
  id: string;
  sequence?: number;
  tool: string;
  command: string;
  reasons: string[];
  sessionId: string | null;
  timestamp: number;
}

/** Hours the "approve and auto-confirm" button opens the auto-approve window. */
export const AUTO_APPROVE_HOURS = 5;

interface AgentApprovalStatus {
  autoApproveUntil: number | null;
  pending: AgentApprovalRequest[];
}

const mergePendingRequests = (
  current: AgentApprovalRequest[],
  incoming: AgentApprovalRequest[]
) => {
  const merged = new Map(current.map((request) => [request.id, request]));
  for (const request of incoming) {
    merged.set(request.id, request);
  }
  return [...merged.values()].sort(
    (a, b) => a.timestamp - b.timestamp || (a.sequence ?? 0) - (b.sequence ?? 0)
  );
};

interface AgentApprovalState {
  /** FIFO queue of requests awaiting a decision; the dialog shows the head. */
  queue: AgentApprovalRequest[];
  /** Epoch ms until which dangerous commands auto-approve, or null. */
  autoApproveUntil: number | null;
  /** Guard so event listeners are only wired once. */
  initialized: boolean;
  /** Request ids currently being resolved through Tauri. */
  resolvingIds: string[];
  /** Last resolution error, kept visible so a failed decision is not lost. */
  error: string | null;

  /** Subscribe to gateway approval events and load the initial state. */
  initialize: () => Promise<void>;
  /** Recover a missed request or withdrawal without overriding newer events. */
  refresh: () => Promise<void>;
  /** Approve the request just this once. */
  approveOnce: (id: string) => Promise<void>;
  /** Deny the request; the agent receives an error. */
  deny: (id: string) => Promise<void>;
  /** Approve and open a 5-hour auto-approve window. */
  approveWithAutoConfirm: (id: string) => Promise<void>;
  /** Close the auto-approve window immediately. */
  cancelAutoApprove: () => Promise<void>;
}

export const useAgentApprovalStore = create<AgentApprovalState>((set, get) => {
  let refreshing = false;
  let revision = 0;
  const resolve = async (
    id: string,
    request: { id: string; approved: boolean; autoApproveHours?: number }
  ) => {
    if (get().resolvingIds.includes(id)) return;
    set((state) => ({
      resolvingIds: [...state.resolvingIds, id],
      error: null,
    }));

    const result = await safeInvoke('resolve_agent_approval', { request });
    if (result.success) {
      revision++;
      set((state) => ({
        queue: state.queue.filter((item) => item.id !== id),
        resolvingIds: state.resolvingIds.filter((item) => item !== id),
      }));
    } else {
      // A CLI can time out or disconnect while the dialog is open. Reconcile
      // this id only; a stale dialog must not hold up later requests.
      const status = await safeInvoke<AgentApprovalStatus>('get_agent_guard_status');
      const gone = status.success && Array.isArray(status.data?.pending)
        && !status.data.pending.some((item) => item.id === id);
      if (gone) revision++;
      set((state) => ({
        queue: gone ? state.queue.filter((item) => item.id !== id) : state.queue,
        resolvingIds: state.resolvingIds.filter((item) => item !== id),
        error: gone || !state.queue.some((item) => item.id === id) ? null : result.error.message,
      }));
    }
  };

  return {
    queue: [],
    autoApproveUntil: null,
    initialized: false,
    resolvingIds: [],
    error: null,

  initialize: async () => {
    if (get().initialized) return;
    set({ initialized: true });

    try {
      const { listen } = await import('@tauri-apps/api/event');

      await Promise.all([
        listen<AgentApprovalRequest>('agent-approval-request', (event) => {
          revision++;
          const request = event.payload;
          set((state) => ({
            queue: mergePendingRequests(state.queue, [request]),
          }));
        }, { target: 'main' }),
        listen<{ id: string }>('agent-approval-resolved', (event) => {
          const id = event.payload?.id;
          if (!id) return;
          revision++;
          set((state) => ({
            queue: state.queue.filter((item) => item.id !== id),
            resolvingIds: state.resolvingIds.filter((item) => item !== id),
            error: state.queue[0]?.id === id ? null : state.error,
          }));
        }),
        listen<{ autoApproveUntil: number | null }>(
          'agent-approval-state',
          (event) => {
            revision++;
            set({ autoApproveUntil: event.payload?.autoApproveUntil ?? null });
          }
        ),
      ]);
    } catch {
      // Browser-only previews do not have Tauri's event bridge.
    }

    // Fetch after all listeners are active. The pending snapshot recovers any
    // requests emitted before the frontend event bridge finished initializing.
    await get().refresh();
  },

  refresh: async () => {
    if (refreshing) return;
    refreshing = true;
    const before = revision;
    try {
      const status = await safeInvoke<AgentApprovalStatus>('get_agent_guard_status');
      // An event or a local decision during IPC supersedes this snapshot.
      if (before !== revision || !status.success || !Array.isArray(status.data?.pending)) return;
      const queue = mergePendingRequests([], status.data.pending);
      const autoApproveUntil = status.data.autoApproveUntil ?? null;
      const current = get();
      // Requests are immutable by id. Do not refocus the dialog on every poll.
      if (current.autoApproveUntil === autoApproveUntil && current.queue.length === queue.length
        && queue.every((item, i) => current.queue[i].id === item.id)) return;
      set({ queue, autoApproveUntil, error: queue[0]?.id === current.queue[0]?.id ? current.error : null });
    } finally {
      refreshing = false;
    }
  },

  approveOnce: async (id: string) => {
    await resolve(id, { id, approved: true });
  },

  deny: async (id: string) => {
    await resolve(id, { id, approved: false });
  },

  approveWithAutoConfirm: async (id: string) => {
    await resolve(id, {
      id,
      approved: true,
      autoApproveHours: AUTO_APPROVE_HOURS,
    });
  },

  cancelAutoApprove: async () => {
    const result = await safeInvoke('cancel_agent_auto_approve');
    if (result.success) {
      revision++;
      set({ autoApproveUntil: null, error: null });
    } else {
      set({ error: result.error.message });
    }
  },
  };
});

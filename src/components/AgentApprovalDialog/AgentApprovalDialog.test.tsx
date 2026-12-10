import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { useAgentApprovalStore } from '../../stores/agentApprovalStore';
import { AgentApprovalDialog } from './AgentApprovalDialog';

const mocks = vi.hoisted(() => ({
  safeInvoke: vi.fn(async () => ({ success: true, data: undefined })),
}));

vi.mock('../../lib/tauri', () => ({ safeInvoke: mocks.safeInvoke }));
vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string, values?: { count?: number }) => (
      values?.count === undefined ? key : `${key}:${values.count}`
    ),
  }),
}));

describe('AgentApprovalDialog', () => {
  beforeEach(() => {
    mocks.safeInvoke.mockClear();
    useAgentApprovalStore.setState({
      queue: [{
        id: 'approval-1',
        tool: 'session_send_input',
        command: 'rm -rf /tmp/example',
        reasons: ['Recursive removal'],
        sessionId: 'session-1',
        timestamp: 1,
      }],
      autoApproveUntil: null,
      initialized: true,
      resolvingIds: [],
      error: null,
    });
  });

  afterEach(() => cleanup());

  it('opens a modal, allows once and advances to a separately deniable CLI command', async () => {
    const first = useAgentApprovalStore.getState().queue[0];
    useAgentApprovalStore.setState({ queue: [first, { ...first, id: 'second', command: 'second command' }] });
    render(<AgentApprovalDialog />);
    expect(screen.getByRole('alertdialog').closest('dialog')).toHaveAttribute('open');
    expect(screen.getByRole('button', { name: 'agentApproval.deny' })).toHaveFocus();
    expect(mocks.safeInvoke).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole('button', { name: 'agentApproval.approveOnce' }));
    await screen.findByText('second command');
    const deny = screen.getByRole('button', { name: 'agentApproval.deny' });
    expect(deny).toHaveFocus();
    fireEvent.click(deny);
    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
    expect(mocks.safeInvoke.mock.calls).toEqual([
      ['resolve_agent_approval', { request: { id: first.id, approved: true } }],
      ['resolve_agent_approval', { request: { id: 'second', approved: false } }],
    ]);
  });

  it('keeps the backdrop inert and Escape denies the focused request', async () => {
    const { container } = render(<AgentApprovalDialog />);
    fireEvent.click(container.querySelector('.glass-scrim')!);
    expect(mocks.safeInvoke).not.toHaveBeenCalled();
    const deny = screen.getByRole('button', { name: 'agentApproval.deny' });
    await waitFor(() => expect(deny).toHaveFocus());
    fireEvent.keyDown(deny, { key: 'Escape' });
    await waitFor(() => expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument());
    expect(mocks.safeInvoke).toHaveBeenCalledWith('resolve_agent_approval', {
      request: { id: 'approval-1', approved: false },
    });
  });

  it('shows the risky command and offers the fixed five-hour action', async () => {
    render(<AgentApprovalDialog />);

    expect(screen.getByRole('alertdialog', { name: 'agentApproval.title' })).toHaveAccessibleDescription('agentApproval.description');
    expect(screen.getByText('rm -rf /tmp/example')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'agentApproval.approveAuto' }));

    await waitFor(() => {
      expect(mocks.safeInvoke).toHaveBeenCalledWith('resolve_agent_approval', {
        request: { id: 'approval-1', approved: true, autoApproveHours: 5 },
      });
    });
  });
});

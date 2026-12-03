import { StrictMode } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { ConfirmationProvider, useConfirm } from './ConfirmationProvider';

vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
afterEach(cleanup);

function Requester({ target, decide }: { target: string; decide: (target: string, accepted: boolean) => void }) {
  const confirm = useConfirm(target);
  return <button onClick={async () => decide(target, await confirm(`Remove ${target}?`, {
    title: target, confirmLabel: 'Remove', variant: 'danger',
  }))}>Review {target}</button>;
}

describe('in-app confirmations', () => {
  it('isolates simultaneous requests, defaults focus to Cancel and settles only the chosen operation', async () => {
    const decide = vi.fn();
    render(<StrictMode><ConfirmationProvider>
      <Requester target="first" decide={decide} /><Requester target="second" decide={decide} />
    </ConfirmationProvider></StrictMode>);
    const opener = screen.getByRole('button', { name: 'Review first' });
    opener.focus();
    fireEvent.click(opener);
    const dialog = screen.getByRole('alertdialog', { name: 'first' });
    expect(dialog).toHaveAccessibleDescription('Remove first?');
    expect(within(dialog).getByRole('button', { name: 'common.cancel' })).toHaveFocus();
    expect(decide).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole('button', { name: 'Review second' }));
    await waitFor(() => expect(decide.mock.calls).toEqual([['second', false]]));
    fireEvent.click(within(dialog).getByRole('button', { name: 'Remove' }));
    await waitFor(() => expect(decide.mock.calls).toEqual([['second', false], ['first', true]]));
    expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument();
    expect(opener).toHaveFocus();
  });

  it('withdraws an unanswered request when the target changes or its owner unmounts', async () => {
    const decide = vi.fn();
    const tree = (target?: string) => <ConfirmationProvider>
      {target && <Requester target={target} decide={decide} />}
    </ConfirmationProvider>;
    const { rerender } = render(tree('old'));
    fireEvent.click(screen.getByRole('button', { name: 'Review old' }));
    rerender(tree('new'));
    await waitFor(() => expect(decide).toHaveBeenCalledWith('old', false));
    expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Review new' }));
    rerender(tree());
    await waitFor(() => expect(decide).toHaveBeenCalledWith('new', false));
    expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument();
  });
});

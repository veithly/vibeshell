import { StrictMode } from 'react';
import { act, cleanup, fireEvent, render, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Terminal } from './Terminal';

const mocks = vi.hoisted(() => {
  const operations: string[] = [];
  const construct = vi.fn();
  const open = vi.fn(() => operations.push('open'));
  const dispose = vi.fn(() => operations.push('dispose'));
  const listeners = new Map<string, (event: { payload: unknown }) => void>();
  const unlisten = vi.fn();
  const listen = vi.fn(async (eventName: string, handler: (event: { payload: unknown }) => void) => {
    operations.push('listen');
    listeners.set(eventName, handler);
    return unlisten;
  });
  const registerMarker = vi.fn(() => ({ id: 1 }));
  const registerDecoration = vi.fn();
  const attachLocalShellSession = vi.fn(async () => {
    operations.push('attach');
    return true;
  });
  const noOpAsync = vi.fn(async () => true);
  const noOp = vi.fn();
  const attachSession = vi.fn(async (_id: string, _attachment?: string) => true);
  const detachSession = vi.fn(async (_id: string, _attachment?: string) => true);
  const write = vi.fn();
  const reset = vi.fn();

  const completionState = {
    items: [],
    selectedIndex: 0,
    position: { x: 0, y: 0 },
    visible: false,
    currentInput: '',
    ghostText: '',
  };
  const completionActions = {
    hideCompletions: vi.fn(),
    clearGhostText: vi.fn(),
    showCompletions: vi.fn(),
    getCompletionText: vi.fn(() => ''),
    getSelectedItem: vi.fn(() => null),
    selectPrev: vi.fn(),
    selectNext: vi.fn(),
    addToHistory: vi.fn(),
    updateCompletions: vi.fn(),
    autoTrigger: vi.fn(),
    setSelectedIndex: vi.fn(),
  };

  const storeState = {
    sessions: [{
      id: 'agent-session',
      serverId: 'agent:codex',
      serverName: 'Codex',
      state: 'connected',
      createdAt: 0,
      sessionType: 'local',
      purpose: 'coding_agent',
    }],
    sendInput: noOpAsync,
    sendInputFast: noOp,
    resizeSession: noOpAsync,
    attachSession,
    attachLocalShellSession,
    detachLocalShellSession: noOpAsync,
    detachSession,
    sendLocalShellInput: noOpAsync,
    sendLocalShellInputFast: noOp,
    resizeLocalShellSession: noOpAsync,
  };

  return {
    operations,
    construct,
    open,
    dispose,
    listen,
    unlisten,
    listeners,
    registerMarker,
    registerDecoration,
    attachLocalShellSession,
    noOpAsync,
    noOp,
    attachSession,
    detachSession,
    write,
    reset,
    completionState,
    completionActions,
    storeState,
    flushInputBatch: vi.fn(),
  };
});

vi.mock('@xterm/xterm', () => ({
  Terminal: class TerminalMock {
    cols = 80;
    rows = 24;
    options: Record<string, unknown>;
    element: HTMLDivElement;
    buffer = {
      active: {
        cursorX: 0,
        cursorY: 0,
        type: 'normal',
        viewportY: 0,
        baseY: 0,
      },
    };
    modes = { mouseTrackingMode: 'none' };

    constructor(options: Record<string, unknown>) {
      mocks.operations.push('construct');
      mocks.construct(options);
      this.options = { ...options };
      this.element = document.createElement('div');
      const screen = document.createElement('div');
      screen.className = 'xterm-screen';
      this.element.append(screen);
    }

    loadAddon() {}
    open() { mocks.open(); }
    attachCustomKeyEventHandler() {}
    onData() { return { dispose: vi.fn() }; }
    onResize() { return { dispose: vi.fn() }; }
    write(data: unknown) { mocks.write(data); }
    reset() { mocks.reset(); }
    writeln() {}
    paste() {}
    focus() {}
    clear() {}
    selectAll() {}
    getSelection() { return ''; }
    hasSelection() { return false; }
    registerMarker() { return mocks.registerMarker(); }
    registerDecoration(options: Record<string, unknown>) { return mocks.registerDecoration(options); }
    dispose() { mocks.dispose(); }
  },
}));

vi.mock('@xterm/addon-fit', () => ({
  FitAddon: class FitAddonMock {
    fit() { mocks.operations.push('fit'); }
  },
}));

vi.mock('@xterm/addon-web-links', () => ({
  WebLinksAddon: class WebLinksAddonMock {},
}));

vi.mock('@xterm/addon-webgl', () => ({
  WebglAddon: class WebglAddonMock {
    onContextLoss() {}
    dispose() {}
  },
}));

vi.mock('@tauri-apps/api/event', () => ({
  listen: mocks.listen,
}));

vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));

vi.mock('../../stores/sessionStore', () => ({
  useSessionStore: (selector: (state: typeof mocks.storeState) => unknown) => selector(mocks.storeState),
}));

vi.mock('../../stores/settingsStore', async (importOriginal) => ({
  ...await importOriginal<typeof import('../../stores/settingsStore')>(),
  useSettingsStore: () => ({
    settings: {
      terminal: {
        fontSize: 14,
        fontFamily: 'JetBrains Mono',
        cursorBlink: true,
        cursorStyle: 'block',
        scrollbackLines: 10_000,
      },
      appearance: { theme: 'paper-white' },
      aiPrediction: { enabled: false },
    },
  }),
  themes: [{
    name: 'paper-white',
    colors: {
      bg: '#ffffff',
      bgDark: '#f7f7f5',
      bgHl: '#e7e7e3',
      fg: '#171717',
      fgDark: '#73736e',
      accent: '#6d4aff',
      onAccent: '#ffffff',
      red: '#b52f3e',
      green: '#18714a',
      yellow: '#805200',
      magenta: '#743796',
      cyan: '#087477',
      orange: '#974117',
    },
  }],
}));

vi.mock('./useCompletion', () => ({
  useCompletion: () => [mocks.completionState, mocks.completionActions],
}));

vi.mock('./CompletionPopup', () => ({
  CompletionPopup: () => null,
}));

vi.mock('./MobileKeyBar', () => ({
  MobileKeyBar: () => null,
}));

vi.mock('../../lib/tauri', () => ({
  flushInputBatch: mocks.flushInputBatch,
}));

class ResizeObserverMock {
  observe() {}
  disconnect() {}
}

describe('Terminal lifecycle', () => {
  let nextFrameId = 0;
  let frames: Map<number, FrameRequestCallback>;

  const flushAnimationFrames = () => {
    const pending = [...frames.values()];
    frames.clear();
    pending.forEach((callback) => callback(0));
  };

  beforeEach(() => {
    mocks.operations.length = 0;
    mocks.construct.mockClear();
    mocks.open.mockClear();
    mocks.dispose.mockClear();
    mocks.listen.mockClear();
    mocks.unlisten.mockClear();
    mocks.listeners.clear();
    mocks.registerMarker.mockClear();
    mocks.registerDecoration.mockClear();
    mocks.attachLocalShellSession.mockClear();
    mocks.flushInputBatch.mockClear();
    mocks.attachSession.mockReset().mockResolvedValue(true);
    mocks.detachSession.mockReset().mockResolvedValue(true);
    mocks.write.mockClear();
    mocks.reset.mockClear();
    mocks.noOp.mockClear();
    mocks.storeState.sessions[0].sessionType = 'local';
    mocks.listen.mockImplementation(async (eventName, handler) => {
      mocks.operations.push('listen');
      mocks.listeners.set(eventName, handler);
      return mocks.unlisten;
    });
    mocks.attachLocalShellSession.mockImplementation(async () => {
      mocks.operations.push('attach');
      return true;
    });

    nextFrameId = 0;
    frames = new Map();
    vi.stubGlobal('ResizeObserver', ResizeObserverMock);
    vi.stubGlobal('requestAnimationFrame', vi.fn((callback: FrameRequestCallback) => {
      const id = ++nextFrameId;
      frames.set(id, callback);
      return id;
    }));
    vi.stubGlobal('cancelAnimationFrame', vi.fn((id: number) => {
      frames.delete(id);
    }));
  });

  afterEach(() => {
    cleanup();
    vi.unstubAllGlobals();
  });

  it('constructs once under StrictMode and attaches only after the terminal opens', async () => {
    render(
      <StrictMode>
        <Terminal sessionId="agent-session" />
      </StrictMode>
    );

    expect(mocks.construct).not.toHaveBeenCalled();
    expect(mocks.attachLocalShellSession).not.toHaveBeenCalled();
    expect(frames.size).toBe(1);

    await act(async () => {
      flushAnimationFrames();
      await Promise.resolve();
    });

    await waitFor(() => expect(mocks.attachLocalShellSession).toHaveBeenCalledOnce());
    expect(mocks.construct).toHaveBeenCalledOnce();
    expect(mocks.construct).toHaveBeenCalledWith(expect.objectContaining({
      allowTransparency: true,
      theme: expect.objectContaining({ background: '#ffffff00' }),
    }));
    expect(mocks.open).toHaveBeenCalledOnce();
    expect(mocks.operations.indexOf('open')).toBeLessThan(mocks.operations.indexOf('attach'));
  });

  it('cancels initialization when unmounted before the animation frame', () => {
    const { unmount } = render(
      <StrictMode>
        <Terminal sessionId="agent-session" />
      </StrictMode>
    );

    unmount();

    expect(() => flushAnimationFrames()).not.toThrow();
    expect(mocks.construct).not.toHaveBeenCalled();
    expect(mocks.attachLocalShellSession).not.toHaveBeenCalled();
  });

  it('receives immediate SSH replay after listener registration and detaches its own mount', async () => {
    mocks.storeState.sessions[0].sessionType = 'ssh';
    mocks.attachSession.mockImplementation(async () => {
      expect(mocks.listeners.has('session-output')).toBe(true);
      mocks.listeners.get('session-output')?.({ payload: { session_id: 'agent-session', data: btoa('remote prompt') } });
      return true;
    });
    const view = render(<Terminal sessionId="agent-session" />);
    await act(async () => { flushAnimationFrames(); });
    await waitFor(() => expect(mocks.attachSession).toHaveBeenCalledOnce());
    const token = mocks.attachSession.mock.calls[0][1];
    expect(token).toEqual(expect.any(String));
    expect(mocks.write).toHaveBeenCalledOnce();
    expect(Array.from(mocks.write.mock.calls[0][0] as Uint8Array)).toEqual(Array.from(new TextEncoder().encode('remote prompt')));
    view.unmount();
    expect(mocks.detachSession).toHaveBeenCalledWith('agent-session', token);
  });

  it('shows failed attachment and retries only the output subscription, not commands', async () => {
    mocks.storeState.sessions[0].sessionType = 'ssh';
    mocks.attachSession.mockResolvedValueOnce(false).mockResolvedValue(true);
    const view = render(<Terminal sessionId="agent-session" />);
    await act(async () => { flushAnimationFrames(); });
    const alert = await view.findByRole('alert');
    fireEvent.click(alert.querySelector('button')!);
    await waitFor(() => expect(mocks.attachSession).toHaveBeenCalledTimes(2));
    expect(mocks.attachSession.mock.calls[0][1]).not.toEqual(mocks.attachSession.mock.calls[1][1]);
    expect(mocks.reset).toHaveBeenCalledOnce();
    expect(mocks.noOp).not.toHaveBeenCalled();
    expect(view.queryByRole('alert')).not.toBeInTheDocument();
  });

  it('ignores stale stream failures but exposes a failure of the current mount', async () => {
    mocks.storeState.sessions[0].sessionType = 'ssh';
    const view = render(<Terminal sessionId="agent-session" />);
    await act(async () => { flushAnimationFrames(); });
    await waitFor(() => expect(mocks.attachSession).toHaveBeenCalledOnce());
    const token = mocks.attachSession.mock.calls[0][1];
    act(() => mocks.listeners.get('session-output')?.({ payload: { session_id: 'agent-session', attachmentId: 'old', data: btoa('stale replay') } }));
    expect(mocks.write).not.toHaveBeenCalled();
    act(() => mocks.listeners.get('session-output-error')?.({ payload: { sessionId: 'agent-session', attachmentId: 'old' } }));
    expect(view.queryByRole('alert')).not.toBeInTheDocument();
    act(() => mocks.listeners.get('session-output-error')?.({ payload: { sessionId: 'agent-session', attachmentId: token } }));
    expect(view.getByRole('alert')).toBeInTheDocument();
  });

  it('cleans up the exact attachment that finishes after unmount', async () => {
    mocks.storeState.sessions[0].sessionType = 'ssh';
    let finish: (value: boolean) => void = () => {};
    mocks.attachSession.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
    const view = render(<Terminal sessionId="agent-session" />);
    await act(async () => { flushAnimationFrames(); });
    await waitFor(() => expect(mocks.attachSession).toHaveBeenCalledOnce());
    const token = mocks.attachSession.mock.calls[0][1];
    view.unmount();
    await act(async () => { finish(true); });
    expect(mocks.detachSession).toHaveBeenCalledWith('agent-session', token);
  });

  it('does not fit xterm while its layout container has no renderable size', async () => {
    const { container } = render(<Terminal sessionId="agent-session" />);
    const terminal = container.querySelector('.terminal-viewport') as HTMLElement;
    vi.spyOn(terminal, 'getBoundingClientRect').mockReturnValue({
      x: 0,
      y: 0,
      width: 0,
      height: 0,
      top: 0,
      right: 0,
      bottom: 0,
      left: 0,
      toJSON: () => ({}),
    });

    await act(async () => {
      flushAnimationFrames();
      await Promise.resolve();
    });
    window.dispatchEvent(new Event('resize'));

    expect(mocks.operations.filter((operation) => operation === 'fit')).toHaveLength(0);
  });

  it('decorates agent shell input with the theme accent without writing duplicate text', async () => {
    const { queryByText } = render(<Terminal sessionId="agent-session" />);

    await act(async () => {
      flushAnimationFrames();
      await Promise.resolve();
    });
    await waitFor(() => expect(mocks.listeners.has('cli-terminal-typing')).toBe(true));

    act(() => {
      mocks.listeners.get('cli-terminal-typing')?.({
        payload: {
          id: 'typing-1',
          sessionId: 'agent-session',
          text: 'rm -rf /tmp/example',
          kind: 'typing',
          timestamp: Date.now(),
        },
      });
      mocks.listeners.get('agent-terminal-input')?.({
        payload: {
          id: 'input-1',
          sessionId: 'agent-session',
          text: 'rm -rf /tmp/example',
          kind: 'input',
          timestamp: Date.now(),
        },
      });
    });

    expect(mocks.registerMarker).toHaveBeenCalledOnce();
    expect(mocks.registerDecoration).toHaveBeenCalledWith(expect.objectContaining({
      foregroundColor: '#743796',
      layer: 'top',
    }));
    expect(queryByText('rm -rf /tmp/example')).not.toBeInTheDocument();
  });

  it('decorates every line of multiline agent typing', async () => {
    render(<Terminal sessionId="agent-session" />);

    await act(async () => {
      flushAnimationFrames();
      await Promise.resolve();
    });
    await waitFor(() => expect(mocks.listeners.has('cli-terminal-typing')).toBe(true));

    act(() => {
      mocks.listeners.get('cli-terminal-typing')?.({
        payload: {
          id: 'typing-multiline',
          sessionId: 'agent-session',
          text: 'echo one\necho two',
          kind: 'typing',
          timestamp: Date.now(),
        },
      });
    });

    expect(mocks.registerMarker).toHaveBeenCalledTimes(2);
    expect(mocks.registerDecoration).toHaveBeenCalledTimes(2);
  });
});

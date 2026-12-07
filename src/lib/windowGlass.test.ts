import { beforeEach, describe, expect, it, vi } from 'vitest';
import { applyWindowGlass, configureWindowGlass, FALLBACK_GLASS, supportsNativeGlass } from './windowGlass';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('./tauri', () => ({ safeInvoke: invoke }));

describe('window material capability negotiation', () => {
  beforeEach(() => {
    invoke.mockReset();
    applyWindowGlass(FALLBACK_GLASS);
  });

  it('requests native material on Windows and macOS only', () => {
    expect(supportsNativeGlass('windows')).toBe(true);
    expect(supportsNativeGlass('macos')).toBe(true);
    for (const platform of ['linux', 'ios', 'android', 'unknown'] as const) {
      expect(supportsNativeGlass(platform)).toBe(false);
    }
  });

  it('uses the actual per-window native response rather than its OS name', async () => {
    invoke.mockResolvedValue({ success: true, data: { nativeGlass: true, roundedWindow: true } });
    applyWindowGlass(await configureWindowGlass());
    expect(invoke).toHaveBeenCalledWith('workspace_configure_native_glass');
    expect(document.documentElement.dataset.nativeGlass).toBe('true');
    expect(document.documentElement.dataset.roundedWindow).toBe('true');
    invoke.mockResolvedValue({ success: true, data: { nativeGlass: false, roundedWindow: true } });
    applyWindowGlass(await configureWindowGlass());
    expect(document.documentElement.dataset.nativeGlass).toBe('false');
    expect(document.documentElement.dataset.roundedWindow).toBe('true');
  });

  it('does not expose a transparent hole when native setup fails or is missing', async () => {
    for (const result of [{ success: false }, { success: true, data: null }, { success: true, data: {} }]) {
      invoke.mockResolvedValue(result);
      expect(await configureWindowGlass()).toEqual(FALLBACK_GLASS);
    }
  });

  it('negotiates DWM-owned corners without a second CSS mask, and resets on fallback', async () => {
    invoke.mockResolvedValue({ success: true, data: { nativeGlass: true, roundedWindow: true, nativeCorners: true } });
    applyWindowGlass(await configureWindowGlass());
    expect(document.documentElement.dataset.nativeCorners).toBe('true');
    applyWindowGlass({ nativeGlass: true, roundedWindow: true });
    expect(document.documentElement.dataset.nativeCorners).toBe('false');
    applyWindowGlass(FALLBACK_GLASS);
    expect(document.documentElement.dataset.nativeCorners).toBe('false');
  });
});

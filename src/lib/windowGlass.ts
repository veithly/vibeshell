import type { RuntimePlatform } from '../stores/runtimeCapabilitiesStore';
import { safeInvoke } from './tauri';

export interface NativeGlassStatus {
  nativeGlass: boolean;
  roundedWindow: boolean;
}

export const FALLBACK_GLASS: NativeGlassStatus = Object.freeze({
  nativeGlass: false,
  roundedWindow: false,
});

export function supportsNativeGlass(platform: RuntimePlatform): boolean {
  return platform === 'macos' || platform === 'windows';
}

/** Each webview owns its material status; never infer success from the OS. */
export async function configureWindowGlass(): Promise<NativeGlassStatus> {
  const result = await safeInvoke<NativeGlassStatus>('workspace_configure_native_glass');
  if (!result.success || !result.data) return FALLBACK_GLASS;
  return {
    nativeGlass: result.data.nativeGlass === true,
    roundedWindow: result.data.roundedWindow === true,
  };
}

export function applyWindowGlass(status: NativeGlassStatus): void {
  const root = document.documentElement;
  root.dataset.nativeGlass = String(status.nativeGlass);
  root.dataset.roundedWindow = String(status.roundedWindow);
}

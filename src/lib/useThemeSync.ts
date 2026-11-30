import { useEffect } from 'react';
import { useCustomTheme } from './useCustomTheme';
import { useSettingsStore, themes, isLightTheme, normalizeTerminalBackgroundOpacity, normalizeWindowMaterialOpacity } from '../stores/settingsStore';
import { useRuntimeCapabilitiesStore } from '../stores/runtimeCapabilitiesStore';
import { applyWindowGlass, configureWindowGlass, FALLBACK_GLASS, supportsNativeGlass } from './windowGlass';

/**
 * Applies the selected theme to the document root and keeps a `system` theme
 * mode in sync with the OS. Shared by the main window and detached windows so
 * torn-out tabs look identical to the main app.
 */
export function useThemeSync(): void {
  const settings = useSettingsStore((state) => state.settings);
  const initializeSettings = useSettingsStore((state) => state.initializeSettings);
  const updateAppearanceSettings = useSettingsStore((state) => state.updateAppearanceSettings);
  const platform = useRuntimeCapabilitiesStore((state) => state.capabilities.platform);
  const loadRuntimeCapabilities = useRuntimeCapabilitiesStore((state) => state.load);
  const windowControls = useRuntimeCapabilitiesStore((state) => state.capabilities.windowControls);

  useEffect(() => {
    if (!supportsNativeGlass(platform) || !('__TAURI_INTERNALS__' in window)) {
      applyWindowGlass(FALLBACK_GLASS);
      return;
    }
    let cancelled = false;
    void configureWindowGlass().then(status => {
      if (!cancelled) applyWindowGlass(status);
    });
    return () => { cancelled = true; };
  }, [platform]);

  // Shared by the primary window and detached panes. Keep the CSS clip in
  // lockstep with native maximize/fullscreen, including restored geometry.
  useEffect(() => {
    if (!windowControls || !('__TAURI_INTERNALS__' in window)) return;
    let cancelled = false;
    let stop: (() => void) | undefined;
    let generation = 0;
    void import('@tauri-apps/api/window').then(async ({ getCurrentWindow }) => {
      const native = getCurrentWindow();
      const sync = async () => {
        const current = ++generation;
        const fullscreen = await native.isFullscreen();
        // On macOS isMaximized probes AppKit's standard frame; only the
        // fullscreen transition changes our native corner geometry.
        const maximized = platform === 'macos' ? false : await native.isMaximized();
        if (!cancelled && current === generation) {
          document.documentElement.dataset.windowFullscreen = String(fullscreen || maximized);
        }
      };
      const unlisten = await native.onResized(() => { void sync().catch(console.error); });
      if (cancelled) { unlisten(); return; }
      stop = unlisten;
      await sync();
    }).catch(console.error);
    return () => { cancelled = true; stop?.(); };
  }, [windowControls, platform]);

  useEffect(() => {
    const opacity = normalizeTerminalBackgroundOpacity(settings.appearance.terminalBackgroundOpacity);
    document.documentElement.style.setProperty('--vibe-terminal-mask', `${opacity * 100}%`);
  }, [settings.appearance.terminalBackgroundOpacity]);

  useEffect(() => {
    const opacity = normalizeWindowMaterialOpacity(settings.appearance.windowMaterialOpacity);
    document.documentElement.style.setProperty('--vibe-window-mask', `${opacity * 100}%`);
  }, [settings.appearance.windowMaterialOpacity]);

  useEffect(() => {
    void initializeSettings();
    void loadRuntimeCapabilities();
  }, [initializeSettings, loadRuntimeCapabilities]);

  useEffect(() => {
    if (settings.appearance.themeMode !== 'system' || typeof window === 'undefined' || !window.matchMedia) {
      return;
    }

    const mediaQuery = window.matchMedia('(prefers-color-scheme: dark)');
    const applySystemTheme = () => {
      const nextTheme = mediaQuery.matches
        ? settings.appearance.darkTheme
        : settings.appearance.lightTheme;
      if (settings.appearance.theme !== nextTheme) {
        void updateAppearanceSettings({ theme: nextTheme });
      }
    };

    applySystemTheme();
    mediaQuery.addEventListener?.('change', applySystemTheme);
    return () => mediaQuery.removeEventListener?.('change', applySystemTheme);
  }, [
    settings.appearance.theme,
    settings.appearance.themeMode,
    settings.appearance.lightTheme,
    settings.appearance.darkTheme,
    updateAppearanceSettings,
  ]);

  useEffect(() => {
    const currentTheme = themes.find((theme) => theme.name === settings.appearance.theme);
    if (!currentTheme) return;

    const root = document.documentElement;
    root.style.setProperty('--tokyo-bg', currentTheme.colors.bg);
    root.style.setProperty('--tokyo-bg-dark', currentTheme.colors.bgDark);
    root.style.setProperty('--tokyo-bg-hl', currentTheme.colors.bgHl);
    root.style.setProperty('--tokyo-fg', currentTheme.colors.fg);
    root.style.setProperty('--tokyo-fg-dark', currentTheme.colors.fgDark);
    root.style.setProperty('--tokyo-comment', currentTheme.colors.fgDark);
    root.style.setProperty('--tokyo-selection', currentTheme.colors.bgHl);
    const scheme = isLightTheme(currentTheme.name) ? 'light' : 'dark';
    // The interface uses neutral ink; the terminal and syntax palette remain
    // independent so command output and highlighted code retain meaning.
    const ink = scheme === 'light' ? 'rgb(24, 24, 24)' : 'rgb(245, 245, 245)';
    const onInk = scheme === 'light' ? 'rgb(245, 245, 245)' : 'rgb(24, 24, 24)';
    root.style.setProperty('--tokyo-blue', ink);
    root.style.setProperty('--tokyo-on-accent', onInk);
    root.style.setProperty('--vibe-syntax-accent', currentTheme.colors.accent);
    root.style.setProperty('--vibe-syntax-cyan', currentTheme.colors.cyan);
    root.style.setProperty('--tokyo-red', currentTheme.colors.red);
    root.style.setProperty('--tokyo-green', currentTheme.colors.green);
    root.style.setProperty('--tokyo-yellow', currentTheme.colors.yellow);
    root.style.setProperty('--tokyo-magenta', currentTheme.colors.magenta);
    root.style.setProperty('--tokyo-cyan', ink);
    root.style.setProperty('--tokyo-orange', currentTheme.colors.orange);
    root.dataset.theme = currentTheme.name;
    root.dataset.appearance = scheme;
    root.style.colorScheme = scheme;
    // Match explicit themes, but release the native override in system mode;
    // otherwise WKWebView's prefers-color-scheme stops following macOS.
    if (supportsNativeGlass(platform) && '__TAURI_INTERNALS__' in window) {
      const nativeTheme = settings.appearance.themeMode === 'system' ? null : scheme;
      void import('@tauri-apps/api/window').then(({ getCurrentWindow }) => getCurrentWindow().setTheme(nativeTheme)).catch(console.error);
    }
  }, [settings.appearance.theme, settings.appearance.themeMode, platform]);

  useCustomTheme(settings.appearance.theme);
}

// Explicit test entry point. Never loaded by the production app. No backend,
// user settings, connections or local storage are read or written here.
import { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { Mosaic, type MosaicNode } from 'react-mosaic-component2';
import 'react-mosaic-component2/react-mosaic-component.css';
import '../styles.css';
import '../glass.css';
import { WorkspacePaneWindow } from '../components/WorkspacePaneWindow/WorkspacePaneWindow';
import { PaneDropZone } from '../components/PaneDropZone';
import { dockPane } from '../lib/docking';
import { themes } from '../stores/settingsStore';

const initial: MosaicNode<string> = { direction: 'row', splitPercentage: 58,
  first: 'Terminal', second: { direction: 'column', splitPercentage: 43, first: 'Plugin', second: 'File' } };

function setTheme(dark: boolean) {
  const colors = themes.find(theme => theme.name === (dark ? 'ink-black' : 'paper-white'))!.colors;
  const root = document.documentElement;
  root.dataset.appearance = dark ? 'dark' : 'light';
  root.style.colorScheme = dark ? 'dark' : 'light';
  for (const [key, value] of Object.entries({ bg: colors.bg, 'bg-dark': colors.bgDark,
    'bg-hl': colors.bgHl, fg: colors.fg, 'fg-dark': colors.fgDark, comment: colors.fgDark, blue: colors.fg })) {
    root.style.setProperty(`--tokyo-${key}`, value);
  }
}
const initialDark = location.search !== '?detached';
setTheme(initialDark);

function Fixture() {
  const [tree, setTree] = useState<MosaicNode<string> | null>(initial);
  const [dark, setDark] = useState(initialDark);
  return <div className="app-shell flex h-screen flex-col text-tokyo-fg">
    <header className="titlebar-shell flex shrink-0 items-center gap-4 px-4" style={{ height: 48 }}>
      <strong>VibeShell · Windows glass QA</strong>
      <button className="icon-button" onClick={() => { setTheme(!dark); setDark(!dark); }}>Theme</button>
      <button className="icon-button" onClick={() => setTree(initial)}>Reset layout</button>
      <span className="text-xs text-tokyo-comment">Isolated — no saved sessions</span>
    </header>
    <div className="mosaic-container relative min-h-0 flex-1" data-testid="workspace" data-tree={JSON.stringify(tree)}>
      <Mosaic<string> className="vibeshell-mosaic" value={tree} onChange={setTree} renderTile={(id, path) => (
        <WorkspacePaneWindow paneId={id} path={path} title={id}
          className={`vibe-mosaic-pane--${id.toLowerCase()}`}
          onPaneDrop={(target, _direction, side) => setTree(current => dockPane(current, target, id, side!))}>
          <PaneDropZone paneId={id}>
            <div className={id === 'Terminal' ? 'terminal-viewport h-full p-5' : 'glass-panel h-full p-5'}>
              <h2>{id}</h2>
              <p className="mt-4 text-sm">Drag the header to another pane. Escape cancels without changing the layout.</p>
              <p className="mt-4 text-sm">The color bands belong to a separate native window. Visible desktop blur must be checked independently.</p>
            </div>
          </PaneDropZone>
        </WorkspacePaneWindow>
      )} />
    </div>
  </div>;
}

if (location.search === '?backdrop') {
  const root = document.documentElement;
  root.dataset.nativeGlass = 'true';
  const palette = themes.find(theme => theme.name === 'ink-black')!.colors;
  const bands = `repeating-linear-gradient(100deg, ${palette.magenta} 0px 160px, ${palette.red} 160px 320px, ${palette.cyan} 320px 480px, ${palette.yellow} 480px 640px)`;
  createRoot(document.getElementById('root')!).render(
    <div style={{ height: '100vh', background: bands, display: 'grid', placeItems: 'center' }}>
      <strong style={{ fontSize: 70 }}>SEPARATE NATIVE BACKDROP WINDOW</strong>
    </div>
  );
} else createRoot(document.getElementById('root')!).render(<Fixture />);

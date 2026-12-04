# Windows glass and grouped-pane drag regression checks

## Scope

This change is based on `origin/main` at `206aaa3` (1.2.1). It does not bump the
release version, install over an existing application, or modify saved servers,
credentials, SSH sessions or the production database.

The previous U6 checkout was saved before synchronizing: branch
`backup/u6-before-glass-fix-20261205-030720` and the stash named
`u6 before latest sync 20261205-030720`.

## Regressions addressed

Mosaic's built-in HTML5 drag temporarily hides a source by writing a 0/100%
split into the controlled tree. That resizes live terminal surfaces, exposes
the underlying drag template through transparent panes, and can persist the
temporary tree. Cancelling also loses the original split percentage. All three
pane types now share an in-place gesture; only a successful drop changes the
tree. Escape, lost focus, leaving the workspace and unmounting cancel it.

Native tear-outs are positioned before being shown. Cancellation is checked
after asynchronous native queries, and a release during initialization uses a
fresh physical cursor position. There is no abort-and-restart race between two
native move controllers.

On modern Windows the compositor owns the rounded outer shape. A GDI window
region and a second CSS clipping mask must not compete with DWM. The native
material is extended through the client area; a window-owned subclass strips
only the native caption flags when Tao rebuilds styles, leaving native resize,
minimize and maximize capabilities intact. Older Windows retains the explicit
rounded-region fallback.

The custom native frame also clears the host's backing surface with a
zero-alpha GDI brush and handles non-client painting. Clearing style flags
alone left previously painted system-caption pixels visible through the WebView.
Focus messages still reach Tao, but with native caption repainting suppressed.

## Automated checks

```powershell
npm ci
npm run build
npm test
cargo check --locked -p vibeshell-desktop
cargo test --locked -p vibeshell-desktop --lib platform::native_glass
cargo test --locked -p vibeshell-desktop --test cross_platform_glass_config_test
```

The pane component tests use the real Mosaic renderer. They cover nested split
ratios, four cancellation paths, self-drops, toolbar targets and controls,
touch/pen input, and source unmount. Existing tab-reorder and tear-out tests
remain enabled.

## Isolated native smoke test

This example uses the actual native-glass implementation, actual pane
components and styles. It starts no SSH sessions, IPC server, production
database or single-instance plugin. A second native window supplies the colored
background, so an opaque panel cannot pass as desktop blur merely because its
own CSS uses a gradient.

Terminal 1:

```powershell
node node_modules/vite/bin/vite.js --host 127.0.0.1 --port 5179 --strictPort
```

Terminal 2 (debug port is for this isolated example only):

```powershell
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS='--remote-debugging-port=9225'
cargo run --locked -p vibeshell-desktop --example windows_glass_smoke
```

Terminal 3:

```powershell
node scripts/check-windows-glass-ui.mjs
```

The script performs 12 actual WebView mouse gestures across all four drop
edges, including four Escape cancellations. It asserts that pane rectangles
and the tree do not change during dragging, all three panes remain distinct,
successful drops rearrange the tree, and no temporary preview remains. The
report is written to ignored `test-results/windows-ui-smoke.json`.

Also check light/dark appearance, native move/resize, maximize/restore, snap,
and multi-monitor DPI transitions. These are distinct from DOM-only tests.
Close the example and Vite when finished; do not ship the debugging environment
variable or run this fixture inside the production database/profile.

## U6 acceptance status

Frontend build and all 307 frontend tests passed. The actual WebView gesture
test passed 12 consecutive gestures without overlapping, collapsed or duplicate
panes.

The final native example starts without the extra system caption or square
frame. Eight consecutive native maximize/restore cycles preserved caption-free
styles, and the desktop screenshot after those cycles showed no returning
caption pixels. The native-frame unit test and both cross-platform glass
configuration tests passed. Multi-monitor DPI transitions and production SSH
session handoff were not exercised in the isolated smoke test.

**Desktop-blur visual acceptance is still open.** On U6's Windows build
26300.9974, the DWM backdrop API returns success, but the native material is
visually opaque even over a separate-process colored test window. A separate
WinForms reference with no Tauri or WebView also produced an opaque material.
Transparency and advanced effects were enabled; battery saver and the Win32
remote-session flag were off. This narrows the issue beyond React styling but
does not prove a particular OS, GPU-driver or remote-display cause. No global
driver, registry or accessibility settings were changed to force an effect.

Do not report `nativeGlass: true`, a successful build, or the automated DOM
checks as proof that the desktop is visibly blurred. Final visual acceptance
requires seeing background features diffuse through the active window while
foreground text stays crisp.

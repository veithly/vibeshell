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

## Live Windows material

`windows_backdrop.cpp` provides a window-owned DirectComposition backing below
the WebView. A live desktop-shell visual is composed behind the live windows
below the workspace; a DPI-scaled Gaussian blur is applied to the combined
scene, followed by a light/dark luminosity transform. The WebView, text and
controls are never blurred or faded. A raw untinted blur would make dark labels
unreadable over a dark application, so the native luminosity follows the
window's existing `DWMWA_USE_IMMERSIVE_DARK_MODE` state. The independent terminal
and window material opacity preferences are unchanged.

The desktop layer matters: the multi-window visual alone omits the wallpaper
and leaves a solid patch where there is no application behind the workspace.
The desktop must be explicitly inserted *behind* the multi-window scene.
Self and all windows above the host are excluded to prevent recursive feedback
when main and detached windows overlap. Position changes update physical-pixel
offsets immediately. The host also tracks the geometry and z-order of visible
background windows: their shared pixels update live, but DWM's shared scene
placement must be refreshed when a window moves without changing focus. The
timer checks at 100 ms while idle and 16 ms during movement, without screenshot
polling or forced redraws of terminal content. Hidden, minimized and cloaked
windows are excluded. HWND enumeration storage is reused. The native shim
avoids a new MSVCP140 or C++ exception-runtime dependency.

Resources belong to the host UI thread and are released at `WM_NCDESTROY`.
Display/device changes discard the old graph and retry with a safe system
material underneath. High contrast, disabled transparency, reduced overlapped
content and battery saver suppress the live material without changing OS
preferences. No screen pixels are copied to CPU memory, IPC, disk or JavaScript
by the production implementation. The pixel-reading regression fixture below
is separate, test-only code operating on a synthetic background.

### Compatibility boundary

The live source uses private DWM shared-visual exports (ordinals 147, 163 and
164); Gaussian blur and the visual tree use DirectComposition APIs. This is a
deliberate compatibility tradeoff, not a claim of a Microsoft-supported stable
ABI. The shim checks Windows build and export availability, limits the current
path to Windows 11-era builds 22000–27999, checks HRESULTs, and retains the
documented system material when unavailable. **Only U6 build 26300.9974 was
visually validated here**, not every build in that compatibility range. Future
Windows families must be revalidated before extending the guard. macOS code
and its Liquid Glass/vibrancy implementation are unchanged.

API research references (implementation is independent): ADeltaX,
“DWM Thumbnails. But with IDCompositionVisual.” (2021),
https://blog.adeltax.com/dwm-thumbnails-but-with-idcompositionvisual/;
Microsoft's `IDCompositionVisual::AddVisual` documentation (notably the
counterintuitive NULL-reference child ordering),
https://learn.microsoft.com/windows/win32/api/dcomp/nf-dcomp-idcompositionvisual-addvisual.

## Automated checks

```powershell
npm ci
npm run build
npm test
cargo check --locked -p vibeshell-desktop
cargo test --locked -p vibeshell-desktop --lib platform::native_glass
cargo test --locked -p vibeshell-desktop --test cross_platform_glass_config_test

# From a Windows MSVC developer shell; no UI or user data is touched.
cl /nologo /std:c++17 /EHs-c- /W4 src-tauri/tests/windows_backdrop_native_test.cpp /Fo:test-results/windows_backdrop_native_test.obj /Fe:test-results/windows_backdrop_native_test.exe /link d3d11.lib dxgi.lib dcomp.lib dwmapi.lib comctl32.lib advapi32.lib user32.lib gdi32.lib ole32.lib
./test-results/windows_backdrop_native_test.exe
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
# Optional second native host for overlap / dark-and-light material checks:
$env:VIBESHELL_GLASS_QA_DETACHED='1'
cargo run --locked -p vibeshell-desktop --example windows_glass_smoke
```

Terminal 3:

```powershell
node scripts/check-windows-glass-ui.mjs
./scripts/check-windows-native-glass.ps1
```

The script performs 12 actual WebView mouse gestures across all four drop
edges, including four Escape cancellations. It asserts that pane rectangles
and the tree do not change during dragging, all three panes remain distinct,
successful drops rearrange the tree, and no temporary preview remains. The
report is written to ignored `test-results/windows-ui-smoke.json`.

The native script changes only the isolated background HWND between red, blue
and a sharp split, and reads a few actual desktop pixels inside the foreground
terminal. Both themes must follow the changing background, and the split must
diffuse into intermediate colors. Moving that background without changing
focus must also move the blurred color boundary. It cycles maximize/restore eight times
and rejects a returning native caption. It saves
`test-results/windows-native-glass.json`. Unlike the DOM-only gesture test,
the color checks fail when DWM merely reports success but draws an opaque tint.
Keep the fixture on a visible display while running this test; it temporarily
raises its test windows so another application cannot invalidate the samples.
With the detached fixture enabled, the test additionally checks the actual
HWND under its sample point (outside the main window), changes the background,
and repeats the comparison after twelve overlapping native movements. A hidden
or obscured child is rejected rather than accidentally sampling the parent.

The final debug executable's dependency list was compared with a link-only
Tauri control without this shim: both retain the same existing VCRUNTIME DLLs.
The new native host uses the OS's D3D11/DirectComposition libraries, not MSVCP140
or an additional C++ exception-runtime requirement. The optional GPU constructors
are resolved from System32 only when the supported GUI material is initialized;
headless executables must not acquire a hard dependency on those entry points.
Manifest-less Windows integration-test binaries also load System32 comctl32
5.82, where GetWindowSubclass is exported by ordinal only. The backdrop uses
a window-owned property rather than that named import for its reentrancy and
lifetime checks. This preserves compatibility for headless consumers of the
core library without adding a GUI activation manifest to them.
This is not an installer or release-packaging test.

Also check light/dark appearance, native move/resize, maximize/restore, snap,
and multi-monitor DPI transitions. These are distinct from DOM-only tests.
Close the example and Vite when finished; do not ship the debugging environment
variable or run this fixture inside the production database/profile.

## U6 acceptance status — 2026-12-05

Frontend build and all 307 frontend tests passed. The actual WebView gesture
test passed 12 consecutive gestures without overlapping, collapsed or duplicate
panes.

The final native example starts without the extra system caption or square
frame. Eight consecutive native maximize/restore cycles preserved caption-free
styles, and the desktop screenshot after those cycles showed no returning
caption pixels. The native-frame unit test and both cross-platform glass
configuration tests passed. Multi-monitor DPI transitions and production SSH
session handoff were not exercised in the isolated smoke test.

**Desktop blur now passes the real-pixel checks in both themes.** Example
terminal samples over red / blue backgrounds were `(54,13,17)` / `(12,19,59)`
in dark mode and `(245,198,199)` / `(197,206,247)` in light mode. The sharp
boundary diffused into `(32,16,38)` and `(221,202,224)` respectively. These are
on-screen samples of the native material, not CSS computed colors or API flags.

The original public Acrylic path on U6 returned success while drawing an
opaque material, including in an independent native reference with no WebView.
That is the reason for the live compositor path, not evidence that a particular
driver or OS component is defective. No global driver, registry or accessibility
settings were changed. Visual checks additionally cover a moving application
behind the material and the exposed desktop wallpaper, with crisp foreground
text and rounded window edges.

Do not report `nativeGlass: true`, a successful build, or the automated DOM
checks as proof that the desktop is visibly blurred. Final visual acceptance
requires seeing background features diffuse through the active window while
foreground text stays crisp.

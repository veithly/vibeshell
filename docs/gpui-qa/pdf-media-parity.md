# PDF and MP4 preview acceptance

This is a test gate. macOS now has bounded PDF page previews; this is not
a claim of video playback or cross-platform, signed-build parity.
A is the Tauri baseline `0e013b27ed0da8108734660279c6385fcb804996`;
B is the exact GPUI candidate. The source comparison below applies to
published draft `63294a9c30b95d087c1fde5673a231286ee0694b`. Record the actual
app binary, OS/compositor and commit for every interactive test.

## Current macOS PDF slice

Open a local PDF with Cmd+O or from Files. The read-only tab shows one
page and Previous/Next page actions. Local intake is 8 MiB per PDF and
at most four attempts per open. Files on SSH stays at 1 MiB: the original
session must still be live at insertion and the read must match the
advertised size. That check detects short reads, not same-size edits.
After opening, navigation uses the in-memory snapshot, never a new read.
Close and reopen to refresh. Default Windows and Linux builds still reject
PDFs; the gated Windows prototype is described below.

The macOS client re-executes itself before profile or window initialization
to draw one page with Quartz over a private socketpair. The renderer never
receives a filename, credentials or a URL. The parent bounds the request
to six seconds; malformed input, locked files, more than 512 pages or
invalid geometry fail closed. The raster fits a 1280 px square. Reserve the
worst-case 6.25 MiB per tab plus original bytes against the 32 MiB retained
budget, replacing and releasing the image on navigation. A worker process
and these limits are not an OS sandbox or a hard cap on Quartz scratch
memory. No script, hyperlink, annotation or embedded-file actions are exposed.

From the repository root, use these checks on a Mac. The first covers the
GPUI picker and disposable SSH Files routes with synthetic pointer events.
The second samples actual offscreen Metal frames, not a physical UI.

```sh
cargo test --locked --manifest-path gpui-desktop/Cargo.toml --features ui-tests --bin vibeshell-gpui -- pdf binary_routes
cargo test --locked --manifest-path gpui-desktop/Cargo.toml --features ui-tests --bin vibeshell-gpui -- pdf_pages_paint_in_metal --ignored --nocapture
```

## Three separate questions (historical baseline)

| Gate | Tauri A, from source | GPUI B, from source at 63294a9 |
| --- | --- | --- |
| Local file intake | File workspace requests a nominal 64 MiB for a binary PDF/MP4; local binary reader checks size before reading. | Standalone open rejects over 16 MiB before the decoder. Independently caps **retained** document state to 32 MiB across tabs. |
| Loopback SFTP file intake | File workspace requests the same 64 MiB through `sftp_read_file`; routed-owner and directly owned reads have binary limits. | Files → Open in tab uses the general text-editor `Read` command. The native queue refuses at 1 MiB (+1 sentinel) before the view can decode. Raising only the view's limit cannot change that. |
| Actual rendering | PDF is an iframe over a blob; MP4 uses the webview's audio/video decoder and controls. Layout and codec support depend on the installed runtime. These code paths do not prove A played a file on a given OS. | Under the intake caps, PDF and MP4 are explicitly unsupported in the native preview dispatcher. WAV inspection draws a waveform; that is not playback. |

Source locations: A's `src/lib/fileWorkspace.ts` (kind and limits),
`src/components/FileWorkspace/FileWorkspace.tsx` (local/SFTP request and
PDF iframe/media controls), and `src-tauri/src/commands/{local_files,sftp}.rs`
(binary bounds). B's `gpui-desktop/src/documents/{io,preview,remote}.rs`
(local admission, retained budget, dispatch and remote tab) and
`gpui-desktop/native-core/src/files.rs` (actual remote read limit).
The Files row's **double-click / Edit** path is not **Open in tab**: it uses
an inline 1 MiB UTF-8 editor even for a local Files session. For file-tab
tests use Ctrl/Cmd+O locally or the explicit Open in tab action from Files.
Download prompts for a separate destination and is not playback.

Do not change the editor, image or archive limits to pass a media case.
A bounded PDF/media implementation needs an explicit format-specific
admission decision, its own retained/runtime budgets, and read-only
decoding from a verified seekable file handle or from a bounded private
staging copy. A roughly 35 MB file must not become a 35 MB ordinary retained
tab buffer. On the SFTP route, bind that staged file to the reviewed session
and original path, bound advertised size and actual bytes, verify complete
read and EOF, clean up on cancel/disconnect, and never open a remote URL or
fall back to another connection. A hash confirms the bytes tested, not
server authenticity, seek/audio support, or UI visibility.

## Fixtures and the interactive A/B gate

Use only synthetic fixtures. Generate them locally from the included
`generate_binary_preview_fixture.py` and record their hashes and receipt.
Do not use personal footage, a developer's workspace, production credentials,
private files, an external viewer, or a USB/consumer cloud download for
these tests. Use a disposable app profile; use only ordinary read-only
loopback SFTP against a disposable fixture peer with no auth reuse or
production Gateway. No test from this guide is an authorization to install
codecs, change platform settings, start a shared app, or publish.

| Fixture | Required proof on each of local and loopback SFTP |
| --- | --- |
| Tiny two-page PDF | Navigate from page 1 to the distinct page 2 marker, verify actual rendered color/text, then back, close and reopen. File metadata, a first-page thumbnail, or a blank iframe is not rendering the second page. |
| Small H.264/AAC MP4 below both GPUI intake caps | Inline Play and Pause, observe output (not a poster-only success), seek past the marker transition, see the late visual marker and hear/detect the late audio cue. No autoplay, external process or callback on close. Reopen from the same fixture. |
| Medium H.264/AAC MP4, roughly 35 MB | Same tests, plus file opened from complete bytes (hash and size) rather than a truncated prefix or a substitute. Seek near the end and verify both late cues while the document remains in its own tab. |
| Optional MP4 of the same extension with a different codec | Report the measured codec and actual support/clear refusal. Extension or container equality alone does not establish decoder parity. |
| Rejected/canceled controls | Oversize and unsupported each fail in their own stage with a clear reason. Reject partial read, disconnect and identity/path substitution without mutation or an external launch; no residual staged data or late visible playback. Do not count these as successful preview. |

For an A/B report keep **physical UI**, **fixture verification outside the
app**, and **static source analysis** separate. On each permitted OS record
the runtime/renderer, fixture hash, file size and exact test sequence; include
page-2 evidence, early/late video marker, audio confirmation method,
actual seek position and close/release behavior. FFmpeg decoding or PDF
page verification of the source fixture does not exercise the app. A
visible window or successful build does not exercise rendering or sound.
Mark tests with an unavailable device, codec, window focus or loopback
peer as **Blocked/Not run**, not equivalent.

First acceptance on a given OS can be local-only and a smaller size, if
clearly labeled. It does not close SFTP, medium-sized inputs, native
cross-OS playback, or the broader replacement gate.

## Reproduce the source fixture check

Use Python 3.9+ with FFmpeg (lavfi, libx264 and AAC) and FFprobe on PATH.
The output directory must not already exist. The optional MPEG-4 Part 2
control exercises a different codec in the same container; it is not
assumed unsupported anywhere.

```sh
python3 docs/gpui-qa/generate_binary_preview_fixture.py --codec-control ./new-preview-fixtures
```

The script checks actual decoded pixels and PCM pitch at one second either
side of the transition and records full-file SHA-256 and late packet offsets
in `receipt.json`. Outputs may differ across FFmpeg versions; use the receipt
for the exact files opened by each app. The PDF generator needs no external
renderer; verify both pages separately on the intended test host. On the
reference Linux fixture generation (FFmpeg 7.1.6):

| File | Output and independently checkable markers |
| --- | --- |
| `two-pages.pdf` | 1,201 B. PAGE 1 / ALPHA has a red patch; PAGE 2 / BETA has a blue patch. Both pages were rendered in Poppler outside VibeShell. |
| `small.mp4` | 638,964 B, 320×180, 8 s, H.264/AAC. At 6 s the top banner goes red to cyan and the audio cue changes from 440 to 1320 Hz. |
| `large.mp4` | 35,610,646 B, 640×360, 20 s, H.264/AAC. The same transition occurs at 15 s; first late video and audio packets start beyond byte 27 million. No added trailing padding. |
| `codec-control.mp4` | 788,957 B, 320×180, 8 s, MPEG-4 Part 2/AAC, markers at the same times as the small H.264 file. |

Two runs gave identical checksums with the pinned Linux tools. Full FFmpeg
decode of each MP4 completed, and the measured channels at the sampled
markers were approximately RGB (253,0,0) then (0,254,254), with the expected
dominant tone. These checks validate the fixtures, not either app's UI or
native codec support. No VibeShell interactive preview results are asserted.

## Opt-in Windows WinRT prototype

Build with `cargo build --locked --manifest-path gpui-desktop/Cargo.toml --features windows-pdf`.
The feature is off in default and portable builds. It uses the same immutable
byte and page-count limits as macOS, with an in-memory WinRT decoder.
The worker receives only the Windows system directory obtained from the OS,
needed for WinRT activation. It requests a 640-DIP edge and rejects over
1280 actual pixels in either direction, including high-DPI output above that
limit. DIPs do not always match pixels.
An unnamed Job enforces one child, a process commit limit of 512 MiB, and
kill-on-close. The child is assigned before the PDF bytes leave the parent;
failure to create or assign the Job refuses to render. The parent kills the
Job at the existing six-second deadline. These limits are defense in depth,
not an AppContainer or permission sandbox.

For synthetic GPUI events and the separate WinRT worker protocol, use:

```sh
cargo test --locked --manifest-path gpui-desktop/Cargo.toml --features ui-tests,windows-pdf --bin vibeshell-gpui -- pdf binary_routes
```

Verify the non-test opt-in binary separately before any release. Do not pass the
worker flag to a default Windows executable: that build does not include the
worker. Linux still rejects PDF preview. No video or audio playback is added.

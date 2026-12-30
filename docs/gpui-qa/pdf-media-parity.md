# PDF and MP4 preview acceptance

Compare Tauri **v1.2.5** (`02ad74f`) and the target `dev` with the
exact GPUI candidate. At `dev` `da5f415`, the Tauri viewer and relevant
read commands match that release. Record the actual binary, OS and
compositor for every interactive test. The [cutover gate](cutover.md)
also requires native A/B evidence.

## Play an MP4 on macOS

Open a local file with Cmd+O, or use Files → Open in tab on a saved SSH
connection. Wait for the first frame. Click Play or press Space; pause,
click the timeline, skip five seconds with either arrow, and check Mute.
Switching tabs, moving the document or hiding the window releases the
player. Returning to the tab should show a paused frame. Cancel stops
a pending SFTP read. Disconnecting the original SSH session discards
its video snapshot.

The current decoder accepts a single H.264 track (at most 4096 × 2160,
either orientation) and optionally one AAC track, without extra tracks
or protected content. Each video is limited to 64 MiB, with at most
four staged or open at once, including other windows. A private read-only
descriptor is unlinked before data is written. No original path or remote
URL goes to AVFoundation. External references and playback are disabled.
Each tab reserves two 1280 × 1280 BGRA frames (12.5 MiB) within the 96 MiB
retained-document budget. Codec scratch space and GPU allocations are
additional. There is one active decoder per window.

Files uses the original reviewed profile, endpoint and SSH transport.
A new SFTP channel checks the original canonical path, regular-file and
handle metadata, listing size, exact read and explicit EOF. The 90-second
deadline includes queueing. This detects incomplete reads and metadata
changes, not a dishonest server or a same-size, same-metadata replacement.
One-time logins, attachments, containers and Teleport cannot supply this
reviewed read. Windows and Linux still refuse MP4.

### Repeat the silent synthetic check

On a Mac with a Metal device, use a disposable HOME, TMPDIR and GPUI data
directory. Use a new absolute directory for `VIBESHELL_MOVIE_QA`. From
the repository root, with FFmpeg and FFprobe installed:

```sh
export VIBESHELL_MOVIE_QA="$(mktemp -d)"
python3 docs/gpui-qa/generate_binary_preview_fixture.py --codec-control "$VIBESHELL_MOVIE_QA/fixtures"
cargo test --locked --offline --manifest-path gpui-desktop/Cargo.toml -p vibeshell-native-core --features loopback-fixture --lib -- movie_
cargo test --locked --offline --manifest-path gpui-desktop/Cargo.toml --features media-qa --test movie_preview -- --exact movie_preview_local_and_sftp --ignored --nocapture
```

The debug-only media check runs the app's real player on the process main
loop with synthetic GPUI controls and a disposable loopback SSH peer.
It compares each staged snapshot byte for byte to the input, exercises
pause against the native clock, checks early and late video pixels, and
measures the two PCM tones inside the player. The test mutes the player
and zeroes the outgoing samples; it does not test the speakers. A separate
offscreen Metal run captures the local large video in `frames/early.png`
and `frames/late.png`. These checks do not exercise the native picker,
physical windows or a signed package.

## Current macOS PDF slice

Open a local PDF with Cmd+O or from Files. The read-only tab shows one
page and Previous/Next page actions. Local and SFTP intake is 64 MiB per PDF,
with at most four local PDF attempts per open. On SSH the original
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
worst-case 6.25 MiB per tab plus original bytes against the 96 MiB retained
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

## Compare the two paths

Tauri classifies MP4 in `src/lib/fileWorkspace.ts` and requests up to
64 MiB of binary data through `src-tauri/src/commands/{local_files,sftp}.rs`.
Its `src/components/FileWorkspace/FileWorkspace.tsx` creates a blob URL
and uses webview controls. A browser codec working on one OS does not
establish another OS's support.

In GPUI, `gpui-desktop/src/documents/{io,remote}.rs` routes MP4 separately
from editable text. `native-core/src/files/{movie,observation}.rs` stages
the input. `src/documents/preview/movie.rs` and its `movie/` directory
own the controls and native player. Never increase editor, image or archive
limits to pass a media case. Waveform inspection alone is not playback.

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
worker. Linux still rejects PDF preview. The Windows prototype adds no audio or video playback.

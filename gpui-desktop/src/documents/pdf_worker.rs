//! Re-exec this exact binary before GPUI, the profile or SSH starts.
//! One immutable input, one raster. No document paths, URLs or writable
//! staging copies are passed to the renderer. Neither transport is an
//! operating-system sandbox.
use image::RgbaImage;
use std::{
    io::{self, Read, Write},
    process::Command,
    time::Duration,
};

#[cfg(target_os = "macos")]
#[path = "pdf_worker/macos.rs"]
mod platform;
#[cfg(windows)]
#[path = "pdf_worker/windows.rs"]
mod platform;

pub(super) const INPUT_LIMIT: usize = super::preview::INPUT_LIMIT;
const MAX_PAGES: u32 = 512;
const EDGE: u32 = 1280;
pub(super) const PAGE_BUDGET: usize = (EDGE * EDGE * 4) as usize;
const TIMEOUT: Duration = Duration::from_secs(6);
const FLAG: &str = "--vibeshell-pdf-worker-v1";
const INVALID: &str = "Cannot preview this PDF (damaged, locked or beyond preview limits).";

pub(crate) fn run_if_requested() {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|arg| arg == FLAG) && args.next().is_none() {
        std::process::exit(if child().is_ok() { 0 } else { 1 });
    }
}

fn child() -> io::Result<()> {
    platform::child()
}

fn render_request(mut input: impl Read) -> io::Result<(u32, RgbaImage)> {
    let index = number(&mut input)?;
    let len = number(&mut input)? as usize;
    if !(1..=MAX_PAGES).contains(&index) || !(1..=INPUT_LIMIT).contains(&len) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; len];
    input.read_exact(&mut bytes)?;
    platform::rasterize(&bytes, index).ok_or(io::ErrorKind::InvalidData.into())
}

fn write_reply(mut output: impl Write, count: u32, image: RgbaImage) -> io::Result<()> {
    for value in [count, image.width(), image.height()] {
        output.write_all(&value.to_be_bytes())?;
    }
    output.write_all(&image)?;
    output.flush()
}

fn number(stream: &mut impl Read) -> io::Result<u32> {
    let mut value = [0; 4];
    stream.read_exact(&mut value)?;
    Ok(u32::from_be_bytes(value))
}

#[cfg(test)]
#[test]
#[ignore = "Invoked as a child by the PDF harness, not a standalone test"]
fn renderer_child() {
    // Never terminate the regular harness when explicitly running ignored tests.
    if std::env::var_os("VIBESHELL_PDF_TEST_CHILD").is_some() {
        std::process::exit(if child().is_ok() { 0 } else { 1 });
    }
}

pub(super) fn render(bytes: &[u8], index: u32) -> Result<(u32, RgbaImage), &'static str> {
    if bytes.len() > INPUT_LIMIT {
        return Err("PDF preview is limited to 64 MiB.");
    }
    if !bytes.starts_with(b"%PDF-") || !(1..=MAX_PAGES).contains(&index) {
        return Err(INVALID);
    }
    platform::request(bytes, index, TIMEOUT).map_err(|e| match e.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => "PDF page timed out.",
        _ => INVALID,
    })
}

fn worker_command() -> io::Result<Command> {
    let mut command = Command::new(std::env::current_exe()?);
    command.env_clear();
    #[cfg(not(test))]
    command.arg(FLAG);
    #[cfg(test)]
    command.env("VIBESHELL_PDF_TEST_CHILD", "1").args([
        "--exact",
        "documents::pdf_worker::renderer_child",
        "--ignored",
    ]);
    Ok(command)
}

fn read_header(input: &mut impl Read, index: u32) -> io::Result<(u32, RgbaImage)> {
    let count = number(input)?;
    let width = number(input)?;
    let height = number(input)?;
    if !(index..=MAX_PAGES).contains(&count)
        || !(1..=EDGE).contains(&width)
        || !(1..=EDGE).contains(&height)
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok((count, RgbaImage::new(width, height)))
}

// Byte-identical to docs/gpui-qa/generate_binary_preview_fixture.py:pdf().
// ASCII only: accepting this as an editable UTF-8 file would be a regression.
#[cfg(test)]
pub(crate) const FIXTURE: &str = concat!(
    "%PDF-1.4\n",
    "1 0 obj\n",
    "<< /Type /Catalog /Pages 2 0 R >>\n",
    "endobj\n",
    "2 0 obj\n",
    "<< /Type /Pages /Kids [5 0 R 7 0 R] /Count 2 >>\n",
    "endobj\n",
    "3 0 obj\n",
    "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\n",
    "endobj\n",
    "4 0 obj\n",
    "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>\n",
    "endobj\n",
    "5 0 obj\n",
    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 512 320] /Resources << /Font << /F1 3 0 R /F2 4 0 R >> >> /Contents 6 0 R >>\n",
    "endobj\n",
    "6 0 obj\n",
    "<< /Length 160 >>\n",
    "stream\n",
    "1 0 0 rg\n",
    "n 32 80 448 160 re f*\n",
    ".04 .06 .1 rg\n",
    "BT /F2 26 Tf 32 264 Td (PAGE 1   /   ALPHA) Tj ET\n",
    "BT /F1 14 Tf 32 44 Td (VibeShell   /   PDF preview sample) Tj ET\n",
    "endstream\n",
    "endobj\n",
    "7 0 obj\n",
    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 512 320] /Resources << /Font << /F1 3 0 R /F2 4 0 R >> >> /Contents 8 0 R >>\n",
    "endobj\n",
    "8 0 obj\n",
    "<< /Length 160 >>\n",
    "stream\n",
    "0 .5 1 rg\n",
    "n 32 80 448 160 re f*\n",
    ".04 .06 .1 rg\n",
    "BT /F2 26 Tf 32 264 Td (PAGE 2   /   BETA) Tj ET\n",
    "BT /F1 14 Tf 32 44 Td (VibeShell   /   PDF preview sample) Tj ET\n",
    "endstream\n",
    "endobj\n",
    "xref\n",
    "0 9\n",
    "0000000000 65535 f \n",
    "0000000009 00000 n \n",
    "0000000058 00000 n \n",
    "0000000121 00000 n \n",
    "0000000191 00000 n \n",
    "0000000266 00000 n \n",
    "0000000402 00000 n \n",
    "0000000612 00000 n \n",
    "0000000748 00000 n \n",
    "trailer\n",
    "<< /Size 9 /Root 1 0 R >>\n",
    "startxref\n",
    "958\n",
    "%%EOF\n",
);

#[cfg(test)]
#[test]
fn pdf_worker_enforces_limits_and_rejects_incomplete_results() {
    let pdf = FIXTURE.as_bytes();
    assert!(render(pdf, 0).is_err());
    assert!(render(pdf, 3).is_err());
    assert!(render(pdf, MAX_PAGES + 1).is_err());
    assert!(render(b"%PDF-1.4\n%%EOF", 1).is_err());
    assert!(render(&vec![0; INPUT_LIMIT + 1], 1).is_err());
    assert_eq!(
        platform::request(pdf, 1, Duration::ZERO)
            .unwrap_err()
            .kind(),
        io::ErrorKind::TimedOut
    );
    for header in [
        [0, 1, 1],
        [1, EDGE + 1, 1],
        [MAX_PAGES + 1, 1, 1],
        [2, 32, 32],
    ] {
        let packet: Vec<_> = header.into_iter().flat_map(u32::to_be_bytes).collect();
        assert!(
            read_header(&mut packet.as_slice(), 1)
                .and_then(|(_, mut pixels)| { (&packet[12..]).read_exact(&mut pixels) })
                .is_err()
        );
    }
}

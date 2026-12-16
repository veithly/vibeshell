//! macOS: re-exec this exact binary before GPUI, the profile or SSH starts.
//! One private socketpair, one immutable input and one raster. No document
//! paths, URLs, temp files, inherited environment or shell. This bounds the
//! job lifetime and output, not all of Quartz's internal allocations.
use image::RgbaImage;
use std::{
    io::{self, Read, Write},
    os::{
        fd::{AsFd, OwnedFd},
        unix::net::UnixStream,
    },
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub(super) const INPUT_LIMIT: usize = 8 * 1024 * 1024;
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

// stdin is a duplex Unix socket. Even in the test runner, regular stdout
// and stderr can never become part of the bitmap protocol.
fn child() -> io::Result<()> {
    let mut stream = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    stream.peer_addr()?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let index = number(&mut stream)?;
    let len = number(&mut stream)? as usize;
    if !(1..=MAX_PAGES).contains(&index) || !(1..=INPUT_LIMIT).contains(&len) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; len];
    stream.read_exact(&mut bytes)?;
    let (count, image) = quartz(&bytes, index).ok_or(io::ErrorKind::InvalidData)?;
    for value in [count, image.width(), image.height()] {
        stream.write_all(&value.to_be_bytes())?;
    }
    stream.write_all(&image)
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
        return Err("PDF preview is limited to 8 MiB.");
    }
    if !bytes.starts_with(b"%PDF-") || !(1..=MAX_PAGES).contains(&index) {
        return Err(INVALID);
    }
    request(bytes, index, TIMEOUT).map_err(|e| match e.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => "PDF page timed out.",
        _ => INVALID,
    })
}

fn request(bytes: &[u8], index: u32, timeout: Duration) -> io::Result<(u32, RgbaImage)> {
    let deadline = Instant::now() + timeout;
    let (socket, peer) = UnixStream::pair()?;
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
    let mut proc = command
        .current_dir("/")
        .stdin(Stdio::from(OwnedFd::from(peer)))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    drop(command);
    let result = exchange(socket, deadline, bytes, index);
    // A bad reply, timeout or stuck teardown must never leave a worker behind.
    if result.is_ok() {
        while Instant::now() < deadline {
            match proc.try_wait() {
                Ok(Some(status)) if status.success() => return result,
                Ok(Some(_)) => return Err(io::ErrorKind::InvalidData.into()),
                Err(_) => break,
                Ok(None) => std::thread::sleep(Duration::from_millis(3)),
            }
        }
    }
    let _ = proc.kill();
    let _ = proc.wait();
    result.and(Err(io::ErrorKind::TimedOut.into()))
}

fn exchange(
    mut socket: UnixStream,
    deadline: Instant,
    bytes: &[u8],
    index: u32,
) -> io::Result<(u32, RgbaImage)> {
    let remaining = || {
        deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or(io::ErrorKind::TimedOut)
    };
    socket.set_write_timeout(Some(remaining()?))?;
    socket.write_all(&index.to_be_bytes())?;
    socket.write_all(&(bytes.len() as u32).to_be_bytes())?;
    for chunk in bytes.chunks(65536) {
        socket.set_write_timeout(Some(remaining()?))?;
        socket.write_all(chunk)?;
    }
    socket.set_read_timeout(Some(remaining()?))?;
    let count = number(&mut socket)?;
    let width = number(&mut socket)?;
    let height = number(&mut socket)?;
    if !(index..=MAX_PAGES).contains(&count)
        || !(1..=EDGE).contains(&width)
        || !(1..=EDGE).contains(&height)
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut pixels = RgbaImage::new(width, height);
    for chunk in pixels.chunks_mut(65536) {
        socket.set_read_timeout(Some(remaining()?))?;
        socket.read_exact(chunk)?;
    }
    Ok((count, pixels))
}

fn quartz(bytes: &[u8], index: u32) -> Option<(u32, RgbaImage)> {
    use objc2_core_foundation::{CFData, CGPoint, CGRect, CGSize};
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGColorSpace, CGContext, CGDataProvider, CGImageAlphaInfo,
        CGImageByteOrderInfo, CGPDFBox, CGPDFDocument, CGPDFPage,
    };
    let data = CFData::from_bytes(bytes);
    let provider = CGDataProvider::with_cf_data(Some(&data))?;
    let doc = CGPDFDocument::with_provider(Some(&provider))?;
    if !CGPDFDocument::is_unlocked(Some(&doc)) {
        return None;
    }
    let count = u32::try_from(CGPDFDocument::number_of_pages(Some(&doc))).ok()?;
    if !(index..=MAX_PAGES).contains(&count) {
        return None;
    }
    let page = CGPDFDocument::page(Some(&doc), index as usize)?;
    let bounds = CGPDFPage::box_rect(Some(&page), CGPDFBox::CropBox);
    let (mut w, mut h) = (bounds.size.width, bounds.size.height);
    if !(1.0..=20000.).contains(&w)
        || !(1.0..=20000.).contains(&h)
        || !bounds.origin.x.is_finite()
        || !bounds.origin.y.is_finite()
    {
        return None;
    }
    match CGPDFPage::rotation_angle(Some(&page)).rem_euclid(360) {
        90 | 270 => std::mem::swap(&mut w, &mut h),
        0 | 180 => (),
        _ => return None,
    }
    let scale = f64::from(EDGE) / w.max(h);
    let width = ((w * scale).round() as u32).clamp(1, EDGE);
    let height = ((h * scale).round() as u32).clamp(1, EDGE);
    // Quartz may center a small crop at its original point size instead
    // of enlarging it. Normalize rotation/crop first, scale explicitly.
    let dest = CGRect::new(CGPoint::ZERO, CGSize::new(w, h));
    let matrix = CGPDFPage::drawing_transform(Some(&page), CGPDFBox::CropBox, dest, 0, true);
    if ![matrix.a, matrix.b, matrix.c, matrix.d, matrix.tx, matrix.ty]
        .iter()
        .all(|x| x.is_finite())
    {
        return None;
    }

    // Opaque white paper. Little-endian premultiplied ARGB is BGRA in
    // memory, the byte order GPUI uses for RenderImage.
    let mut pixels = RgbaImage::from_pixel(width, height, image::Rgba([255; 4]));
    let rgb = CGColorSpace::new_device_rgb()?;
    // SAFETY: exactly height tightly packed rows of width * 4 bytes. The
    // context is dropped before this allocation is read, moved or released.
    let context = unsafe {
        CGBitmapContextCreate(
            pixels.as_mut_ptr().cast(),
            width as usize,
            height as usize,
            8,
            width as usize * 4,
            Some(&rgb),
            CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0,
        )?
    };
    CGContext::scale_ctm(Some(&context), scale, scale);
    CGContext::concat_ctm(Some(&context), matrix);
    CGContext::draw_pdf_page(Some(&context), Some(&page));
    drop(context);
    Some((count, pixels))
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
        request(pdf, 1, Duration::ZERO).unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
    for header in [
        [0, 1, 1],
        [1, EDGE + 1, 1],
        [MAX_PAGES + 1, 1, 1],
        [2, 32, 32],
    ] {
        let (socket, mut peer) = UnixStream::pair().unwrap();
        for n in header {
            peer.write_all(&n.to_be_bytes()).unwrap();
        }
        peer.shutdown(std::net::Shutdown::Write).unwrap();
        assert!(exchange(socket, Instant::now() + TIMEOUT, pdf, 1).is_err());
    }
}

//! macOS: one duplex Unix socket and Quartz page rendering.
use super::{EDGE, MAX_PAGES, TIMEOUT, read_header, render_request, worker_command, write_reply};
use image::RgbaImage;
use std::{
    io::{self, Read, Write},
    os::{
        fd::{AsFd, OwnedFd},
        unix::net::UnixStream,
    },
    process::Stdio,
    time::{Duration, Instant},
};

pub(super) fn child() -> io::Result<()> {
    let mut stream = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    stream.peer_addr()?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let (count, image) = render_request(&mut stream)?;
    write_reply(&mut stream, count, image)
}

pub(super) fn request(bytes: &[u8], index: u32, timeout: Duration) -> io::Result<(u32, RgbaImage)> {
    let deadline = Instant::now() + timeout;
    let (socket, peer) = UnixStream::pair()?;
    let mut command = worker_command()?;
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
    let (count, mut pixels) = read_header(&mut socket, index)?;
    for chunk in pixels.chunks_mut(65536) {
        socket.set_read_timeout(Some(remaining()?))?;
        socket.read_exact(chunk)?;
    }
    Ok((count, pixels))
}

pub(super) fn rasterize(bytes: &[u8], index: u32) -> Option<(u32, RgbaImage)> {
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

//! Windows opt-in: WinRT renders a single in-memory page. The named-program
//! surface is only the current executable, and no PDF-selected path is passed.
use super::{
    EDGE, MAX_PAGES, PAGE_BUDGET, read_header, render_request, worker_command, write_reply,
};
use image::{GenericImageView, ImageDecoder, ImageFormat, ImageReader, Limits, RgbaImage};
use std::{
    ffi::OsString,
    io::{self, Cursor, Read, Write},
    os::windows::{ffi::OsStringExt, io::AsRawHandle, process::CommandExt},
    process::{Child, Stdio},
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{CloseHandle, HANDLE},
    System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        },
        SystemInformation::GetSystemWindowsDirectoryW,
        Threading::CREATE_NO_WINDOW,
    },
};

// WinRT interprets the requested extent as DIPs. Actual output can be
// larger, so keep the initial request conservative and validate the PNG
// geometry before allocating its decoded pixels.
const DIP_EDGE: u32 = 640;
const WORKER_MEMORY: usize = 512 * 1024 * 1024;

struct Job(HANDLE);

impl Job {
    fn new() -> io::Result<Self> {
        // SAFETY: default non-inheritable handle, unnamed; no shared job or
        // preexisting process is accessed. The info buffer has the exact SDK type.
        unsafe {
            let job = Self(
                CreateJobObjectW(None, windows::core::PCWSTR::null()).map_err(io::Error::other)?,
            );
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_ACTIVE_PROCESS
                | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                | JOB_OBJECT_LIMIT_PROCESS_MEMORY;
            limits.BasicLimitInformation.ActiveProcessLimit = 1;
            limits.ProcessMemoryLimit = WORKER_MEMORY;
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of_val(&limits) as u32,
            )
            .map_err(io::Error::other)?;
            Ok(job)
        }
    }

    fn assign(&self, child: &Child) -> io::Result<()> {
        // SAFETY: child was just spawned and owns this process handle while
        // our job handle is live. Inputs are not written until assignment succeeds.
        unsafe { AssignProcessToJobObject(self.0, HANDLE(child.as_raw_handle())) }
            .map_err(io::Error::other)
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: this is the owned handle returned by CreateJobObjectW.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

pub(super) fn child() -> io::Result<()> {
    let (count, image) = render_request(io::stdin().lock())?;
    // stderr is reserved for this binary protocol; stdout, including any
    // libtest harness text, is discarded by the spawning code.
    write_reply(io::stderr().lock(), count, image)
}

fn system_directory() -> io::Result<OsString> {
    let mut wide = vec![0; 32768];
    // SAFETY: the SDK receives a live UTF-16 buffer of this exact capacity.
    let len = unsafe { GetSystemWindowsDirectoryW(Some(&mut wide)) } as usize;
    if len == 0 || len >= wide.len() {
        return Err(io::ErrorKind::NotFound.into());
    }
    let value = OsString::from_wide(&wide[..len]);
    if !std::path::Path::new(&value).is_absolute() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(value)
}

pub(super) fn request(bytes: &[u8], index: u32, timeout: Duration) -> io::Result<(u32, RgbaImage)> {
    let deadline = Instant::now() + timeout;
    let mut command = worker_command()?;
    // WinRT cannot activate its system stream class in an empty environment.
    // Pass only the OS directory, not app settings, paths, or credentials.
    command.env("SystemRoot", system_directory()?);
    if let Some(path) = std::env::current_exe()?.parent() {
        command.current_dir(path);
    }
    let job = Job::new()?;
    let mut child = command
        .creation_flags(CREATE_NO_WINDOW.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Err(err) = job.assign(&child) {
        // No bytes were sent. Refuse to decode outside the limits.
        let _ = child.kill();
        let _ = child.wait();
        return Err(err);
    }
    let mut input = child.stdin.take().expect("piped child stdin");
    let mut output = child.stderr.take().expect("piped child stderr");
    std::thread::scope(|scope| {
        let stream = std::thread::Builder::new().spawn_scoped(scope, move || {
            input.write_all(&index.to_be_bytes())?;
            input.write_all(&(bytes.len() as u32).to_be_bytes())?;
            input.write_all(bytes)?;
            drop(input);
            let (count, mut pixels) = read_header(&mut output, index)?;
            output.read_exact(&mut pixels)?;
            let mut extra = [0];
            if output.read(&mut extra)? != 0 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            Ok((count, pixels))
        });
        let status = match stream {
            Ok(_) => {
                let result = loop {
                    if Instant::now() >= deadline {
                        break Err(io::ErrorKind::TimedOut.into());
                    }
                    match child.try_wait() {
                        Ok(Some(status)) => break Ok(status),
                        Err(error) => break Err(error),
                        Ok(None) => (),
                    }
                    std::thread::sleep(Duration::from_millis(3));
                };
                result
            }
            Err(ref err) => Err(io::Error::new(err.kind(), "Cannot start PDF pipe worker.")),
        };
        // Kill before joining even if the renderer could not consume its input
        // or the reply came on a bad pipe. The job guarantees no other child
        // can keep the pipes open.
        drop(job);
        let _ = child.wait();
        let status = status?;
        if !status.success() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        stream?
            .join()
            .map_err(|_| io::Error::other("PDF pipe worker failed."))?
    })
}

pub(super) fn rasterize(bytes: &[u8], index: u32) -> Option<(u32, RgbaImage)> {
    use windows::{
        Data::Pdf::{PdfDocument, PdfPageRenderOptions},
        Graphics::Imaging::BitmapEncoder,
        Storage::Streams::{DataReader, DataWriter, InMemoryRandomAccessStream},
        UI::Color,
        Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
    };
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // SAFETY: paired with successful initialization on this thread.
            unsafe { RoUninitialize() }
        }
    }
    // SAFETY: this is the dedicated child; both initialization and all use
    // and teardown of WinRT objects are scoped to this thread.
    unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.ok()?;
    let _apartment = Apartment;
    let input = InMemoryRandomAccessStream::new().ok()?;
    let writer = DataWriter::CreateDataWriter(&input.GetOutputStreamAt(0).ok()?).ok()?;
    writer.WriteBytes(bytes).ok()?;
    if writer.StoreAsync().ok()?.join().ok()? as usize != bytes.len() {
        return None;
    }
    writer.DetachStream().ok()?;
    input.Seek(0).ok()?;
    let document = PdfDocument::LoadFromStreamAsync(&input).ok()?.join().ok()?;
    let count = document.PageCount().ok()?;
    if !(index..=MAX_PAGES).contains(&count) {
        return None;
    }
    let page = document.GetPage(index.checked_sub(1)?).ok()?;
    let size = page.Size().ok()?;
    let (w, h) = (size.Width, size.Height);
    if !(1.0..=30000.0).contains(&w) || !(1.0..=30000.0).contains(&h) {
        return None;
    }
    let scale = DIP_EDGE as f32 / w.max(h);
    let width = ((w * scale).round() as u32).clamp(1, DIP_EDGE);
    let height = ((h * scale).round() as u32).clamp(1, DIP_EDGE);

    let output = InMemoryRandomAccessStream::new().ok()?;
    let options = PdfPageRenderOptions::new().ok()?;
    options.SetDestinationWidth(width).ok()?;
    options.SetDestinationHeight(height).ok()?;
    options
        .SetBackgroundColor(Color {
            A: 255,
            R: 255,
            G: 255,
            B: 255,
        })
        .ok()?;
    options
        .SetBitmapEncoderId(BitmapEncoder::PngEncoderId().ok()?)
        .ok()?;
    page.RenderWithOptionsToStreamAsync(&output, &options)
        .ok()?
        .join()
        .ok()?;
    page.Close().ok()?;
    let len = usize::try_from(output.Size().ok()?).ok()?;
    if !(1..=PAGE_BUDGET + 64 * 1024).contains(&len) {
        return None;
    }
    let reader = DataReader::CreateDataReader(&output.GetInputStreamAt(0).ok()?).ok()?;
    if reader.LoadAsync(len as u32).ok()?.join().ok()? as usize != len {
        return None;
    }
    let mut png = vec![0; len];
    reader.ReadBytes(&mut png).ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(EDGE);
    limits.max_image_height = Some(EDGE);
    limits.max_alloc = Some((PAGE_BUDGET * 2) as u64);
    let mut decoder = ImageReader::with_format(Cursor::new(png), ImageFormat::Png);
    decoder.limits(limits);
    let decoder = decoder.into_decoder().ok()?;
    // Actual pixels need not equal the requested DIPs. Accept only bounded
    // renderer output and preserve the requested aspect ratio within rounding.
    let (actual_width, actual_height) = decoder.dimensions();
    let aspect_error = (i64::from(actual_width) * i64::from(height)
        - i64::from(actual_height) * i64::from(width))
    .unsigned_abs();
    if !(1..=EDGE).contains(&actual_width)
        || !(1..=EDGE).contains(&actual_height)
        || aspect_error > u64::from(2 * (width + height))
        || decoder.total_bytes() > PAGE_BUDGET as u64
    {
        return None;
    }
    let image = image::DynamicImage::from_decoder(decoder).ok()?;
    debug_assert_eq!(image.dimensions(), (actual_width, actual_height));
    let mut pixels = image.into_rgba8();
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    Some((count, pixels))
}

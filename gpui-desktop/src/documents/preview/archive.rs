//! List-only archive reader. Never turn an entry name into an OS path,
//! extract members, follow links, or feed member bytes back into previews.
use std::io::Read;

const MAX_ENTRIES: usize = 5_000;
const MAX_NAMES: usize = 4 * 1024 * 1024;
const MAX_EXPANDED: usize = 64 * 1024 * 1024;
const CORRUPT: &str = "Invalid or truncated archive.";
const UNSUPPORTED: &str = "Unsupported archive variant.";
const LIMIT: &str = "Archive directory exceeds the preview limit.";

pub(in crate::documents) struct Archive {
    pub entries: Vec<Entry>,
    pub memory: usize,
}

pub(in crate::documents) struct Entry {
    pub name: String,
    pub size: u64,
    pub folder: bool,
}

impl Archive {
    fn new() -> Self {
        Self {
            entries: Vec::new(),
            memory: 0,
        }
    }

    fn push(&mut self, name: &str, size: u64, folder: bool) -> Result<(), &'static str> {
        if name.is_empty() {
            return Err(CORRUPT);
        }
        if self.entries.len() >= MAX_ENTRIES || name.len() > 4096 {
            return Err(LIMIT);
        }
        // These are labels, not destinations. Keep controls, newlines and
        // direction overrides from moving the size or disguising a suffix.
        let name: String = name
            .chars()
            .map(|c| {
                if c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
                {
                    '�'
                } else {
                    c
                }
            })
            .collect();
        self.memory += name.capacity() + std::mem::size_of::<Entry>();
        if self.memory > MAX_NAMES {
            return Err(LIMIT);
        }
        self.entries.push(Entry { name, size, folder });
        Ok(())
    }

    pub fn matches(&self, pattern: &str) -> Vec<usize> {
        let pattern = pattern.trim().to_lowercase();
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| pattern.is_empty() || entry.name.to_lowercase().contains(&pattern))
            .map(|(ix, _)| ix)
            .collect()
    }
}

// Every numeric field below is inside a previously checked fixed-size header.
fn word(data: &[u8], index: usize) -> usize {
    u16::from_le_bytes([data[index], data[index + 1]]) as usize
}

fn dword(data: &[u8], index: usize) -> u32 {
    u32::from_le_bytes([
        data[index],
        data[index + 1],
        data[index + 2],
        data[index + 3],
    ])
}

pub(super) fn zip(bytes: &[u8]) -> Result<Archive, &'static str> {
    let mut list = Archive::new();
    // EOCD is followed only by its comment. Ignore any signature-like bytes
    // embedded in a comment unless its declared length reaches the actual end.
    let end = (bytes.len().saturating_sub(65_557)..=bytes.len().checked_sub(22).ok_or(CORRUPT)?)
        .rev()
        .find(|&i| {
            bytes[i..].starts_with(b"PK\x05\x06") && i + 22 + word(bytes, i + 20) == bytes.len()
        })
        .ok_or(CORRUPT)?;
    let footer = &bytes[end..];
    let count = word(footer, 10);
    if dword(footer, 4) != 0 || word(footer, 8) != count || count == 0xffff {
        return Err(UNSUPPORTED);
    }
    if count > MAX_ENTRIES {
        return Err(LIMIT);
    }
    let offset = dword(footer, 16) as usize;
    if offset > end || end - offset != dword(footer, 12) as usize {
        return Err(CORRUPT);
    }
    let mut directory = &bytes[offset..end];
    let data = &bytes[..offset];
    for _ in 0..count {
        let header = directory.get(..46).ok_or(CORRUPT)?;
        if !header.starts_with(b"PK\x01\x02") {
            return Err(CORRUPT);
        }
        let name_end = 46 + word(header, 28);
        let next = name_end + word(header, 30) + word(header, 32);
        let name = directory.get(46..name_end).ok_or(CORRUPT)?;
        directory = directory.get(next..).ok_or(CORRUPT)?;
        let size = dword(header, 24);
        if word(header, 34) != 0 || size == u32::MAX || dword(header, 20) == u32::MAX {
            return Err(UNSUPPORTED);
        }
        let local = data.get(dword(header, 42) as usize..).ok_or(CORRUPT)?;
        if local.len() < 30 || !local.starts_with(b"PK\x03\x04") {
            return Err(CORRUPT);
        }
        let start = 30 + word(local, 26);
        if local.get(30..start) != Some(name)
            || local
                .len()
                .checked_sub(start + word(local, 28))
                .is_none_or(|len| len < dword(header, 20) as usize)
        {
            return Err(CORRUPT);
        }
        list.push(
            &String::from_utf8_lossy(name),
            size as u64,
            name.ends_with(b"/"),
        )?;
    }
    if !directory.is_empty() {
        return Err(CORRUPT);
    }
    Ok(list)
}

fn field(bytes: &[u8]) -> &[u8] {
    &bytes[..bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len())]
}

fn octal(bytes: &[u8]) -> Result<usize, &'static str> {
    let value = std::str::from_utf8(field(bytes))
        .map_err(|_| UNSUPPORTED)?
        .trim();
    usize::from_str_radix(value, 8).map_err(|_| CORRUPT)
}

pub(super) fn tar(mut bytes: &[u8]) -> Result<Archive, &'static str> {
    let mut list = Archive::new();
    let mut next_name = None;
    loop {
        let header = bytes.get(..512).ok_or(CORRUPT)?;
        if header.iter().all(|&b| b == 0) {
            if next_name.is_some() || bytes.len() < 1024 || bytes.iter().any(|&b| b != 0) {
                return Err(CORRUPT);
            }
            return Ok(list);
        }
        let checksum = header
            .iter()
            .enumerate()
            .map(|(i, &b)| {
                if (148..156).contains(&i) {
                    32
                } else {
                    b as usize
                }
            })
            .sum::<usize>();
        if checksum != octal(&header[148..156])? {
            return Err(CORRUPT);
        }
        let size = octal(&header[124..136])?;
        let after_header = &bytes[512..];
        let data = after_header.get(..size).ok_or(CORRUPT)?;
        bytes = after_header
            .get(size.div_ceil(512) * 512..)
            .ok_or(CORRUPT)?;
        match header[156] {
            b'L' => {
                if data.len() > 4097 {
                    return Err(LIMIT);
                }
                next_name = Some(String::from_utf8_lossy(field(data)).into_owned());
                continue;
            }
            b'x' | b'g' => {
                // Per-file path overrides are UTF-8. Reject size overrides:
                // they would change where to find the next header.
                let records = std::str::from_utf8(data).map_err(|_| UNSUPPORTED)?;
                for record in records.lines() {
                    let (_, property) = record.split_once(' ').ok_or(CORRUPT)?;
                    if let Some(path) = property.strip_prefix("path=") {
                        if header[156] == b'g' || path.len() > 4096 {
                            return Err(UNSUPPORTED);
                        }
                        next_name = Some(path.to_owned());
                    }
                    if property.starts_with("size=") {
                        return Err(UNSUPPORTED);
                    }
                }
                continue;
            }
            b'K' => continue,
            0 | b'0' | b'1' | b'2' | b'5' => (),
            _ => return Err(UNSUPPORTED),
        }
        let name = next_name.take().unwrap_or_else(|| {
            let name = String::from_utf8_lossy(field(&header[..100]));
            let prefix = field(&header[345..500]);
            if !prefix.is_empty() && &header[257..263] == b"ustar\0" {
                format!("{}/{name}", String::from_utf8_lossy(prefix))
            } else {
                name.into_owned()
            }
        });
        list.push(
            &name,
            size as u64,
            header[156] == b'5' || name.ends_with('/'),
        )?;
    }
}

pub(super) fn tgz(bytes: &[u8]) -> Result<Archive, &'static str> {
    let mut decoded = Vec::new();
    flate2::read::MultiGzDecoder::new(bytes)
        .take(MAX_EXPANDED as u64 + 1)
        .read_to_end(&mut decoded)
        .map_err(|_| CORRUPT)?;
    if decoded.len() > MAX_EXPANDED {
        return Err(LIMIT);
    }
    tar(&decoded)
}

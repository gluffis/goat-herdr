//! Loading kitty images from the transmission media (Ghostty's
//! graphics_image.zig LoadingImage).

use super::command::{Command, Compression, Control, Display, Format, Medium, Quiet, Response};
use super::{Image, ImageData, ImageError};
use crate::pane_graphics_files::{FileStore, OwnedExport};
use std::sync::{Arc, OnceLock};

pub(crate) const MAX_DIMENSION: u32 = 10_000;
pub(crate) const MAX_SIZE: usize = 400 * 1024 * 1024;

/// Which media an embedder allows (Ghostty's LoadingImage.Limits).
#[derive(Clone, Debug, Default)]
pub(crate) struct Limits {
    pub file: bool,
    pub temporary_dir: Option<String>,
    pub shared_memory: bool,
    /// Retain uncompressed RGBA files as immutable host snapshots instead of
    /// reading their pixels (herdr's native source forwarding).
    pub snapshot_file: bool,
}

pub(crate) struct LoadingImage {
    pub image: Image,
    pub data: Vec<u8>,
    pub display: Option<Display>,
    pub quiet: Quiet,
    pub response: Response,
    pub frame: Option<FrameContext>,
}

#[derive(Clone, Copy)]
pub(crate) struct FrameContext {
    pub cmd: super::command::AnimationFrameLoading,
    pub image_generation: u64,
}

impl LoadingImage {
    pub(crate) fn init(cmd: &Command, limits: &Limits) -> Result<LoadingImage, ImageError> {
        let Some(t) = cmd.transmission() else {
            return Err(ImageError::InvalidData);
        };
        if t.format_unknown {
            return Err(ImageError::UnsupportedFormat);
        }
        let snapshot = limits.snapshot_file
            && matches!(
                cmd.control,
                Control::Transmit(_) | Control::TransmitAndDisplay(..)
            );
        let mut result = LoadingImage {
            image: Image {
                id: t.image_id,
                number: t.image_number,
                width: t.width,
                height: t.height,
                compression: t.compression,
                format: t.format,
                transient: t.transient,
                ..Image::default()
            },
            data: Vec::new(),
            display: cmd.display(),
            quiet: cmd.quiet,
            response: Response::new(t.image_id, t.image_number, t.placement_id),
            frame: None,
        };
        if t.medium == Medium::Direct {
            result.add_data(&cmd.data)?;
            return Ok(result);
        }
        let allowed = match t.medium {
            Medium::Direct => true,
            Medium::File => limits.file,
            Medium::TemporaryFile => limits.temporary_dir.is_some(),
            Medium::SharedMemory => limits.shared_memory,
        };
        if !allowed {
            return Err(ImageError::UnsupportedMedium);
        }
        if cmd.data.contains(&0) {
            return Err(ImageError::InvalidData);
        }
        match t.medium {
            Medium::Direct => {}
            Medium::File | Medium::TemporaryFile => {
                result.read_file(t, &cmd.data, limits, snapshot)?
            }
            Medium::SharedMemory => result.read_shared_memory(t, &cmd.data)?,
        }
        Ok(result)
    }

    pub(crate) fn add_data(&mut self, data: &[u8]) -> Result<(), ImageError> {
        if data.is_empty() {
            return Ok(());
        }
        if self.data.len() + data.len() > MAX_SIZE {
            return Err(ImageError::InvalidData);
        }
        self.data.extend_from_slice(data);
        Ok(())
    }

    #[cfg(unix)]
    fn read_file(
        &mut self,
        t: super::command::Transmission,
        path: &[u8],
        limits: &Limits,
        snapshot: bool,
    ) -> Result<(), ImageError> {
        use std::io::{Read, Seek, SeekFrom};
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::FileTypeExt;
        let path = std::path::Path::new(std::ffi::OsStr::from_bytes(path));
        let mut file = std::fs::File::open(path).map_err(|_| ImageError::InvalidData)?;
        let abs = real_path(&file).ok_or(ImageError::InvalidData)?;
        let abs_bytes = abs.as_os_str().as_bytes();
        if abs_bytes.starts_with(b"/proc/")
            || abs_bytes.starts_with(b"/sys/")
            || (abs_bytes.starts_with(b"/dev/") && !abs_bytes.starts_with(b"/dev/shm/"))
        {
            return Err(ImageError::InvalidData);
        }
        // The temporary file is deleted however loading ends, once it passed
        // the directory and name checks.
        struct Unlink(Option<std::path::PathBuf>);
        impl Drop for Unlink {
            fn drop(&mut self) {
                if let Some(p) = self.0.take() {
                    let _ = std::fs::remove_file(p);
                }
            }
        }
        let mut _unlink = Unlink(None);
        if t.medium == Medium::TemporaryFile {
            let dir = limits.temporary_dir.as_deref().unwrap_or("");
            if !path_in_temp_dir(dir, abs_bytes) {
                return Err(ImageError::TemporaryFileNotInTempDir);
            }
            if !abs_bytes
                .windows(b"tty-graphics-protocol".len())
                .any(|w| w == b"tty-graphics-protocol")
            {
                return Err(ImageError::TemporaryFileNotNamedCorrectly);
            }
            _unlink.0 = Some(abs.clone());
        }
        let meta = file.metadata().map_err(|_| ImageError::InvalidData)?;
        let ft = meta.file_type();
        if !ft.is_file() || ft.is_fifo() {
            return Err(ImageError::InvalidData);
        }
        if snapshot {
            if let Some(expected) = native_file_expected_len(t) {
                use std::os::fd::AsRawFd;
                if let Ok(source) = native_sources().snapshot(file.as_raw_fd() as i64, expected) {
                    if source.len() != expected {
                        return Err(ImageError::InvalidData);
                    }
                    self.image.data = ImageData::NativeFile(Arc::new(source));
                    return Ok(());
                }
            }
        }
        if t.offset > 0 {
            file.seek(SeekFrom::Start(t.offset as u64))
                .map_err(|_| ImageError::InvalidData)?;
        }
        let mut data = Vec::new();
        if t.size > 0 {
            let size = t.size as usize;
            if size > MAX_SIZE {
                return Err(ImageError::InvalidData);
            }
            data.resize(size, 0);
            file.read_exact(&mut data)
                .map_err(|_| ImageError::InvalidData)?;
        } else {
            let read = (&mut file)
                .take(MAX_SIZE as u64 + 1)
                .read_to_end(&mut data)
                .map_err(|_| ImageError::InvalidData)?;
            if read > MAX_SIZE {
                return Err(ImageError::InvalidData);
            }
        }
        self.data = data;
        Ok(())
    }

    #[cfg(not(unix))]
    fn read_file(
        &mut self,
        _t: super::command::Transmission,
        _path: &[u8],
        _limits: &Limits,
        _snapshot: bool,
    ) -> Result<(), ImageError> {
        Err(ImageError::UnsupportedMedium)
    }

    #[cfg(unix)]
    fn read_shared_memory(
        &mut self,
        t: super::command::Transmission,
        name: &[u8],
    ) -> Result<(), ImageError> {
        if name.len() < 2 || name.len() > 255 || name[0] != b'/' || name[1..].contains(&b'/') {
            return Err(ImageError::InvalidData);
        }
        let cname = std::ffi::CString::new(name).map_err(|_| ImageError::InvalidData)?;
        // SAFETY: cname is a valid NUL-terminated string.
        let fd = unsafe { libc::shm_open(cname.as_ptr(), libc::O_RDONLY, 0) };
        if fd < 0 {
            return Err(ImageError::InvalidData);
        }
        struct Shm(libc::c_int, std::ffi::CString);
        impl Drop for Shm {
            fn drop(&mut self) {
                // SAFETY: fd came from shm_open and the name is valid.
                unsafe {
                    libc::close(self.0);
                    libc::shm_unlink(self.1.as_ptr());
                }
            }
        }
        let shm = Shm(fd, cname);
        let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: fstat fills st on success.
        if unsafe { libc::fstat(shm.0, st.as_mut_ptr()) } != 0 {
            return Err(ImageError::InvalidData);
        }
        // SAFETY: fstat succeeded.
        let size = unsafe { st.assume_init() }.st_size;
        if size <= 0 {
            return Err(ImageError::InvalidData);
        }
        let stat_size = size as usize;
        let expected = match self.image.format {
            Format::Png => None,
            f => {
                if self.image.width > MAX_DIMENSION || self.image.height > MAX_DIMENSION {
                    return Err(ImageError::DimensionsTooLarge);
                }
                Some(self.image.width as usize * self.image.height as usize * f.bpp())
            }
        };
        let start = t.offset as usize;
        if start > stat_size {
            return Err(ImageError::InvalidData);
        }
        let available = stat_size - start;
        let len = if t.size > 0 {
            t.size as usize
        } else if self.image.compression == Compression::None && expected.is_some() {
            expected.unwrap_or(available)
        } else {
            available
        };
        if len > MAX_SIZE || len > available {
            return Err(ImageError::InvalidData);
        }
        // SAFETY: a read-only shared mapping of the whole object.
        let map = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                stat_size,
                libc::PROT_READ,
                libc::MAP_SHARED,
                shm.0,
                0,
            )
        };
        if map == libc::MAP_FAILED {
            return Err(ImageError::InvalidData);
        }
        // SAFETY: the mapping covers stat_size bytes and start + len <= it.
        let bytes = unsafe { std::slice::from_raw_parts(map.cast::<u8>().add(start), len) };
        self.data = bytes.to_vec();
        // SAFETY: unmapping the mapping created above.
        unsafe { libc::munmap(map, stat_size) };
        Ok(())
    }

    #[cfg(not(unix))]
    fn read_shared_memory(
        &mut self,
        _t: super::command::Transmission,
        _name: &[u8],
    ) -> Result<(), ImageError> {
        Err(ImageError::UnsupportedMedium)
    }

    pub(crate) fn complete(&mut self) -> Result<Image, ImageError> {
        if self.image.compression == Compression::Zlib {
            self.data = inflate_zlib(&self.data)?;
            self.image.compression = Compression::None;
        }
        if self.image.format == Format::Png {
            let png = decode_png(&self.data).ok_or(ImageError::InvalidData)?;
            self.data = png.data;
            self.image.width = png.width;
            self.image.height = png.height;
            self.image.format = Format::Rgba;
        }
        let img = &self.image;
        if img.width == 0 || img.height == 0 {
            return Err(ImageError::DimensionsRequired);
        }
        if img.width > MAX_DIMENSION || img.height > MAX_DIMENSION {
            return Err(ImageError::DimensionsTooLarge);
        }
        let expected = img.width as usize * img.height as usize * img.format.bpp();
        let actual = match &img.data {
            ImageData::NativeFile(f) => f.len(),
            _ => self.data.len(),
        };
        if self.frame.is_some() {
            if actual < expected {
                return Err(ImageError::InsufficientData);
            }
            self.data.truncate(expected);
        } else if actual != expected {
            return Err(ImageError::InvalidData);
        }
        let mut result = std::mem::take(&mut self.image);
        if !matches!(result.data, ImageData::NativeFile(_)) {
            result.data = ImageData::Complete(std::mem::take(&mut self.data));
        }
        Ok(result)
    }
}

fn native_sources() -> &'static FileStore {
    static SOURCES: OnceLock<FileStore> = OnceLock::new();
    SOURCES.get_or_init(FileStore::native_sources)
}

/// Uncompressed RGBA files up to 16 MiB are retained as host snapshots.
fn native_file_expected_len(t: super::command::Transmission) -> Option<usize> {
    if t.medium != Medium::File
        || t.format != Format::Rgba
        || t.compression != Compression::None
        || t.more_chunks
        || t.offset != 0
        || t.width == 0
        || t.height == 0
        || t.width > MAX_DIMENSION
        || t.height > MAX_DIMENSION
    {
        return None;
    }
    let len = t.width as usize * t.height as usize * 4;
    if len > 16 * 1024 * 1024 || (t.size != 0 && t.size as usize != len) {
        return None;
    }
    Some(len)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn real_path(file: &std::fs::File) -> Option<std::path::PathBuf> {
    use std::os::fd::AsRawFd;
    std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())).ok()
}

/// macOS has no /proc; F_GETPATH returns the open file's resolved path.
#[cfg(target_os = "macos")]
fn real_path(file: &std::fs::File) -> Option<std::path::PathBuf> {
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStringExt;
    let mut buf = vec![0u8; libc::PATH_MAX as usize];
    // SAFETY: the fd is open for the lifetime of `file`, and F_GETPATH writes
    // at most PATH_MAX bytes, including the terminating NUL, into `buf`.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, buf.as_mut_ptr()) } == -1 {
        return None;
    }
    let len = buf.iter().position(|&b| b == 0)?;
    buf.truncate(len);
    Some(std::ffi::OsString::from_vec(buf).into())
}

fn path_in_dir(dir: &[u8], path: &[u8]) -> bool {
    if dir.is_empty() || !path.starts_with(dir) {
        return false;
    }
    path.len() == dir.len() || dir[dir.len() - 1] == b'/' || path[dir.len()] == b'/'
}

#[cfg(unix)]
fn path_in_temp_dir(dir: &str, path: &[u8]) -> bool {
    use std::os::unix::ffi::OsStrExt;
    if path_in_dir(b"/dev/shm", path) {
        return true;
    }
    // `path` is fully resolved, so also compare against each directory's real
    // path: on macOS /tmp is a symlink to /private/tmp.
    ["/tmp", dir].into_iter().any(|dir| {
        path_in_dir(dir.as_bytes(), path)
            || std::fs::canonicalize(dir)
                .is_ok_and(|real| path_in_dir(real.as_os_str().as_bytes(), path))
    })
}

/// Inflate a zlib stream, failing past the 400 MB loading limit.
pub(crate) fn inflate_zlib(data: &[u8]) -> Result<Vec<u8>, ImageError> {
    use miniz_oxide::inflate::core::{decompress, inflate_flags, DecompressorOxide};
    use miniz_oxide::inflate::TINFLStatus;
    let mut state = Box::<DecompressorOxide>::default();
    let mut out: Vec<u8> = vec![0; (data.len() * 4).clamp(64, MAX_SIZE)];
    let mut in_pos = 0;
    let mut out_pos = 0;
    // Zig's zlib reader needs the trailer but does not check its Adler-32.
    let flags = inflate_flags::TINFL_FLAG_PARSE_ZLIB_HEADER
        | inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF
        | inflate_flags::TINFL_FLAG_IGNORE_ADLER32;
    loop {
        let more = if in_pos < data.len() {
            inflate_flags::TINFL_FLAG_HAS_MORE_INPUT
        } else {
            0
        };
        let (status, read, written) =
            decompress(&mut state, &data[in_pos..], &mut out, out_pos, flags | more);
        in_pos += read;
        out_pos += written;
        match status {
            TINFLStatus::Done => {
                out.truncate(out_pos);
                return Ok(out);
            }
            TINFLStatus::HasMoreOutput => {
                if out.len() > MAX_SIZE {
                    return Err(ImageError::DecompressionFailed);
                }
                let grow = (out.len() * 2).min(MAX_SIZE + 1);
                out.resize(grow, 0);
            }
            _ => return Err(ImageError::DecompressionFailed),
        }
    }
}

pub(crate) struct DecodedPng {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

/// herdr's PNG decoder for libghostty: 8-bit output expanded to RGBA.
pub(crate) fn decode_png(bytes: &[u8]) -> Option<DecodedPng> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let size = reader.output_buffer_size();
    if size > MAX_SIZE {
        return None;
    }
    let mut buf = vec![0; size];
    let info = reader.next_frame(&mut buf).ok()?;
    let frame = &buf[..info.buffer_size()];
    if info.bit_depth != png::BitDepth::Eight {
        return None;
    }
    let pixels = (info.width as usize) * (info.height as usize);
    let data = match info.color_type {
        png::ColorType::Rgba => frame.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity(pixels * 4);
            for rgb in frame.chunks_exact(3) {
                out.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity(pixels * 4);
            for g in frame {
                out.extend_from_slice(&[*g, *g, *g, 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity(pixels * 4);
            for ga in frame.chunks_exact(2) {
                out.extend_from_slice(&[ga[0], ga[0], ga[0], ga[1]]);
            }
            out
        }
        png::ColorType::Indexed => return None,
    };
    Some(DecodedPng {
        width: info.width,
        height: info.height,
        data,
    })
}

/// A snapshot export is shared by every placement of its image.
pub(crate) type NativeFile = Arc<OwnedExport>;

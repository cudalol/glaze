//! The files inside the installer: compressed with Windows' own LZMS and put behind the program.
//!
//! Layout: the program, then per file its name and blocks, then where the files start and `MAGIC`.

use anyhow::{Context, Result, bail, ensure};
use std::{
    fs::{self, File},
    io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf},
};
use windows::Win32::Storage::Compression::*;

const MAGIC: &[u8; 8] = b"GLAZEPK1";
const BLOCK: usize = 32 << 20;
const DAMAGED: &str = "The installer is damaged. Download it again.";

struct Compressor(COMPRESSOR_HANDLE);

impl Drop for Compressor {
    fn drop(&mut self) {
        // SAFETY: the handle is open and closed once.
        let _ = unsafe { CloseCompressor(self.0) };
    }
}

struct Decompressor(DECOMPRESSOR_HANDLE);

impl Drop for Decompressor {
    fn drop(&mut self) {
        // SAFETY: the handle is open and closed once.
        let _ = unsafe { CloseDecompressor(self.0) };
    }
}

fn compress(data: &[u8]) -> Result<Vec<u8>> {
    let mut out = vec![0; data.len() + (1 << 20)];
    let mut size = 0;
    // SAFETY: every pointer comes with the size of its buffer and outlives the call.
    unsafe {
        let mut handle = COMPRESSOR_HANDLE::default();
        CreateCompressor(COMPRESS_ALGORITHM_LZMS, None, &mut handle)?;
        let handle = Compressor(handle);
        let block = BLOCK as u32;
        let class = COMPRESS_INFORMATION_CLASS_BLOCK_SIZE;
        SetCompressorInformation(handle.0, class, (&raw const block).cast(), 4)?;
        Compress(
            handle.0,
            Some(data.as_ptr().cast()),
            data.len(),
            Some(out.as_mut_ptr().cast()),
            out.len(),
            &mut size,
        )?;
    }
    out.truncate(size);
    Ok(out)
}

fn decompress(data: &[u8], size: usize) -> Result<Vec<u8>> {
    let mut out = vec![0; size];
    let mut got = 0;
    // SAFETY: as above.
    unsafe {
        let mut handle = DECOMPRESSOR_HANDLE::default();
        CreateDecompressor(COMPRESS_ALGORITHM_LZMS, None, &mut handle)?;
        let handle = Decompressor(handle);
        Decompress(
            handle.0,
            Some(data.as_ptr().cast()),
            data.len(),
            Some(out.as_mut_ptr().cast()),
            size,
            Some(&mut got),
        )
        .context(DAMAGED)?;
    }
    ensure!(got == size, DAMAGED);
    Ok(out)
}

fn list(folder: &Path, below: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    let mut entries: Vec<_> = fs::read_dir(folder.join(below))?.collect::<Result<_, _>>()?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let name = below.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            list(folder, &name, files)?;
        } else {
            files.push(name);
        }
    }
    Ok(())
}

fn number(to: &mut impl Write, value: usize) -> Result<()> {
    Ok(to.write_all(&(value as u64).to_le_bytes())?)
}

fn read_number(from: &mut impl Read) -> Result<usize> {
    let mut bytes = [0; 8];
    from.read_exact(&mut bytes)?;
    Ok(usize::try_from(u64::from_le_bytes(bytes))?)
}

/// Writes `program` with everything in `folder` behind it to `out`.
pub fn create(program: &[u8], folder: &Path, out: &Path) -> Result<()> {
    let mut files = Vec::new();
    list(folder, Path::new(""), &mut files)?;
    let mut to = BufWriter::new(File::create(out)?);
    to.write_all(program)?;
    number(&mut to, files.len())?;
    let mut total = 0;
    for name in &files {
        total += usize::try_from(fs::metadata(folder.join(name))?.len())?;
    }
    number(&mut to, total)?;
    for name in &files {
        let data = fs::read(folder.join(name))?;
        let name = name.to_str().context("a file name is not Unicode")?;
        number(&mut to, name.len())?;
        to.write_all(name.as_bytes())?;
        number(&mut to, data.len())?;
        for block in data.chunks(BLOCK) {
            let small = compress(block)?;
            number(&mut to, small.len())?;
            to.write_all(&small)?;
        }
    }
    number(&mut to, program.len())?;
    to.write_all(MAGIC)?;
    Ok(to.flush()?)
}

/// Where the files start inside `exe`, if it has any.
pub fn start(exe: &Path) -> Result<Option<u64>> {
    let mut file = File::open(exe)?;
    let mut end = [0; 16];
    file.seek(SeekFrom::End(-16))?;
    file.read_exact(&mut end)?;
    let (at, magic) = end.split_at(8);
    Ok((magic == MAGIC).then(|| u64::from_le_bytes(at.try_into().unwrap_or_default())))
}

/// Unpacks everything into `folder` and returns the names and the total size.
pub fn unpack(
    exe: &Path,
    start: u64,
    folder: &Path,
    mut progress: impl FnMut(f32),
) -> Result<(Vec<String>, usize)> {
    let mut from = BufReader::new(File::open(exe)?);
    from.seek(SeekFrom::Start(start))?;
    let count = read_number(&mut from)?;
    let total = read_number(&mut from)?;
    let mut names = Vec::new();
    let mut done = 0;
    for _ in 0..count {
        let mut name = vec![0; read_number(&mut from)?.min(1024)];
        from.read_exact(&mut name)?;
        let name = String::from_utf8(name)?;
        let inside = Path::new(&name)
            .components()
            .all(|c| matches!(c, Component::Normal(_)));
        if !inside {
            bail!(DAMAGED);
        }
        let path = folder.join(&name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut left = read_number(&mut from)?;
        let mut to = File::create(&path)
            .with_context(|| format!("{name} can't be written. Is Glaze still open?"))?;
        while left > 0 {
            let mut small = vec![0; read_number(&mut from)?.min(BLOCK * 2)];
            from.read_exact(&mut small)?;
            let data = decompress(&small, left.min(BLOCK))?;
            to.write_all(&data)
                .context("The files can't be written. Is the drive full?")?;
            left -= data.len();
            done += data.len();
            progress(done as f32 / total.max(1) as f32);
        }
        names.push(name);
    }
    Ok((names, total))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_come_back_unchanged() {
        let root = std::env::temp_dir().join(format!("glaze-pack-{}", std::process::id()));
        let (from, to) = (root.join("from"), root.join("to"));
        fs::create_dir_all(from.join("sub")).unwrap();
        let big: Vec<u8> = (0..BLOCK + 5000).map(|i| (i / 7 % 251) as u8).collect();
        for (name, data) in [("a.bin", &big[..]), ("sub/b.txt", b"hello"), ("empty", b"")] {
            fs::write(from.join(name), data).unwrap();
        }
        let exe = root.join("setup.bin");
        create(b"program", &from, &exe).unwrap();
        let at = start(&exe).unwrap().unwrap();
        let mut last = 0.0;
        let (names, total) = unpack(&exe, at, &to, |p| last = p).unwrap();
        assert_eq!((at, names.len(), total), (7, 3, big.len() + 5));
        assert!((last - 1.0).abs() < 1e-6);
        assert!(fs::read(to.join("a.bin")).unwrap() == big);
        assert_eq!(fs::read(to.join("sub/b.txt")).unwrap(), b"hello");
        fs::write(&exe, b"a program without anything behind").unwrap();
        assert!(start(&exe).unwrap().is_none());
        fs::remove_dir_all(root).unwrap();
    }
}

use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
};
use zip::ZipArchive;

// The single-file build appends a ZIP to the ordinary PE executable.
// The portable directory and developer builds load libmpv in the usual way.
pub(super) fn library(exe: &Path) -> Result<Option<PathBuf>> {
    let file = File::open(exe)?;
    let mut archive = match ZipArchive::new(file) {
        Ok(archive) => archive,
        Err(zip::result::ZipError::InvalidArchive(_)) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let dirs = directories::BaseDirs::new().context("无法定位当前用户的缓存目录")?;
    extract(&mut archive, &dirs.cache_dir().join("MusicPlayer/libmpv")).map(Some)
}

fn digest(path: &Path) -> io::Result<String> {
    let mut hash = Sha256::new();
    io::copy(&mut File::open(path)?, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

fn extract<R: Read + io::Seek>(archive: &mut ZipArchive<R>, cache: &Path) -> Result<PathBuf> {
    let mut expected = String::new();
    archive
        .by_name("mpv-2.dll.sha256")?
        .take(65)
        .read_to_string(&mut expected)?;
    ensure!(
        expected.len() == 64 && expected.bytes().all(|b| b.is_ascii_hexdigit()),
        "内置 libmpv 校验值无效"
    );
    let expected = expected.to_ascii_lowercase();
    let dir = cache.join(&expected);
    let dll = dir.join("mpv-2.dll");
    if digest(&dll).is_ok_and(|hash| hash == expected) {
        return Ok(dll);
    }
    fs::create_dir_all(&dir)?;
    let mut pending = tempfile::NamedTempFile::new_in(&dir)?;
    // The entry is already compressed (see scripts/compress-payload.py): LZMA needs
    // ~33 MB for this DLL where deflate needs ~46 MB.
    lzma_rs::lzma_decompress(
        &mut io::BufReader::new(archive.by_name("mpv-2.dll.lzma")?),
        &mut pending,
    )?;
    ensure!(digest(pending.path())? == expected, "内置 libmpv 校验失败");
    if let Err(error) = pending.persist(&dll)
        && !digest(&dll).is_ok_and(|hash| hash == expected)
    {
        return Err(error.error.into());
    }
    Ok(dll)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    use zip::{ZipWriter, write::SimpleFileOptions};

    #[test]
    fn reuses_repairs_and_verifies_the_embedded_library() -> Result<()> {
        let library = b"test media library";
        let mut packed = Vec::new();
        lzma_rs::lzma_compress(&mut Cursor::new(library), &mut packed)?;
        let mut binary = Cursor::new(b"MZ executable prefix".to_vec());
        binary.set_position(binary.get_ref().len() as u64);
        let stored =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        let mut writer = ZipWriter::new(binary);
        writer.start_file("mpv-2.dll.sha256", stored)?;
        write!(writer, "{:x}", Sha256::digest(library))?;
        writer.start_file("mpv-2.dll.lzma", stored)?;
        writer.write_all(&packed)?;
        let mut archive = ZipArchive::new(writer.finish()?)?;
        let cache = tempfile::tempdir()?;
        let dll = extract(&mut archive, cache.path())?;
        assert_eq!(std::fs::read(&dll)?, library);
        assert_eq!(extract(&mut archive, cache.path())?, dll);
        std::fs::write(&dll, vec![0; library.len()])?;
        extract(&mut archive, cache.path())?;
        assert_eq!(std::fs::read(dll)?, library);
        Ok(())
    }
}

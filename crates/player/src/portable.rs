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
    io::copy(&mut archive.by_name("mpv-2.dll")?, &mut pending)?;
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
        let mut binary = Cursor::new(Vec::new());
        binary.write_all(b"MZ executable prefix")?;
        let mut writer = ZipWriter::new(binary);
        let library = b"test media library";
        writer.start_file("mpv-2.dll.sha256", SimpleFileOptions::default())?;
        write!(writer, "{:x}", Sha256::digest(library))?;
        writer.start_file("mpv-2.dll", SimpleFileOptions::default())?;
        writer.write_all(library)?;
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

//! Export Sightline data to a single zip file and restore it from one.
//!
//! The zip holds `sightline-export.json` (format marker) and a `data/` folder with the
//! caller-selected files and directories. Restoring extracts into a staging folder beside
//! the target and renames it into place, so a failed restore never leaves a half-filled target.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufReader, BufWriter, Write},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use zip::{write::SimpleFileOptions, CompressionMethod, ZipArchive, ZipWriter};

const MARKER: &str = "sightline-export.json";
const FORMAT: &str = "sightline-export-v1";
static NEXT_ID: AtomicU64 = AtomicU64::new(0);

/// One caller-selected local file or directory to include in an export.
/// `name` becomes a single entry directly under the zip's `data/` folder.
#[derive(Clone, Debug)]
pub struct ExportSource {
    pub name: String,
    pub path: PathBuf,
}

impl ExportSource {
    pub fn new(name: impl Into<String>, path: impl Into<PathBuf>) -> Self {
        Self { name: name.into(), path: path.into() }
    }
}

/// Write `sources` into a new zip at `destination`. The zip is built beside the destination
/// and renamed into place, so an existing file is only replaced by a complete export.
pub fn export_zip(destination: &Path, sources: &[ExportSource]) -> Result<(), String> {
    validate_sources(sources)?;
    let file_name = destination.file_name().ok_or("Choose a file name for the export")?;
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent = fs::canonicalize(parent).map_err(|e| format!("Cannot access {}: {e}", parent.display()))?;
    let destination = parent.join(file_name);
    for source in sources {
        let meta = fs::symlink_metadata(&source.path)
            .map_err(|e| format!("Cannot access {}: {e}", source.path.display()))?;
        if meta.file_type().is_symlink() {
            return Err(format!("Refusing symlink: {}", source.path.display()));
        }
        let canonical = fs::canonicalize(&source.path).map_err(display_error)?;
        if destination.starts_with(&canonical) {
            return Err("Save the export outside your library folder".into());
        }
    }

    let temp = parent.join(format!(".{}.{}.part", file_name.to_string_lossy(), next_id()));
    let result = (|| {
        let file = File::create(&temp).map_err(display_error)?;
        let mut zip = ZipWriter::new(BufWriter::new(file));
        zip.start_file(MARKER, SimpleFileOptions::default()).map_err(display_zip)?;
        zip.write_all(format!("{{\"format\":\"{FORMAT}\"}}").as_bytes()).map_err(display_error)?;
        for source in sources {
            add_entry(&mut zip, &source.path, &format!("data/{}", source.name))?;
        }
        let mut writer = zip.finish().map_err(display_zip)?;
        writer.flush().map_err(display_error)?;
        writer.get_ref().sync_all().map_err(display_error)
    })();
    match result {
        Ok(()) => fs::rename(&temp, &destination).map_err(|e| {
            let _ = fs::remove_file(&temp);
            format!("Could not save the export: {e}")
        }),
        Err(e) => {
            let _ = fs::remove_file(&temp);
            Err(e)
        }
    }
}

/// Extract an export into `target`, which must not exist or be empty.
pub fn restore_zip(zip_path: &Path, target: &Path) -> Result<(), String> {
    let file = File::open(zip_path).map_err(|e| format!("Cannot open {}: {e}", zip_path.display()))?;
    let mut archive = ZipArchive::new(BufReader::new(file))
        .map_err(|_| "This file is not a Sightline export".to_string())?;
    {
        let mut marker = String::new();
        let mut entry = archive
            .by_name(MARKER)
            .map_err(|_| "This zip is not a Sightline export".to_string())?;
        io::Read::read_to_string(&mut entry, &mut marker).map_err(display_error)?;
        if !marker.contains(FORMAT) {
            return Err("This export was made by an unsupported version of Sightline".into());
        }
    }
    if archive.by_name("data/library/library.json").is_err() {
        return Err("This export does not contain a library".into());
    }

    let target_exists = match fs::symlink_metadata(target) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
            return Err("Restore target must be a folder".into());
        }
        Ok(_) => {
            if fs::read_dir(target).map_err(display_error)?.next().is_some() {
                return Err("Restore target is not empty; nothing was changed".into());
            }
            true
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => return Err(format!("Cannot inspect restore target: {e}")),
    };
    let parent = target.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(display_error)?;
    let stage = unique_dir(parent, ".sightline-restore-")?;
    let result = (|| {
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index).map_err(display_zip)?;
            let relative = entry.enclosed_name().ok_or("The export contains an unsafe path")?;
            if entry.unix_mode().is_some_and(|mode| mode & 0o170000 == 0o120000) {
                return Err("The export contains a link, which is not allowed".to_string());
            }
            let mut components = relative.components();
            if components.next() != Some(Component::Normal("data".as_ref())) {
                continue; // the marker, or anything this version does not know about
            }
            let inside: PathBuf = components.collect();
            if inside.as_os_str().is_empty() {
                continue;
            }
            let out = stage.join(&inside);
            if entry.is_dir() {
                fs::create_dir_all(&out).map_err(display_error)?;
                continue;
            }
            if let Some(dir) = out.parent() {
                fs::create_dir_all(dir).map_err(display_error)?;
            }
            let mut output = OpenOptions::new().write(true).create_new(true).open(&out).map_err(display_error)?;
            io::copy(&mut entry, &mut output).map_err(display_error)?;
            output.sync_all().map_err(display_error)?;
        }
        if target_exists {
            // remove_dir only succeeds on an empty folder, so user files are never removed.
            fs::remove_dir(target).map_err(|e| format!("Restore target changed during restore: {e}"))?;
        }
        if let Err(e) = fs::rename(&stage, target) {
            if target_exists {
                let _ = fs::create_dir(target);
            }
            return Err(format!("Could not finalize restore: {e}"));
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&stage);
    }
    result
}

fn add_entry<W: Write + io::Seek>(zip: &mut ZipWriter<W>, source: &Path, name: &str) -> Result<(), String> {
    let meta = fs::symlink_metadata(source).map_err(display_error)?;
    if meta.file_type().is_symlink() {
        return Err(format!("Refusing symlink: {}", source.display()));
    }
    if meta.is_file() {
        let already_compressed = source
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| matches!(e.to_ascii_lowercase().as_str(),
                "jpg" | "jpeg" | "png" | "webp" | "avif" | "gif" | "mp4" | "webm" | "mov" | "m4v" | "woff" | "woff2" | "zip"))
            .unwrap_or(false);
        let options = SimpleFileOptions::default()
            .compression_method(if already_compressed { CompressionMethod::Stored } else { CompressionMethod::Deflated })
            .large_file(meta.len() >= u32::MAX as u64);
        zip.start_file(name, options).map_err(display_zip)?;
        let mut input = File::open(source).map_err(display_error)?;
        io::copy(&mut input, zip).map_err(display_error)?;
        Ok(())
    } else if meta.is_dir() {
        zip.add_directory(format!("{name}/"), SimpleFileOptions::default()).map_err(display_zip)?;
        let mut entries = fs::read_dir(source).map_err(display_error)?.collect::<Result<Vec<_>, _>>().map_err(display_error)?;
        // Write the library index first so it matches the files that follow it.
        entries.sort_by_key(|entry| (entry.file_name() != "library.json", entry.file_name()));
        for entry in entries {
            add_entry(zip, &entry.path(), &format!("{name}/{}", entry.file_name().to_string_lossy()))?;
        }
        Ok(())
    } else {
        Err(format!("Unsupported file type: {}", source.display()))
    }
}

fn validate_sources(sources: &[ExportSource]) -> Result<(), String> {
    let mut names = std::collections::HashSet::new();
    for source in sources {
        let path = Path::new(&source.name);
        if source.name.is_empty()
            || path.components().count() != 1
            || !matches!(path.components().next(), Some(Component::Normal(_)))
            || !names.insert(source.name.to_lowercase())
        {
            return Err(format!("Invalid or duplicate export name: {:?}", source.name));
        }
    }
    Ok(())
}

fn next_id() -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    format!("{now}-{}-{}", std::process::id(), NEXT_ID.fetch_add(1, Ordering::Relaxed))
}

fn unique_dir(parent: &Path, prefix: &str) -> Result<PathBuf, String> {
    for _ in 0..100 {
        let path = parent.join(format!("{prefix}{}", next_id()));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("Cannot create temporary folder {}: {e}", path.display())),
        }
    }
    Err("Could not allocate a temporary folder".into())
}

fn display_error(error: io::Error) -> String {
    error.to_string()
}

fn display_zip(error: zip::result::ZipError) -> String {
    error.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestDir(PathBuf);
    impl TestDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("sightline-export-test-{}", next_id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn sample(temp: &TestDir) -> Vec<ExportSource> {
        let library = temp.0.join("library");
        fs::create_dir_all(library.join("assets")).unwrap();
        fs::write(library.join("library.json"), "[]").unwrap();
        fs::write(library.join("assets/image.png"), [1, 2, 3]).unwrap();
        let catalog = temp.0.join("discover-user-sites.json");
        fs::write(&catalog, "[{}]").unwrap();
        vec![ExportSource::new("library", library), ExportSource::new("discover-user-sites.json", catalog)]
    }

    #[test]
    fn export_round_trips_files_and_folders() {
        let temp = TestDir::new();
        let sources = sample(&temp);
        let zip_path = temp.0.join("out").join("backup.zip");
        fs::create_dir(temp.0.join("out")).unwrap();
        export_zip(&zip_path, &sources).unwrap();
        let target = temp.0.join("restored");
        restore_zip(&zip_path, &target).unwrap();
        assert_eq!(fs::read(target.join("library/library.json")).unwrap(), b"[]");
        assert_eq!(fs::read(target.join("library/assets/image.png")).unwrap(), [1, 2, 3]);
        assert_eq!(fs::read_to_string(target.join("discover-user-sites.json")).unwrap(), "[{}]");
        assert!(!target.join(MARKER).exists());
    }

    #[test]
    fn export_refuses_a_destination_inside_the_library_and_missing_sources() {
        let temp = TestDir::new();
        let sources = sample(&temp);
        assert!(export_zip(&temp.0.join("library").join("x.zip"), &sources).is_err());
        assert!(!temp.0.join("library").join("x.zip").exists());
        let missing = [ExportSource::new("gone", temp.0.join("gone"))];
        assert!(export_zip(&temp.0.join("y.zip"), &missing).is_err());
        assert!(!temp.0.join("y.zip").exists());
    }

    #[test]
    fn restore_refuses_nonempty_targets_foreign_zips_and_unsafe_paths() {
        let temp = TestDir::new();
        let sources = sample(&temp);
        let zip_path = temp.0.join("backup.zip");
        export_zip(&zip_path, &sources).unwrap();
        let target = temp.0.join("target");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("keep.txt"), "keep").unwrap();
        assert!(restore_zip(&zip_path, &target).is_err());
        assert_eq!(fs::read_to_string(target.join("keep.txt")).unwrap(), "keep");

        let foreign = temp.0.join("foreign.zip");
        let mut writer = ZipWriter::new(File::create(&foreign).unwrap());
        writer.start_file("hello.txt", SimpleFileOptions::default()).unwrap();
        writer.write_all(b"hi").unwrap();
        writer.finish().unwrap();
        assert!(restore_zip(&foreign, &temp.0.join("fresh")).unwrap_err().contains("not a Sightline export"));

        let evil = temp.0.join("evil.zip");
        let mut writer = ZipWriter::new(File::create(&evil).unwrap());
        writer.start_file(MARKER, SimpleFileOptions::default()).unwrap();
        writer.write_all(format!("{{\"format\":\"{FORMAT}\"}}").as_bytes()).unwrap();
        writer.start_file("data/library/library.json", SimpleFileOptions::default()).unwrap();
        writer.write_all(b"[]").unwrap();
        writer.start_file("data/../../escaped.txt", SimpleFileOptions::default()).unwrap();
        writer.write_all(b"x").unwrap();
        writer.finish().unwrap();
        let fresh = temp.0.join("fresh2");
        assert!(restore_zip(&evil, &fresh).is_err());
        assert!(!fresh.exists());
        assert!(!temp.0.parent().unwrap().join("escaped.txt").exists());
    }

    #[test]
    fn rejects_unsafe_names_and_duplicate_sources() {
        assert!(validate_sources(&[ExportSource::new("../escape", "x")]).is_err());
        assert!(validate_sources(&[ExportSource::new("same", "x"), ExportSource::new("same", "y")]).is_err());
    }
}

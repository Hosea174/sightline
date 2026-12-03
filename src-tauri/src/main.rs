#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
};
use tauri::Manager;
mod bridge_setup;
mod data_export;
mod discover_catalog;
mod font_install;
mod media_cache;
mod runtime_tools;
mod trash;
mod video_editor;

fn library_io_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}
fn library_path(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let config = app.path().app_config_dir().map_err(|e| e.to_string())?;
    let path = fs::read_to_string(config.join("library-path.txt"))
        .map_err(|_| "Choose a library folder first".to_string())?;
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err("Choose a library folder first".to_string());
    }
    Ok(PathBuf::from(trimmed))
}
fn ffmpeg_program() -> PathBuf {
    runtime_tools::find_ffmpeg().unwrap_or_else(|| PathBuf::from(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" }))
}
#[tauri::command]
async fn fetch_favicon(app: tauri::AppHandle, source_id: String, source_url: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        uuid::Uuid::parse_str(&source_id).map_err(|_| "Invalid source ID")?;
        let url = url::Url::parse(&source_url).map_err(|_| "Invalid source URL")?;
        if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() || url.password().is_some() { return Err("Unsupported URL".to_string()); }
        let python = runtime_tools::ensure_python()?;
        let temp = std::env::temp_dir().join(format!("sightline-fav-{}.part", uuid::Uuid::new_v4()));
        let mut cmd = Command::new(python);
        #[cfg(target_os = "windows")] cmd.creation_flags(0x08000000);
        let output = cmd.args(["-c", include_str!("../../scripts/fetch-favicon.py"), url.as_str()]).arg(&temp).output();
        let result = (|| {
            let output = output.map_err(|e| e.to_string())?;
            if !output.status.success() { return Err("Favicon unavailable".to_string()); }
            let bytes = fs::read(&temp).map_err(|e| e.to_string())?;
            if bytes.len()>1048576 { return Err("Favicon too large".to_string()); }
            let ext=if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {"png"} else if bytes.starts_with(b"\0\0\x01\0") {"ico"} else if bytes.starts_with(b"\xff\xd8\xff") {"jpg"} else if bytes.starts_with(b"GIF8") {"gif"} else if bytes.starts_with(b"RIFF") && bytes.get(8..12)==Some(b"WEBP") {"webp"} else {return Err("Unsupported favicon".to_string())};
            let _lock = library_io_lock();
            let root = library_path(&app)?;
            let dir = trash::ensure_safe_dir_under(&root, &["favicons"])?;
            let name=format!("{}.{ext}", uuid::Uuid::new_v4());
            let dest = dir.join(&name);
            trash::check_not_symlink(&dest)?;
            if fs::rename(&temp, &dest).is_err() {
                fs::copy(&temp, &dest).map_err(|e| e.to_string())?;
            }
            Ok(name)
        })(); let _=fs::remove_file(temp); result
    }).await.map_err(|e| e.to_string())?
}
fn catalog_path(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir.join("discover-sites.json"))
}
fn cache_discover_images(path: &Path) -> Result<(), String> {
    let python = runtime_tools::ensure_python()?;
    let mut cmd = Command::new(python);
    #[cfg(target_os = "windows")] cmd.creation_flags(0x08000000);
    let output = cmd.env("PYTHONUTF8", "1").env("PYTHONIOENCODING", "utf-8").args(["-c", include_str!("../../scripts/cache-discover-images.py")]).arg(path).output().map_err(|e| e.to_string())?;
    if output.status.success() { Ok(()) } else { Err(format!("Could not cache Discover previews: {}", String::from_utf8_lossy(&output.stderr))) }
}
#[tauri::command]
fn discover_images_dir(app: tauri::AppHandle) -> Result<String, String> {
    let dir = catalog_path(&app)?.with_file_name("discover-images");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir.to_string_lossy().into_owned())
}
#[tauri::command]
fn load_discover_catalog(app: tauri::AppHandle) -> Result<Option<String>, String> {
    let _lock = lock_discover(&app)?;
    let path = catalog_path(&app)?;
    let data = discover_catalog::sync_unlocked(&path)?;
    Ok(Some(discover_catalog::with_user_sites(&data, &user_sites_path(&path))?))
}
#[tauri::command]
fn load_discover_palettes(app: tauri::AppHandle) -> Result<Option<String>, String> {
    let dir = catalog_path(&app)?.parent().ok_or("Discover directory unavailable")?.to_path_buf();
    let mut combined = Vec::new();
    for name in ["discover-live-colors.json", "discover-restored-colors.json"] {
        let path = dir.join(name);
        if !path.exists() { continue; }
        let data = fs::read_to_string(path).map_err(|e| e.to_string())?;
        let value: serde_json::Value = serde_json::from_str(&data).map_err(|e| e.to_string())?;
        combined.extend(value.as_array().ok_or("Discover colors must be an array")?.iter().cloned());
    }
    if combined.is_empty() { Ok(None) } else { serde_json::to_string(&combined).map(Some).map_err(|e| e.to_string()) }
}
#[tauri::command]
fn initialize_discover_catalog(app: tauri::AppHandle, data: String) -> Result<(), String> {
    let value: serde_json::Value = serde_json::from_str(&data).map_err(|e|e.to_string())?;
    if !value.is_array() { return Err("Discover catalog must be an array".into()); }
    let _lock = lock_discover(&app)?;
    discover_catalog::sync_unlocked(&catalog_path(&app)?)?;
    Ok(())
}
fn run_discover_refresh(path: &Path) -> Result<String, String> {
    {
        let lock = fs::OpenOptions::new().read(true).write(true).create(true).open(path.with_extension("lock")).map_err(|e|e.to_string())?;
        lock.try_lock().map_err(|_| "Discover is updating".to_string())?;
        discover_catalog::sync_unlocked(path)?;
    }
    let python = runtime_tools::ensure_python()?;
    let mut cmd = Command::new(python);
    #[cfg(target_os = "windows")] cmd.creation_flags(0x08000000);
    let output = cmd.env("PYTHONUTF8", "1").env("PYTHONIOENCODING", "utf-8").args(["-c", include_str!("../../scripts/sync-discover.py")]).arg(path).output()
        .map_err(|e| format!("Could not start Python: {e}"))?;
    if !output.status.success() { return Err(format!("Refresh failed: {}", String::from_utf8_lossy(&output.stderr))); }
    let _ = cache_discover_images(path);
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}
#[tauri::command]
async fn setup_discover_schedule() -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        #[cfg(target_os = "windows")]
        {
            let executable = std::env::current_exe().map_err(|e| e.to_string())?;
            let command = format!("\"{}\" --discover-refresh", executable.display());
            let name = "Sightline Discover hourly";
            let mut query = Command::new("schtasks.exe"); query.creation_flags(0x08000000);
            if !query.args(["/Query", "/TN", name]).output().map_err(|e| e.to_string())?.status.success() {
                let mut create = Command::new("schtasks.exe"); create.creation_flags(0x08000000);
                let output = create.args(["/Create", "/TN", name, "/SC", "HOURLY", "/TR", &command]).output().map_err(|e| e.to_string())?;
                if !output.status.success() { return Err(format!("Could not schedule Discover updates: {}", String::from_utf8_lossy(&output.stderr))); }
                let mut ps = Command::new("powershell.exe"); ps.creation_flags(0x08000000);
                let script = "$s=New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -StartWhenAvailable; Set-ScheduledTask -TaskName 'Sightline Discover hourly' -Settings $s | Out-Null";
                let output = ps.args(["-NoProfile", "-NonInteractive", "-Command", script]).output().map_err(|e| e.to_string())?;
                if !output.status.success() { return Err(format!("Could not configure Discover scheduling: {}", String::from_utf8_lossy(&output.stderr))); }
            }
            let online_name = "Sightline Discover online";
            let mut query = Command::new("schtasks.exe"); query.creation_flags(0x08000000);
            if !query.args(["/Query", "/TN", online_name]).output().map_err(|e| e.to_string())?.status.success() {
                let mut create = Command::new("schtasks.exe"); create.creation_flags(0x08000000);
                let output = create.args(["/Create", "/TN", online_name, "/SC", "ONEVENT", "/EC", "Microsoft-Windows-NetworkProfile/Operational", "/MO", "*[System[(EventID=10000)]]", "/TR", &command]).output().map_err(|e| e.to_string())?;
                if !output.status.success() { return Err(format!("Could not schedule network reconnect updates: {}", String::from_utf8_lossy(&output.stderr))); }
                let script = "$s=New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -StartWhenAvailable; Set-ScheduledTask -TaskName 'Sightline Discover online' -Settings $s | Out-Null";
                let mut ps = Command::new("powershell.exe"); ps.creation_flags(0x08000000);
                let output = ps.args(["-NoProfile", "-NonInteractive", "-Command", script]).output().map_err(|e| e.to_string())?;
                if !output.status.success() { return Err(format!("Could not configure reconnect updates: {}", String::from_utf8_lossy(&output.stderr))); }
            }
            let startup = PathBuf::from(std::env::var_os("APPDATA").ok_or("APPDATA unavailable")?)
                .join("Microsoft/Windows/Start Menu/Programs/Startup/Sightline Discover.lnk");
            if !startup.exists() {
                let script = "$w=New-Object -ComObject WScript.Shell; $s=$w.CreateShortcut($env:SIGHTLINE_SCHEDULE_SHORTCUT); $s.TargetPath=$env:SIGHTLINE_SCHEDULE_EXECUTABLE; $s.Arguments='--discover-refresh'; $s.WindowStyle=7; $s.Save()";
                let mut ps = Command::new("powershell.exe"); ps.creation_flags(0x08000000);
                let output = ps.args(["-NoProfile", "-NonInteractive", "-Command", script])
                    .env("SIGHTLINE_SCHEDULE_SHORTCUT", &startup).env("SIGHTLINE_SCHEDULE_EXECUTABLE", &executable).output().map_err(|e| e.to_string())?;
                if !output.status.success() { return Err(format!("Could not set up login refresh: {}", String::from_utf8_lossy(&output.stderr))); }
            }
        }
        Ok(())
    }).await.map_err(|e| e.to_string())?
}
#[tauri::command]
async fn refresh_discover_catalog(app: tauri::AppHandle) -> Result<String, String> {
    static RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if RUNNING.swap(true, std::sync::atomic::Ordering::SeqCst) { return Err("A refresh is already running".into()); }
    let result = tauri::async_runtime::spawn_blocking(move || {
        let path = catalog_path(&app)?;
        run_discover_refresh(&path)
    }).await.map_err(|e| e.to_string()).and_then(|r| r);
    RUNNING.store(false, std::sync::atomic::Ordering::SeqCst);
    result
}
fn lock_discover(app: &tauri::AppHandle) -> Result<fs::File, String> {
    let path = catalog_path(app)?.with_extension("lock");
    let file = fs::OpenOptions::new().read(true).write(true).create(true).open(path).map_err(|e| e.to_string())?;
    file.try_lock().map_err(|_| "Discover is updating; try the backup or restore again shortly".to_string())?;
    Ok(file)
}
fn user_sites_path(catalog: &Path) -> PathBuf { catalog.with_file_name("discover-user-sites.json") }
// Websites added by the user live in their own file, so server syncs and app updates never touch them.
#[tauri::command]
fn add_discover_site(app: tauri::AppHandle, title: String, url: String, image: String, tags: Vec<String>) -> Result<String, String> {
    add_discover_site_at(&catalog_path(&app)?, title, url, image, tags)
}
fn add_discover_site_at(catalog: &Path, title: String, url: String, image: String, tags: Vec<String>) -> Result<String, String> {
    let title = title.trim();
    let parsed = url::Url::parse(url.trim()).map_err(|_| "Enter a valid website URL")?;
    if title.is_empty() || !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() || !parsed.username().is_empty() || parsed.password().is_some() { return Err("Enter a title and a valid HTTP(S) website URL".into()); }
    let image = image.trim();
    if !image.is_empty() {
        let parsed_image = url::Url::parse(image).map_err(|_| "Enter a valid image URL")?;
        if !matches!(parsed_image.scheme(), "http" | "https") || parsed_image.host_str().is_none() || !parsed_image.username().is_empty() || parsed_image.password().is_some() { return Err("Enter a valid HTTP(S) image URL".into()); }
    }
    let read_rows = |path: &Path| -> Result<Vec<serde_json::Value>, String> {
        if !path.exists() { return Ok(Vec::new()); }
        serde_json::from_slice(&fs::read(path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
    };
    let user_path = user_sites_path(catalog);
    let mut rows = read_rows(&user_path)?;
    let normalized = parsed.as_str().trim_end_matches('/');
    let has = |rows: &[serde_json::Value]| rows.iter().any(|row| row["url"].as_str().and_then(|u| url::Url::parse(u).ok()).map(|u| u.as_str().trim_end_matches('/') == normalized).unwrap_or(false));
    if has(&rows) || has(&read_rows(catalog)?) { return Err("This website is already in Discover".into()); }
    rows.push(serde_json::json!({"title":title,"url":parsed.as_str(),"image":image,"tags":tags.into_iter().map(|t|t.trim().to_owned()).filter(|t|!t.is_empty()).collect::<Vec<_>>(),"sources":[{"name":"Manual","url":parsed.as_str(),"date":null}]}));
    let temp = user_path.with_file_name(format!("discover-{}.tmp", uuid::Uuid::new_v4()));
    fs::write(&temp, serde_json::to_vec(&rows).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?;
    if let Err(e)=fs::rename(&temp,&user_path) { let _=fs::remove_file(temp); return Err(e.to_string()); }
    Ok(parsed.to_string())
}
#[cfg(test)]
mod discover_add_tests {
    use super::*;
    #[test]
    fn adds_once_and_preserves_catalog_on_invalid_input() {
        let path = std::env::temp_dir().join(format!("sightline-discover-test-{}.json", uuid::Uuid::new_v4()));
        let user_path = user_sites_path(&path);
        fs::write(&path, "[]").unwrap();
        let add = |url: &str| add_discover_site_at(&path, "Example".into(), url.into(), String::new(), vec![" design ".into()]);
        add("https://example.com").unwrap();
        let saved = fs::read_to_string(&user_path).unwrap();
        assert!(add("https://example.com/").is_err());
        assert!(add("file:///test").is_err());
        assert_eq!(fs::read_to_string(&user_path).unwrap(), saved);
        assert_eq!(fs::read_to_string(&path).unwrap(), "[]");
        let entries: Vec<serde_json::Value> = serde_json::from_str(&saved).unwrap();
        assert_eq!(entries[0]["tags"][0], "design");
        fs::remove_file(path).unwrap();
        fs::remove_file(user_path).unwrap();
    }
}
#[tauri::command]
async fn export_app_data(app: tauri::AppHandle, destination: String, ui_state: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state: serde_json::Value = serde_json::from_str(&ui_state).map_err(|e| e.to_string())?;
        if !state.is_object() || ui_state.len()>10_000_000 { return Err("Invalid export state".into()); }
        let library = library_path(&app)?;
        let index = library.join("library.json");
        if !index.exists() {
            match fs::OpenOptions::new().write(true).create_new(true).open(index) {
                Ok(mut file) => file.write_all(b"[]").map_err(|e| e.to_string())?,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {},
                Err(e) => return Err(e.to_string()),
            }
        }
        let _lib_lock = library_io_lock();
        let _lock = lock_discover(&app)?;
        let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let temp = dir.join(format!("backup-state-{}.json", uuid::Uuid::new_v4()));
        fs::write(&temp, ui_state).map_err(|e| e.to_string())?;
        let result = (|| {
            let mut sources = vec![data_export::ExportSource::new("library", library), data_export::ExportSource::new("ui-state.json", &temp)];
            for name in ["discover-sites.json", "discover-user-sites.json", "discover-live-colors.json", "discover-restored-colors.json", "instagram-sync-state.json", "instagram-sync-config.json"] {
                let path = dir.join(name);
                if path.exists() { sources.push(data_export::ExportSource::new(name, path)); }
            }
            data_export::export_zip(Path::new(&destination), &sources).map(|_| destination.clone())
        })();
        let _ = fs::remove_file(temp);
        result
    }).await.map_err(|e| e.to_string())?
}
fn replace_restored_file(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
    let dest = dir.join(name);
    if dest.exists() { fs::copy(&dest, dir.join(format!("{name}.before-restore-{}",uuid::Uuid::new_v4()))).map_err(|e| e.to_string())?; }
    let temp = dir.join(format!("restore-{}.tmp",uuid::Uuid::new_v4()));
    fs::write(&temp, bytes).map_err(|e| e.to_string())?;
    if let Err(e) = fs::rename(&temp, &dest) { let _ = fs::remove_file(temp); return Err(e.to_string()); }
    Ok(())
}
#[derive(serde::Serialize)]
#[serde(rename_all="camelCase")]
struct RestoreResult { library_path: String, ui_state: String }
#[tauri::command]
async fn restore_app_data(app: tauri::AppHandle, zip: String) -> Result<RestoreResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let _lib_lock = library_io_lock();
        let _lock = lock_discover(&app)?;
        let instagram_dir=app.path().app_data_dir().map_err(|e|e.to_string())?;
        let _instagram_lock=lock_instagram(&instagram_dir)?;
        let target = restore_destination(&app)?;
        data_export::restore_zip(Path::new(&zip), &target)?;
        let library = target.join("library");
        let data = fs::read_to_string(library.join("library.json")).map_err(|e| format!("Restored export has no valid library index: {e}"))?;
        if !serde_json::from_str::<serde_json::Value>(&data).map_err(|e| e.to_string())?.is_array() { return Err("Restored library index is invalid".into()); }
        let state = fs::read_to_string(target.join("ui-state.json")).map_err(|e| e.to_string())?;
        if !serde_json::from_str::<serde_json::Value>(&state).map_err(|e| e.to_string())?.is_object() { return Err("Restored UI state is invalid".into()); }
        let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
        let mut restored_palettes = Vec::new();
        for name in ["discover-sites.json", "discover-user-sites.json", "discover-live-colors.json", "discover-restored-colors.json", "instagram-sync-state.json", "instagram-sync-config.json"] {
            let source = target.join(name);
            if !source.exists() { continue; }
            let bytes = fs::read(&source).map_err(|e| e.to_string())?;
            let parsed: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            if name == "instagram-sync-state.json" || name == "instagram-sync-config.json" {
                if (name == "instagram-sync-state.json" && !parsed.is_object()) || (name == "instagram-sync-config.json" && !parsed.is_array()) { return Err(format!("Invalid restored {name}")); }
                replace_restored_file(&dir, name, &bytes)?; continue;
            }
            let entries = parsed.as_array().ok_or_else(|| format!("Invalid restored {name}"))?;
            if name == "discover-user-sites.json" { replace_restored_file(&dir, name, &bytes)?; continue; }
            if name != "discover-sites.json" { restored_palettes.extend(entries.iter().cloned()); continue; }
            // Discover is shared server data, not user-owned backup data.
            if !dir.join("discover-server-state.json").exists() {
                replace_restored_file(&dir, name, &bytes)?;
            }
        }
        discover_catalog::sync_unlocked(&dir.join("discover-sites.json"))?;
        // A live batch may be writing its own file; restore into a separate file
        // and let the UI combine them, so neither set of results is lost.
        if !restored_palettes.is_empty() {
            replace_restored_file(&dir, "discover-restored-colors.json", &serde_json::to_vec(&restored_palettes).map_err(|e| e.to_string())?)?;
        }
        let lib_str = library.to_string_lossy().to_string();
        set_library_impl(&app, &lib_str)?;
        Ok(RestoreResult { library_path: lib_str, ui_state: state })
    }).await.map_err(|e| e.to_string())?
}
#[derive(Clone, serde::Deserialize, serde::Serialize)]
struct InstagramCollection { name: String, category: String, url: String }
/// The browser the last Instagram scan could read a login from; Chrome until a scan has run.
fn instagram_browser(app: &tauri::AppHandle) -> String {
    let saved = app.path().app_data_dir().ok()
        .and_then(|dir| fs::read(dir.join("instagram-sync-state.json")).ok())
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|state| state["browser"].as_str().map(str::to_owned));
    match saved.as_deref() { Some(b @ ("chrome" | "edge" | "brave" | "firefox")) => b.to_string(), _ => "chrome".to_string() }
}
fn lock_instagram(dir: &Path) -> Result<fs::File, String> {
    let file=fs::OpenOptions::new().read(true).write(true).create(true).open(dir.join("instagram-sync-state.lock")).map_err(|e|e.to_string())?;
    file.try_lock().map_err(|_| "Instagram sync is already running".to_string())?; Ok(file)
}
fn scan_instagram_at(dir: &Path, collections: &[InstagramCollection], save_config: bool) -> Result<serde_json::Value, String> {
    if collections.is_empty() || collections.len()>20 { return Err("Add between 1 and 20 collections".into()); }
    fs::create_dir_all(dir).map_err(|e|e.to_string())?;
    let path=dir.join("instagram-sync-state.json");
    let python=runtime_tools::ensure_python()?;
    let gdl=runtime_tools::ensure_gallery_dl()?;
    let mut cmd=Command::new(python);
    #[cfg(target_os="windows")] cmd.creation_flags(0x08000000);
    if let runtime_tools::GalleryDlTool::Binary(ref exe)=gdl{cmd.env("SIGHTLINE_GALLERY_DL",exe);}
    cmd.args(["-c",include_str!("../../scripts/sightline-instagram-sync.py"),"--state"]).arg(&path).args(["--browser","auto","--retries","0"]);
    for collection in collections {
        if collection.name.is_empty() || collection.name.len()>40 || !collection.name.bytes().all(|b| b.is_ascii_lowercase()||b.is_ascii_digit()||b==b'-') || collection.category.trim().is_empty() || collection.category.len()>60 || collection.category.contains(|c:char| c=='='||c.is_control()) {return Err("Invalid collection mapping".into());}
        let url=url::Url::parse(&collection.url).map_err(|_| "Invalid Instagram collection URL")?;
        if url.scheme()!="https" || url.host_str()!=Some("www.instagram.com") || !url.username().is_empty() || url.password().is_some() || !url.path().contains("/saved/") {return Err("Use an Instagram saved collection URL".into());}
        cmd.arg("--collection").arg(format!("{}={}={}",collection.name,collection.category,url));
    }
    if save_config {
        let config=serde_json::to_vec(collections).map_err(|e|e.to_string())?;
        let temp=dir.join(format!("instagram-config-{}.tmp",uuid::Uuid::new_v4()));
        fs::write(&temp,config).map_err(|e|e.to_string())?;
        if let Err(e)=fs::rename(&temp,dir.join("instagram-sync-config.json")){let _=fs::remove_file(temp);return Err(e.to_string())}
    }
    let now=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
    let _=fs::write(dir.join("instagram-scan-attempt.txt"),now.to_string());
    let output=cmd.output().map_err(|_| "Install Python and gallery-dl to sync Instagram.".to_string())?;
    if !output.status.success(){return Err("Instagram scan could not start. Check your gallery-dl installation or retry if another sync is running.".into());}
    let bytes=fs::read(path).map_err(|e| e.to_string())?;
    if bytes.len()>20_000_000 {return Err("Instagram queue is too large".into());}
    let state:serde_json::Value=serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    let complete=collections.iter().all(|c|state["collections"][&c.name]["status"]=="complete");
    if complete {
        let now=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
        let _=fs::write(dir.join("instagram-scan-success.txt"),now.to_string());
    }
    Ok(state)
}
#[tauri::command]
async fn scan_instagram_collections(app: tauri::AppHandle, collections: Vec<InstagramCollection>) -> Result<serde_json::Value, String> {
    static RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if RUNNING.swap(true, std::sync::atomic::Ordering::SeqCst) { return Err("Instagram sync is already running".into()); }
    let result=tauri::async_runtime::spawn_blocking(move || {
        let dir=app.path().app_data_dir().map_err(|e|e.to_string())?;
        scan_instagram_at(&dir,&collections,true)
    }).await.map_err(|e|e.to_string()).and_then(|x|x);
    RUNNING.store(false,std::sync::atomic::Ordering::SeqCst);result
}
#[tauri::command]
fn load_instagram_queue(app: tauri::AppHandle) -> Result<Option<serde_json::Value>, String> {
    let path=app.path().app_data_dir().map_err(|e|e.to_string())?.join("instagram-sync-state.json");
    if !path.exists(){return Ok(None)}
    let bytes=fs::read(path).map_err(|e|e.to_string())?;
    if bytes.len()>20_000_000{return Err("Instagram queue is too large".into())}
    serde_json::from_slice(&bytes).map(Some).map_err(|e|e.to_string())
}
#[tauri::command]
fn acknowledge_instagram_posts(app: tauri::AppHandle, keys: Vec<String>) -> Result<(), String> {
    let dir=app.path().app_data_dir().map_err(|e|e.to_string())?;let _lock=lock_instagram(&dir)?;let path=dir.join("instagram-sync-state.json");
    let mut state:serde_json::Value=serde_json::from_slice(&fs::read(&path).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?;
    let posts=state.get_mut("posts").and_then(|p|p.as_object_mut()).ok_or("Invalid Instagram queue")?;
    for key in keys {if let Some(post)=posts.get_mut(&key) {post["status"]=serde_json::Value::String("imported".into());}}
    let temp=dir.join(format!("instagram-{}.tmp",uuid::Uuid::new_v4()));
    fs::write(&temp,serde_json::to_vec(&state).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?;
    if let Err(e)=fs::rename(&temp,&path){let _=fs::remove_file(temp);return Err(e.to_string())} Ok(())
}
#[tauri::command]
fn get_library(app: tauri::AppHandle) -> Result<String, String> {
    Ok(library_path(&app)?.to_string_lossy().to_string())
}
fn set_library_impl(app: &tauri::AppHandle, path: &str) -> Result<(), String> {
    let root = Path::new(path);
    trash::check_not_symlink(root)?;
    let index = root.join("library.json");
    trash::check_not_symlink(&index)?;
    match fs::symlink_metadata(&index) {
        Ok(meta) => {
            if !meta.is_file() {
                return Err("Library index is not a regular file".into());
            }
            let content = fs::read_to_string(&index).map_err(|e| e.to_string())?;
            let value: serde_json::Value =
                serde_json::from_str(&content).map_err(|e| format!("Library index is invalid: {e}"))?;
            if !value.is_array() {
                return Err("Library index must be an array".into());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.to_string()),
    }
    if root.exists() {
        trash::check_library_dirs_safe(root)?;
        trash::ensure_safe_dir_under(root, &["assets"])?;
    } else {
        fs::create_dir_all(root.join("assets")).map_err(|e| e.to_string())?;
    }
    let config = app.path().app_config_dir().map_err(|e| e.to_string())?;
    fs::create_dir_all(&config).map_err(|e| e.to_string())?;
    fs::write(config.join("library-path.txt"), path).map_err(|e| e.to_string())
}
#[tauri::command]
fn set_library(app: tauri::AppHandle, path: String) -> Result<(), String> {
    let _lock = library_io_lock();
    set_library_impl(&app, &path)
}
/// First run: use a "Sightline" folder inside Documents instead of asking the user to pick one.
/// The user can still change it later. An existing choice is never replaced.
#[tauri::command]
fn use_default_library(app: tauri::AppHandle) -> Result<String, String> {
    let _lock = library_io_lock();
    if let Ok(existing) = library_path(&app) { return Ok(existing.to_string_lossy().to_string()); }
    let documents = app.path().document_dir().map_err(|e| e.to_string())?;
    let path = documents.join("Sightline").to_string_lossy().to_string();
    set_library_impl(&app, &path)?;
    Ok(path)
}
/// A new folder in Documents for a restored export, so the current library is never overwritten.
fn restore_destination(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let documents = app.path().document_dir().map_err(|e| e.to_string())?;
    for n in 1..1000 {
        let name = if n == 1 { "Sightline restored".to_string() } else { format!("Sightline restored {n}") };
        let candidate = documents.join(name);
        if !candidate.exists() { return Ok(candidate); }
    }
    Err("Too many restored folders in Documents".into())
}
fn sanitize_folder_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = false;
    for ch in raw.chars() {
        let bad = ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*');
        let c = if bad { ' ' } else { ch };
        if c.is_whitespace() {
            if !prev_space && !out.is_empty() {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(c);
            prev_space = false;
        }
    }
    let trimmed = out.trim_matches(|c: char| c == ' ' || c == '.');
    let mut name: String = trimmed.chars().take(60).collect();
    name = name.trim_matches(|c: char| c == ' ' || c == '.').to_string();
    if name.is_empty() {
        name = "Untitled".to_string();
    }
    let upper = name.to_ascii_uppercase();
    let stem = upper.split('.').next().unwrap_or(&upper);
    if matches!(
        stem,
        "CON" | "PRN" | "AUX" | "NUL"
            | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9"
            | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9"
    ) {
        name.push_str(" source");
    }
    name
}
fn asset_folder_prefix(file: &str) -> Option<String> {
    let clean = file.replace('\\', "/");
    let (folder, rest) = clean.split_once('/')?;
    let folder = folder.trim();
    if folder.is_empty() || folder == "." || folder == ".." || rest.is_empty() || rest.contains('/') {
        return None;
    }
    Some(folder.to_string())
}
fn safe_asset_path(root: &Path, rel: &str) -> Result<(PathBuf, String), String> {
    let (full, clean) = trash::safe_subpath(&root.join("assets"), rel)?;
    trash::check_subpath_not_symlink_under(root, "assets", &clean)?;
    Ok((full, clean))
}
fn clean_url_host(raw: &str) -> String {
    url::Url::parse(raw)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_string()))
        .unwrap_or_default()
}
fn unique_folder_name(
    title: &str,
    url: &str,
    id: &str,
    used_lower: &std::collections::HashSet<String>,
) -> String {
    let raw_base = if !title.trim().is_empty() {
        title.trim().to_string()
    } else {
        let host = clean_url_host(url);
        if !host.is_empty() { host } else { "Untitled".to_string() }
    };
    let base = sanitize_folder_name(&raw_base);
    if !used_lower.contains(&base.to_ascii_lowercase()) {
        return base;
    }
    let short_id: String = id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(6)
        .collect();
    let short_id = if short_id.is_empty() { "src".to_string() } else { short_id };
    let truncated: String = base.chars().take(48).collect();
    let tagged = format!("{} ({})", sanitize_folder_name(&truncated), short_id);
    if !used_lower.contains(&tagged.to_ascii_lowercase()) {
        return tagged;
    }
    let mut n = 2usize;
    loop {
        let candidate = format!("{tagged} {n}");
        if !used_lower.contains(&candidate.to_ascii_lowercase()) {
            return candidate;
        }
        n += 1;
    }
}
fn rename_index_with_retry(src: &Path, dest: &Path) -> Result<(), std::io::Error> {
    let mut last_err = None;
    for attempt in 0..4 {
        match fs::rename(src, dest) {
            Ok(()) => return Ok(()),
            Err(e) => {
                #[cfg(target_os = "windows")]
                let sharing_violation = e.raw_os_error() == Some(32);
                #[cfg(not(target_os = "windows"))]
                let sharing_violation = false;
                if sharing_violation && attempt < 3 {
                    last_err = Some(e);
                    std::thread::sleep(std::time::Duration::from_millis(25));
                    continue;
                }
                return Err(e);
            }
        }
    }
    Err(last_err.unwrap_or_else(|| std::io::Error::new(std::io::ErrorKind::Other, "Could not rename index file")))
}
pub(crate) fn write_library_index_at(root: &Path, data: &str) -> Result<(), String> {
    trash::check_not_symlink(root)?;
    match fs::symlink_metadata(root) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Err(format!("Library root is not a directory: {}", root.display())),
        Err(e) => return Err(e.to_string()),
    }
    let index = root.join("library.json");
    let backup = root.join("library.backup.json");
    trash::check_not_symlink(&index)?;
    trash::check_not_symlink(&backup)?;

    let tmp = root.join(format!("library-{}.tmp", uuid::Uuid::new_v4()));
    let write_tmp = (|| -> Result<(), String> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| e.to_string())?;
        file.write_all(data.as_bytes())
            .and_then(|_| file.sync_all())
            .map_err(|e| e.to_string())?;
        drop(file);
        Ok(())
    })();
    if let Err(e) = write_tmp {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }

    match fs::symlink_metadata(&index) {
        Ok(meta) => {
            if !meta.is_file() {
                let _ = fs::remove_file(&tmp);
                return Err("library.json is not a regular file".into());
            }
            let backup_tmp = root.join(format!("library.backup-{}.tmp", uuid::Uuid::new_v4()));
            let backup_res = (|| -> Result<(), String> {
                let mut reader = fs::File::open(&index).map_err(|e| e.to_string())?;
                let mut writer = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&backup_tmp)
                    .map_err(|e| e.to_string())?;
                std::io::copy(&mut reader, &mut writer).map_err(|e| e.to_string())?;
                writer.sync_all().map_err(|e| e.to_string())?;
                drop(writer);
                drop(reader);
                rename_index_with_retry(&backup_tmp, &backup).map_err(|e| e.to_string())?;
                Ok(())
            })();
            if let Err(e) = backup_res {
                let _ = fs::remove_file(&backup_tmp);
                let _ = fs::remove_file(&tmp);
                return Err(e);
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            return Err(e.to_string());
        }
    }

    if let Err(e) = rename_index_with_retry(&tmp, &index) {
        let _ = fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    Ok(())
}
fn organize_library_assets_at(root: &Path) -> Result<(), String> {
    trash::check_library_dirs_safe(root)?;
    let index = root.join("library.json");
    trash::check_not_symlink(&index)?;
    match fs::symlink_metadata(&index) {
        Ok(meta) => {
            if !meta.is_file() {
                return Err("library.json is not a regular file".into());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.to_string()),
    }
    let raw = fs::read_to_string(&index).map_err(|e| e.to_string())?;
    let mut value: serde_json::Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    let Some(sources) = value.as_array_mut() else {
        return Err("Library index must be an array".into());
    };
    let assets_dir = trash::ensure_safe_dir_under(root, &["assets"])?;
    let mut used_lower = std::collections::HashSet::<String>::new();
    for source in sources.iter() {
        if let Some(f) = source["folder"].as_str().filter(|f| !f.trim().is_empty()) {
            used_lower.insert(sanitize_folder_name(f).to_ascii_lowercase());
        } else if let Some(assets) = source["assets"].as_array() {
            for asset in assets {
                if let Some(prefix) = asset["file"].as_str().and_then(asset_folder_prefix) {
                    used_lower.insert(prefix.to_ascii_lowercase());
                    break;
                }
            }
        }
    }
    let mut changed = false;
    let mut assigned_folders = Vec::with_capacity(sources.len());
    for source in sources.iter_mut() {
        let existing_folder = source["folder"]
            .as_str()
            .filter(|f| !f.trim().is_empty())
            .map(sanitize_folder_name)
            .or_else(|| {
                source["assets"]
                    .as_array()
                    .and_then(|arr| arr.iter().find_map(|a| a["file"].as_str().and_then(asset_folder_prefix)))
            });
        let folder = match existing_folder {
            Some(f) => f,
            None => {
                let title = source["title"].as_str().unwrap_or("");
                let url = source["url"].as_str().unwrap_or("");
                let id = source["id"].as_str().unwrap_or("");
                unique_folder_name(title, url, id, &used_lower)
            }
        };
        used_lower.insert(folder.to_ascii_lowercase());
        if source["folder"].as_str() != Some(folder.as_str()) {
            source["folder"] = serde_json::Value::String(folder.clone());
            changed = true;
        }
        assigned_folders.push(folder);
    }
    let mut moved_map = std::collections::HashMap::<String, String>::new();
    for (source, folder) in sources.iter().zip(assigned_folders.iter()) {
        let Some(assets) = source["assets"].as_array() else { continue; };
        for asset in assets {
            let Some(file) = asset["file"].as_str() else { continue; };
            let Ok(norm) = trash::clean_rel_subpath(file) else {
                continue;
            };
            if norm.contains('/') || moved_map.contains_key(&norm) {
                continue;
            }
            let src_path = assets_dir.join(&norm);
            match fs::symlink_metadata(&src_path) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        return Err(format!("Refusing symlink asset path: {}", src_path.display()));
                    }
                    if !meta.is_file() {
                        continue;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.to_string()),
            }
            let dest_dir = trash::ensure_safe_dir_under(root, &["assets", folder])?;
            let dest_path = dest_dir.join(&norm);
            trash::check_not_symlink(&dest_path)?;
            let moved_ok = match fs::symlink_metadata(&dest_path) {
                Ok(meta) if meta.is_file() => true,
                Ok(_) => return Err(format!("Destination is not a file: {}", dest_path.display())),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    if rename_index_with_retry(&src_path, &dest_path).is_ok() {
                        true
                    } else if fs::copy(&src_path, &dest_path).is_ok() {
                        fs::remove_file(&src_path).map_err(|e| e.to_string())?;
                        true
                    } else {
                        false
                    }
                }
                Err(e) => return Err(e.to_string()),
            };
            if moved_ok {
                moved_map.insert(norm.clone(), format!("{folder}/{norm}"));
            }
        }
    }
    for source in sources.iter_mut() {
        let Some(assets) = source["assets"].as_array_mut() else { continue; };
        for asset in assets.iter_mut() {
            let Some(file) = asset["file"].as_str() else { continue; };
            let norm = file.replace('\\', "/");
            let updated = if let Some(new_rel) = moved_map.get(&norm) {
                new_rel.clone()
            } else if norm != file {
                norm
            } else {
                continue;
            };
            asset["file"] = serde_json::Value::String(updated);
            changed = true;
        }
    }
    if changed {
        let formatted = serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?;
        write_library_index_at(root, &formatted)?;
    }
    Ok(())
}
fn rename_source_folder_at(
    root: &Path,
    old_folder: &str,
    new_title: &str,
    url: &str,
    source_id: &str,
    used_folders: Vec<String>,
) -> Result<String, String> {
    trash::check_library_dirs_safe(root)?;
    let clean_old = sanitize_folder_name(old_folder);
    trash::safe_single_name(&clean_old)?;
    let used_lower: std::collections::HashSet<String> = used_folders
        .into_iter()
        .map(|f| sanitize_folder_name(&f).to_ascii_lowercase())
        .collect();
    let new_folder = unique_folder_name(new_title, url, source_id, &used_lower);
    trash::safe_single_name(&new_folder)?;
    if clean_old == new_folder {
        return Ok(new_folder);
    }
    trash::check_ancestors_under_root(root, &["assets", &clean_old])?;
    trash::check_ancestors_under_root(root, &["assets", &new_folder])?;
    trash::check_trash_folder_rename_ready(root, &clean_old, &new_folder)?;

    let assets_dir = root.join("assets");
    let old_path = assets_dir.join(&clean_old);
    let new_path = assets_dir.join(&new_folder);
    let mut renamed_assets = false;

    match fs::symlink_metadata(&old_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(format!("Refusing symlink/junction folder: {}", old_path.display()));
            }
            if !meta.is_dir() {
                return Err(format!("Expected directory at {}", old_path.display()));
            }
            match fs::symlink_metadata(&new_path) {
                Ok(dest_meta) => {
                    if dest_meta.file_type().is_symlink() {
                        return Err(format!("Refusing symlink/junction folder: {}", new_path.display()));
                    }
                    #[cfg(target_os = "windows")]
                    let same_ci = clean_old.eq_ignore_ascii_case(&new_folder);
                    #[cfg(not(target_os = "windows"))]
                    let same_ci = clean_old == new_folder;
                    if !same_ci {
                        return Err("Target source folder already exists".into());
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.to_string()),
            }
            rename_index_with_retry(&old_path, &new_path)
                .map_err(|e| format!("Could not rename source folder: {e}"))?;
            renamed_assets = true;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.to_string()),
    }

    if let Err(e) = trash::rename_trash_folder_at(root, &clean_old, &new_folder) {
        if renamed_assets {
            if let Err(rb_err) = rename_index_with_retry(&new_path, &old_path) {
                return Err(format!("{e}; additionally rollback of assets folder failed: {rb_err}"));
            }
        }
        return Err(e);
    }
    Ok(new_folder)
}
#[tauri::command]
fn rename_source_folder(
    app: tauri::AppHandle,
    old_folder: String,
    new_title: String,
    url: String,
    source_id: String,
    used_folders: Vec<String>,
) -> Result<String, String> {
    let _lock = library_io_lock();
    let root = library_path(&app)?;
    rename_source_folder_at(&root, &old_folder, &new_title, &url, &source_id, used_folders)
}
#[tauri::command]
fn load_library(app: tauri::AppHandle) -> Result<String, String> {
    let _lock = library_io_lock();
    let root = library_path(&app)?;
    trash::check_library_dirs_safe(&root)?;
    organize_library_assets_at(&root)?;
    let p = root.join("library.json");
    trash::check_not_symlink(&p)?;
    match fs::symlink_metadata(&p) {
        Ok(meta) => {
            if !meta.is_file() {
                return Err("library.json is not a regular file".into());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok("[]".into()),
        Err(e) => return Err(e.to_string()),
    }
    let data = fs::read_to_string(&p).map_err(|e| e.to_string())?;
    let mut value: serde_json::Value = serde_json::from_str(&data).map_err(|e| e.to_string())?;
    let Some(sources) = value.as_array_mut() else {
        return Err("Library index must be an array".into());
    };
    let purge = trash::purge_expired_trash_in_sources(
        &root,
        sources,
        trash::current_unix_secs(),
        trash::TRASH_RETENTION_SECS,
    )?;
    let purged = purge.changed;
    trash::reconcile_trash_storage_at(&root, sources)?;
    let palettes_cleared = clear_library_palettes(&mut value);
    if palettes_cleared {
        let cleaned = serde_json::to_string(&value).map_err(|e| e.to_string())?;
        write_library_index_at(&root, &cleaned)?;
        return Ok(cleaned);
    }
    if purged {
        return serde_json::to_string(&value).map_err(|e| e.to_string());
    }
    Ok(data)
}
fn clear_library_palettes(value: &mut serde_json::Value) -> bool {
    let mut changed = false;
    if let Some(sources) = value.as_array_mut() {
        for source in sources {
            if let Some(assets) = source["assets"].as_array_mut() {
                for asset in assets {
                    if let Some(fields) = asset.as_object_mut() {
                        changed |= fields.remove("palette").is_some();
                        changed |= fields.remove("paletteVersion").is_some();
                    }
                }
            }
        }
    }
    changed
}
#[tauri::command]
fn save_library(app: tauri::AppHandle, data: String) -> Result<(), String> {
    let mut value: serde_json::Value = serde_json::from_str(&data).map_err(|e| e.to_string())?;
    if !value.is_array() {
        return Err("Library index must be an array".into());
    }
    let _lock = library_io_lock();
    let root = library_path(&app)?;
    trash::check_library_dirs_safe(&root)?;
    clear_library_palettes(&mut value);
    let serialized = serde_json::to_string(&value).map_err(|e| e.to_string())?;
    write_library_index_at(&root, &serialized)?;
    if let Some(sources) = value.as_array() {
        trash::reconcile_trash_storage_at(&root, sources)?;
    }
    Ok(())
}
fn import_asset_impl(app: tauri::AppHandle, path: String, folder: Option<String>) -> Result<String, String> {
    let root = library_path(&app)?;
    trash::check_library_dirs_safe(&root)?;
    let source = Path::new(&path);
    let ext = source
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    let id = uuid::Uuid::new_v4().to_string();
    let is_image = ["png", "jpg", "jpeg", "webp", "bmp"].contains(&ext.as_str());
    let is_video = ["mp4", "mov", "webm", "mkv"].contains(&ext.as_str());
    let out_ext = if is_image {
        "webp"
    } else if is_video {
        "mp4"
    } else {
        ext.as_str()
    };
    let clean_folder = folder
        .as_deref()
        .map(str::trim)
        .filter(|f| !f.is_empty())
        .map(sanitize_folder_name);
    let target_dir = match clean_folder {
        Some(ref f) => {
            trash::safe_single_name(f)?;
            trash::ensure_safe_dir_under(&root, &["assets", f])?
        }
        None => trash::ensure_safe_dir_under(&root, &["assets"])?,
    };
    let rel = |file: String| match clean_folder {
        Some(ref f) => format!("{f}/{file}"),
        None => file,
    };
    let name = format!("{}.{}", id, out_ext);
    let dest = target_dir.join(&name);
    trash::check_not_symlink(&dest)?;
    if is_image || is_video {
        let ffmpeg = runtime_tools::ensure_ffmpeg()?;
        let mut cmd = Command::new(ffmpeg);
        #[cfg(target_os = "windows")]
        cmd.creation_flags(0x08000000);
        cmd.args(["-v", "error", "-y", "-i", &path]);
        if is_image {
            cmd.args(["-frames:v", "1", "-c:v", "libwebp", "-quality", "88"]);
        } else {
            cmd.args([
                "-c:v",
                "libx264",
                "-crf",
                "23",
                "-preset",
                "fast",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-movflags",
                "+faststart",
            ]);
        }
        let status = cmd.arg(&dest).status();
        if !status.map(|s| s.success()).unwrap_or(false) {
            let _ = fs::remove_file(&dest);
            return Err("Compression failed. Install FFmpeg and ensure it is on PATH; the original file was not modified.".into());
        }
        if !(is_video && (ext == "mov" || ext == "mkv"))
            && fs::metadata(&dest).map_err(|e| e.to_string())?.len()
                >= fs::metadata(source).map_err(|e| e.to_string())?.len()
        {
            let _ = fs::remove_file(&dest);
            let original = format!("{}.{}", id, ext);
            let orig_dest = target_dir.join(&original);
            trash::check_not_symlink(&orig_dest)?;
            fs::copy(source, orig_dest).map_err(|e| e.to_string())?;
            return Ok(rel(original));
        }
    } else {
        fs::copy(source, &dest).map_err(|e| e.to_string())?;
    }
    Ok(rel(name))
}
#[tauri::command]
async fn import_asset(app: tauri::AppHandle, path: String, folder: Option<String>) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let _lock = library_io_lock();
        import_asset_impl(app, path, folder)
    })
        .await
        .map_err(|e| e.to_string())?
}
const FONT_EXTENSIONS: &[&str] = &[
    "ttf", "otf", "woff", "woff2", "eot", "ttc", "otc", "dfont", "pfb", "pfm", "afm", "bdf",
    "pcf", "snf", "fon", "fnt", "sfd",
];

fn is_font_ext(ext: &str) -> bool {
    FONT_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str())
}

#[tauri::command]
async fn import_asset_bytes(app: tauri::AppHandle, name: String, bytes: Vec<u8>, folder: Option<String>) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let ext = Path::new(&name).extension().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
        if !["png", "jpg", "jpeg", "webp", "gif", "svg", "mp4", "webm", "mov", "mkv"].contains(&ext.as_str()) && !is_font_ext(&ext) { return Err("Unsupported file type".into()); }
        let path = std::env::temp_dir().join(format!("sightline-{}.{}", uuid::Uuid::new_v4(), ext));
        fs::write(&path, bytes).map_err(|e| e.to_string())?;
        let result = {
            let _lock = library_io_lock();
            import_asset_impl(app, path.to_string_lossy().into_owned(), folder)
        };
        let _ = fs::remove_file(path);
        result
    }).await.map_err(|e| e.to_string())?
}
#[tauri::command]
async fn download_post_media(app: tauri::AppHandle, source_url: String, use_brave: Option<bool>, folder: Option<String>) -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let url = url::Url::parse(&source_url).map_err(|_| "Invalid post link")?;
        let host = url.host_str().unwrap_or("").trim_start_matches("www.");
        if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() || !["instagram.com", "pinterest.com", "pin.it", "x.com", "twitter.com"].contains(&host) { return Err("Use an Instagram, Pinterest or X post link.".to_string()); }
        let temp = std::env::temp_dir().join(format!("sightline-post-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&temp).map_err(|e|e.to_string())?;
        let result = (|| {
            let gdl = runtime_tools::ensure_gallery_dl()?;
            let mut cmd = match gdl {
                runtime_tools::GalleryDlTool::Binary(ref exe) => Command::new(exe),
                runtime_tools::GalleryDlTool::PythonModule(ref py) => {
                    let mut c = Command::new(py);
                    c.args(["-m", "gallery_dl"]);
                    c
                }
            };
            #[cfg(target_os = "windows")] cmd.creation_flags(0x08000000);
            cmd.args(["--range", "1-20", "--destination"]).arg(&temp);
            if use_brave.unwrap_or(false) && host=="instagram.com" { cmd.args(["--cookies-from-browser", &format!("{}/instagram.com", instagram_browser(&app))]); }
            let output = cmd.arg("--").arg(url.as_str()).output().map_err(|e| format!("Could not run gallery-dl: {e}"))?;
            if !output.status.success() { return Err(if host=="instagram.com" {"Could not download Instagram media. Check your sign-in and gallery-dl setup; the link remains saved.".to_string()} else {format!("Could not download media: {}", String::from_utf8_lossy(&output.stderr).chars().take(400).collect::<String>())}); }
            fn collect(dir:&Path, out:&mut Vec<PathBuf>) -> Result<(),String> { for entry in fs::read_dir(dir).map_err(|e|e.to_string())? { let entry=entry.map_err(|e|e.to_string())?;let path=entry.path();if entry.file_type().map_err(|e|e.to_string())?.is_dir(){collect(&path,out)?}else if ["jpg","jpeg","png","webp","gif","mp4","webm","mov"].contains(&path.extension().and_then(|v|v.to_str()).unwrap_or("").to_lowercase().as_str()){out.push(path)} } Ok(()) }
            let mut paths=Vec::new();collect(&temp,&mut paths)?;paths.sort();if paths.is_empty(){return Err("No downloadable media found. The link is saved; you can import files manually.".to_string())}
            let _lock = library_io_lock();
            let mut imported=Vec::new();for path in paths { imported.push(import_asset_impl(app.clone(),path.to_string_lossy().to_string(),folder.clone())?); } Ok(imported)
        })();let _=fs::remove_dir_all(&temp);result
    }).await.map_err(|e|e.to_string())?
}
#[cfg(target_os = "windows")]
#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteW(
        window: isize,
        operation: *const u16,
        file: *const u16,
        parameters: *const u16,
        directory: *const u16,
        show: i32,
    ) -> isize;
}
#[tauri::command]
fn open_url(url: String) -> Result<(), String> {
    let parsed = url::Url::parse(&url).map_err(|_| "Invalid URL")?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("Only HTTP and HTTPS links can be opened".into());
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = std::ffi::OsStr::new(&url)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        if unsafe {
            ShellExecuteW(
                0,
                std::ptr::null(),
                wide.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
            )
        } <= 32
        {
            return Err("Could not open the link".into());
        }
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let program = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        Command::new(program)
            .arg(&url)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}
#[tauri::command]
fn install_font(app: tauri::AppHandle, file: String, name: String) -> Result<String, String> {
    let root = library_path(&app)?;
    trash::check_library_dirs_safe(&root)?;
    let (source, _) = safe_asset_path(&root, &file)?;
    if !fs::symlink_metadata(&source).map(|m| !m.file_type().is_symlink() && m.is_file()).unwrap_or(false) {
        return Err("Font file not found".into());
    }
    font_install::install(&source, &name)
}
#[derive(serde::Serialize)]
struct PreviewInfo {
    thumbnail: Option<String>,
    palette: Vec<String>,
}
fn preview_impl(app: tauri::AppHandle, file: String) -> Result<PreviewInfo, String> {
    let root = library_path(&app)?;
    trash::check_library_dirs_safe(&root)?;
    let (source, _) = safe_asset_path(&root, &file)?;
    if !fs::symlink_metadata(&source)
        .map(|m| !m.file_type().is_symlink() && m.is_file())
        .unwrap_or(false)
    {
        return Err("Asset not found".into());
    }
    let ext = source
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext == "svg" || is_font_ext(&ext) {
        return Ok(PreviewInfo {
            thumbnail: None,
            palette: vec![],
        });
    }
    let dir = trash::ensure_safe_dir_under(&root, &["thumbnails"])?;
    let stem = source
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or("Invalid file name")?;
    let name = format!("{stem}.jpg");
    trash::safe_single_name(&name)?;
    let output = dir.join(&name);
    trash::check_not_symlink(&output)?;
    let Ok(ffmpeg) = runtime_tools::ensure_ffmpeg() else {
        return Ok(PreviewInfo { thumbnail: None, palette: vec![] });
    };
    let mut thumb = Command::new(&ffmpeg);
    #[cfg(target_os = "windows")]
    thumb.creation_flags(0x08000000);
    let result = thumb
        .args(["-v", "error", "-y", "-i"])
        .arg(&source)
        .args([
            "-frames:v",
            "1",
            "-vf",
            "scale=400:-2:force_original_aspect_ratio=decrease",
            "-q:v",
            "5",
        ])
        .arg(&output)
        .status();
    let thumbnail = if result.map(|v| v.success()).unwrap_or(false) {
        Some(name)
    } else {
        let _ = fs::remove_file(&output);
        None
    };
    Ok(PreviewInfo { thumbnail, palette: vec![] })
}
#[tauri::command]
async fn prepare_preview(app: tauri::AppHandle, file: String) -> Result<PreviewInfo, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let _lock = library_io_lock();
        preview_impl(app, file)
    })
        .await
        .map_err(|e| e.to_string())?
}
#[tauri::command]
fn delete_asset_file(app: tauri::AppHandle, file: String) -> Result<(), String> {
    let _lock = library_io_lock();
    let root = library_path(&app)?;
    trash::delete_unreferenced_asset_file_at(&root, &file)
}
#[tauri::command]
async fn trash_items(
    app: tauri::AppHandle,
    targets: Vec<trash::TrashTarget>,
    now_iso: Option<String>,
) -> Result<trash::TrashCommandResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let _lock = library_io_lock();
        let root = library_path(&app)?;
        trash::trash_items_at(&root, &targets, now_iso.as_deref())
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn restore_from_trash(
    app: tauri::AppHandle,
    targets: Vec<trash::TrashTarget>,
) -> Result<trash::TrashCommandResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let _lock = library_io_lock();
        let root = library_path(&app)?;
        trash::restore_items_at(&root, &targets)
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn permanently_delete_trashed(
    app: tauri::AppHandle,
    targets: Vec<trash::TrashTarget>,
) -> Result<trash::TrashCommandResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let _lock = library_io_lock();
        let root = library_path(&app)?;
        trash::permanently_delete_trashed_at(&root, &targets)
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn clear_trash(app: tauri::AppHandle) -> Result<trash::TrashCommandResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let _lock = library_io_lock();
        let root = library_path(&app)?;
        trash::clear_trash_at(&root)
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn purge_expired_trash(app: tauri::AppHandle) -> Result<trash::TrashCommandResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let _lock = library_io_lock();
        let root = library_path(&app)?;
        trash::purge_expired_trash_at(
            &root,
            trash::current_unix_secs(),
            trash::TRASH_RETENTION_SECS,
        )
    })
    .await
    .map_err(|e| e.to_string())?
}
fn remove_custom_thumbnails(root: &Path, stem: &str) -> Result<(), String> {
    trash::check_ancestors_under_root(root, &["thumbnails"])?;
    let dir = root.join("thumbnails");
    let prefix = format!("{stem}-t");
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(rest) = name.strip_prefix(&prefix) {
                if let Some(ms) = rest.strip_suffix(".jpg") {
                    if !ms.is_empty() && ms.bytes().all(|b| b.is_ascii_digit()) {
                        let path = entry.path();
                        if fs::symlink_metadata(&path)
                            .map(|m| !m.file_type().is_symlink() && m.is_file())
                            .unwrap_or(false)
                        {
                            let _ = fs::remove_file(path);
                        }
                    }
                }
            }
        }
    }
    Ok(())
}
#[tauri::command]
async fn set_video_thumbnail(app: tauri::AppHandle, file: String, time: f64, previous: Option<String>) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !time.is_finite() || time < 0.0 {
            return Err("Invalid frame time".to_string());
        }
        let _lock = library_io_lock();
        let root = library_path(&app)?;
        trash::check_library_dirs_safe(&root)?;
        let (source, _) = safe_asset_path(&root, &file)?;
        if !fs::symlink_metadata(&source)
            .map(|m| !m.file_type().is_symlink() && m.is_file())
            .unwrap_or(false)
        {
            return Err("Video file not found".into());
        }
        let stem = source.file_stem().and_then(|s| s.to_str()).ok_or("Invalid file name")?.to_string();
        let dir = trash::ensure_safe_dir_under(&root, &["thumbnails"])?;
        let name = format!("{stem}-t{}.jpg", (time * 1000.0).round() as u64);
        trash::safe_single_name(&name)?;
        let output = dir.join(&name);
        trash::check_not_symlink(&output)?;
        let ffmpeg = runtime_tools::ensure_ffmpeg()?;
        let mut cmd = Command::new(ffmpeg);
        #[cfg(target_os = "windows")]
        cmd.creation_flags(0x08000000);
        let ok = cmd
            .args(["-v", "error", "-y", "-ss"])
            .arg(format!("{time:.3}"))
            .arg("-i")
            .arg(&source)
            .args(["-frames:v", "1", "-vf", "scale=640:-2:force_original_aspect_ratio=decrease", "-q:v", "4"])
            .arg(&output)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok || !output.is_file() {
            let _ = fs::remove_file(&output);
            return Err("Could not capture that frame. Make sure FFmpeg is installed.".into());
        }
        if let Some(prev) = previous {
            if let Ok(prev_name) = trash::safe_single_name(&prev) {
                let is_custom = prev_name.starts_with(&format!("{stem}-t")) && prev_name.ends_with(".jpg");
                if is_custom && prev_name != name {
                    let prev_path = dir.join(prev_name);
                    if fs::symlink_metadata(&prev_path)
                        .map(|m| !m.file_type().is_symlink() && m.is_file())
                        .unwrap_or(false)
                    {
                        let _ = fs::remove_file(prev_path);
                    }
                }
            }
        }
        Ok(name)
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn prepare_video_proxy(app: tauri::AppHandle, file: String) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let _lock = library_io_lock();
        let root = library_path(&app)?;
        trash::check_library_dirs_safe(&root)?;
        let (source, _) = safe_asset_path(&root, &file)?;
        if !fs::symlink_metadata(&source)
            .map(|m| !m.file_type().is_symlink() && m.is_file())
            .unwrap_or(false)
        {
            return Err("Video file not found".into());
        }
        let stem = source.file_stem().and_then(|s| s.to_str()).ok_or("Invalid file name")?.to_string();
        let dir = trash::ensure_safe_dir_under(&root, &["previews"])?;
        let name = format!("{stem}.v2.mp4");
        trash::safe_single_name(&name)?;
        let out = dir.join(&name);
        trash::check_not_symlink(&out)?;
        let already_exists = fs::symlink_metadata(&out)
            .map(|m| !m.file_type().is_symlink() && m.is_file())
            .unwrap_or(false);
        if already_exists || media_cache::make_video_proxy(&source, &out) {
            Ok(Some(name))
        } else {
            Ok(None)
        }
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
fn warm_discover_thumbs(app: tauri::AppHandle) -> Result<(), String> {
    media_cache::warm_discover_thumbs(&app)
}
#[tauri::command]
async fn reset_video_thumbnail(app: tauri::AppHandle, file: String) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let _lock = library_io_lock();
        let root = library_path(&app)?;
        trash::check_library_dirs_safe(&root)?;
        let (source, _) = safe_asset_path(&root, &file)?;
        let stem = source.file_stem().and_then(|s| s.to_str()).ok_or("Invalid file name")?.to_string();
        let dir = root.join("thumbnails");
        remove_custom_thumbnails(&root, &stem)?;
        let default_name = format!("{stem}.jpg");
        trash::safe_single_name(&default_name)?;
        let default = dir.join(&default_name);
        if fs::symlink_metadata(&default)
            .map(|m| !m.file_type().is_symlink() && m.is_file())
            .unwrap_or(false)
        {
            return Ok(Some(default_name));
        }
        Ok(preview_impl(app, file)?.thumbnail)
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
fn reveal_asset_file(app: tauri::AppHandle, file: String, trashed: Option<bool>) -> Result<(), String> {
    let root = library_path(&app)?;
    let asset = trash::resolve_asset_disk_path(&root, &file, trashed)?;
    let canonical = fs::canonicalize(&asset).unwrap_or(asset);
    #[cfg(target_os = "windows")]
    {
        // Strip extended-length `\\?\` prefix so explorer.exe selects the file reliably.
        let display = canonical.to_string_lossy();
        let clean = display.strip_prefix(r"\\?\").unwrap_or(&display);
        Command::new("explorer.exe")
            .raw_arg(format!("/select,\"{}\"", clean))
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Could not open File Explorer: {e}"))
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg("-R")
            .arg(&canonical)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        let dir = canonical.parent().unwrap_or(&root);
        Command::new("xdg-open")
            .arg(dir)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}
#[tauri::command]
fn get_asset_path(app: tauri::AppHandle, file: String, trashed: Option<bool>) -> Result<String, String> {
    let root = library_path(&app)?;
    let asset = trash::resolve_asset_disk_path(&root, &file, trashed)?;
    let canonical = fs::canonicalize(&asset).unwrap_or(asset);
    let display = canonical.to_string_lossy();
    Ok(display.strip_prefix(r"\\?\").unwrap_or(&display).to_string())
}
#[tauri::command]
async fn copy_image_to_clipboard(
    app: tauri::AppHandle,
    file: Option<String>,
    png_bytes: Option<Vec<u8>>,
    trashed: Option<bool>,
    time: Option<f64>,
) -> Result<(), String> {
    if time.is_some_and(|t| !t.is_finite() || t < 0.0) {
        return Err("Invalid frame time".into());
    }
    #[cfg(target_os = "windows")]
    {
        let resolved_asset = match file {
            Some(rel) => {
                let root = library_path(&app)?;
                let asset = trash::resolve_asset_disk_path(&root, &rel, trashed)?;
                Some(asset)
            }
            None => None,
        };
        return tauri::async_runtime::spawn_blocking(move || {
            let temp_png = std::env::temp_dir()
                .join(format!("sightline-clip-{}.png", uuid::Uuid::new_v4()));
            let mut created_temp = false;
            let image_path = if let Some(bytes) = png_bytes.filter(|b| !b.is_empty()) {
                fs::write(&temp_png, bytes).map_err(|e| e.to_string())?;
                created_temp = true;
                temp_png.clone()
            } else if let Some(asset) = resolved_asset {
                let ext = asset
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_ascii_lowercase())
                    .unwrap_or_default();
                if time.is_none() && matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "bmp" | "gif") {
                    asset
                } else {
                    let ffmpeg = runtime_tools::ensure_ffmpeg()?;
                    let mut ff = Command::new(ffmpeg);
                    ff.creation_flags(0x08000000);
                    ff.args(["-v", "error", "-y"]);
                    if let Some(time) = time {
                        ff.arg("-ss").arg(format!("{time:.6}"));
                    }
                    let out = ff
                        .arg("-i")
                        .arg(&asset)
                        .args(["-frames:v", "1"])
                        .arg(&temp_png)
                        .output()
                        .map_err(|e| format!("Could not convert image for clipboard: {e}"))?;
                    if !out.status.success() || !temp_png.is_file() {
                        let _ = fs::remove_file(&temp_png);
                        return Err("Could not prepare image for clipboard".into());
                    }
                    created_temp = true;
                    temp_png.clone()
                }
            } else {
                return Err("No image provided to copy".into());
            };

            let canonical = fs::canonicalize(&image_path).unwrap_or(image_path);
            let display = canonical.to_string_lossy();
            let clean = display.strip_prefix(r"\\?\").unwrap_or(&display).to_string();

            let mut ps = Command::new("powershell.exe");
            ps.creation_flags(0x08000000);
            let script = "Add-Type -AssemblyName System.Windows.Forms, System.Drawing; $img = [System.Drawing.Image]::FromFile($env:SIGHTLINE_CLIP_IMG); try { [System.Windows.Forms.Clipboard]::SetImage($img) } finally { $img.Dispose() }";
            let output = ps
                .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", script])
                .env("SIGHTLINE_CLIP_IMG", &clean)
                .output();
            if created_temp {
                let _ = fs::remove_file(&temp_png);
            }
            let output = output.map_err(|e| format!("Could not access clipboard: {e}"))?;
            if output.status.success() {
                Ok(())
            } else {
                Err(format!(
                    "Could not copy image to clipboard: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                ))
            }
        })
        .await
        .map_err(|e| e.to_string())?;
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (app, file, png_bytes, trashed, time);
        Err("Native image clipboard fallback is only configured for Windows".into())
    }
}
#[tauri::command]
async fn copy_video_frame_to_clipboard(app: tauri::AppHandle, file: String, trashed: Option<bool>, time: f64) -> Result<(), String> {
    if !time.is_finite() || time < 0.0 { return Err("Invalid frame time".into()); }
    #[cfg(target_os = "windows")]
    {
        let root = library_path(&app)?;
        let asset = trash::resolve_asset_disk_path(&root, &file, trashed)?;
        tauri::async_runtime::spawn_blocking(move || {
            let ffmpeg = runtime_tools::ensure_ffmpeg()?;
            let mut ff = Command::new(ffmpeg);
            ff.creation_flags(0x08000000);
            let output = ff.args(["-v", "error", "-ss"]).arg(format!("{time:.6}"))
                .arg("-i").arg(asset).args(["-frames:v", "1", "-f", "image2pipe", "-vcodec", "png", "pipe:1"])
                .output().map_err(|e| format!("Could not capture video frame: {e}"))?;
            if !output.status.success() || output.stdout.is_empty() {
                return Err("Could not capture video frame".into());
            }
            let image = image::load_from_memory_with_format(&output.stdout, image::ImageFormat::Png)
                .map_err(|e| format!("Could not decode video frame: {e}"))?.into_rgba8();
            let (width, height) = image.dimensions();
            let data = arboard::ImageData { width: width as usize, height: height as usize, bytes: image.into_raw().into() };
            arboard::Clipboard::new().and_then(|mut clipboard| clipboard.set_image(data))
                .map_err(|e| format!("Could not access clipboard: {e}"))
        }).await.map_err(|e| e.to_string())?
    }
    #[cfg(not(target_os = "windows"))]
    { let _ = (app, file, trashed); Err("Native frame copying is only available on Windows".into()) }
}
#[derive(serde::Serialize, serde::Deserialize)]
struct Capture {
    id: String,
    file: String,
    title: String,
    url: String,
    kind: String,
    #[serde(default)]
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    family: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    weight: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "weightMin")]
    weight_min: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "weightMax")]
    weight_max: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "isVariable")]
    is_variable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    style: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "fontSource")]
    font_source: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    category: String,
    #[serde(default)]
    notes: String,
    #[serde(default)]
    annotations: Vec<serde_json::Value>,
}
fn inbox(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().download_dir().map_err(|e| e.to_string())?.join("Sightline").join("inbox");
    let config = app.path().app_config_dir().map_err(|e| e.to_string())?;
    fs::create_dir_all(&config).map_err(|e| e.to_string())?;
    fs::write(config.join("capture-inbox.txt"), dir.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
    Ok(dir)
}
fn valid_capture(c: &Capture) -> bool {
    let extensions: &[&str] = match c.kind.as_str() {
        "image" => &["png", "jpg", "jpeg", "webp", "gif", "svg", "bmp", "avif", "ico"][..],
        "video" => &["webm", "mp4"][..],
        "font" => FONT_EXTENSIONS,
        _ => return false,
    };
    uuid::Uuid::parse_str(&c.id).is_ok()
        && extensions
            .iter()
            .any(|ext| c.file == format!("{}.{}", c.id, ext))
}

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct SystemFontVariant {
    family: String,
    full_name: String,
    weight: u16,
    style: String,
    path: String,
    format: String,
}

fn infer_font_weight_and_style(label: &str) -> (String, u16, String) {
    let mut clean = label
        .replace("(TrueType)", "")
        .replace("(OpenType)", "")
        .replace("(All res)", "")
        .trim()
        .to_string();
    if let Some((first, _)) = clean.split_once('&') {
        clean = first.trim().to_string();
    }
    let full_name = clean.clone();
    let lower = clean.to_ascii_lowercase();
    let style = if lower.contains("italic") || lower.contains("oblique") {
        "italic".to_string()
    } else {
        "normal".to_string()
    };
    let weight = if lower.contains("thin") || lower.contains("hairline") {
        100
    } else if lower.contains("extralight") || lower.contains("extra light") || lower.contains("ultralight") || lower.contains("ultra light") {
        200
    } else if lower.contains("semilight") || lower.contains("semi light") {
        350
    } else if lower.contains("light") {
        300
    } else if lower.contains("semibold") || lower.contains("semi bold") || lower.contains("demibold") || lower.contains("demi bold") {
        600
    } else if lower.contains("extrabold") || lower.contains("extra bold") || lower.contains("ultrabold") || lower.contains("ultra bold") {
        800
    } else if lower.contains("bold") {
        700
    } else if lower.contains("medium") {
        500
    } else if lower.contains("black") || lower.contains("heavy") {
        900
    } else {
        400
    };
    let mut family = clean;
    for suffix in [
        "ExtraLight Italic", "Extra Light Italic", "UltraLight Italic", "Ultra Light Italic",
        "SemiLight Italic", "Semi Light Italic", "SemiBold Italic", "Semi Bold Italic",
        "DemiBold Italic", "Demi Bold Italic", "ExtraBold Italic", "Extra Bold Italic",
        "UltraBold Italic", "Ultra Bold Italic", "Thin Italic", "Hairline Italic",
        "Light Italic", "Medium Italic", "Bold Italic", "Black Italic", "Heavy Italic",
        "ExtraLight", "Extra Light", "UltraLight", "Ultra Light",
        "SemiLight", "Semi Light", "SemiBold", "Semi Bold",
        "DemiBold", "Demi Bold", "ExtraBold", "Extra Bold",
        "UltraBold", "Ultra Bold", "Hairline", "Thin", "Light", "Regular", "Normal",
        "Medium", "Bold", "Black", "Heavy", "Italic", "Oblique", "Roman",
    ] {
        if family.len() > suffix.len() {
            let tail_start = family.len() - suffix.len();
            if family
                .get(tail_start..)
                .map(|tail| tail.eq_ignore_ascii_case(suffix))
                .unwrap_or(false)
                && family.as_bytes().get(tail_start.saturating_sub(1)).copied() == Some(b' ')
            {
                family = family[..tail_start].trim().to_string();
                break;
            }
        }
    }
    if family.is_empty() {
        family = full_name.clone();
    }
    (family, weight, style)
}

fn parse_windows_font_reg_line(line: &str, windows_fonts_dir: &Path) -> Option<SystemFontVariant> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let idx = trimmed.find("REG_SZ")?;
    let name_part = trimmed[..idx].trim();
    let file_part = trimmed[idx + "REG_SZ".len()..].trim();
    if name_part.is_empty() || file_part.is_empty() {
        return None;
    }
    let resolved = {
        let p = PathBuf::from(file_part);
        if p.is_absolute() {
            p
        } else {
            windows_fonts_dir.join(p)
        }
    };
    let ext = resolved
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if !is_font_ext(&ext) {
        return None;
    }
    let (family, weight, style) = infer_font_weight_and_style(name_part);
    let full_name = name_part
        .replace("(TrueType)", "")
        .replace("(OpenType)", "")
        .replace("(All res)", "")
        .trim()
        .to_string();
    Some(SystemFontVariant {
        family,
        full_name,
        weight,
        style,
        path: resolved.to_string_lossy().into_owned(),
        format: ext.to_ascii_uppercase(),
    })
}

fn system_font_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(windir) = std::env::var_os("WINDIR") {
        dirs.push(PathBuf::from(windir).join("Fonts"));
    } else {
        dirs.push(PathBuf::from(r"C:\Windows\Fonts"));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(PathBuf::from(local).join("Microsoft").join("Windows").join("Fonts"));
    }
    dirs
}

#[tauri::command]
async fn list_system_fonts() -> Result<Vec<SystemFontVariant>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut variants = Vec::new();
        let mut seen_paths = std::collections::HashSet::<String>::new();
        #[cfg(target_os = "windows")]
        {
            let dirs = system_font_dirs();
            let win_fonts = dirs.first().cloned().unwrap_or_else(|| PathBuf::from(r"C:\Windows\Fonts"));
            for (hive, key) in [
                (winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE), r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts"),
                (winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER), r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts"),
            ] {
                let Ok(fonts_key) = hive.open_subkey(key) else { continue };
                for (name, value) in fonts_key.enum_values().flatten() {
                    let Ok(file) = <String as winreg::types::FromRegValue>::from_reg_value(&value) else { continue };
                    let line = format!("{name}    REG_SZ    {file}");
                    if let Some(item) = parse_windows_font_reg_line(&line, &win_fonts) {
                        if Path::new(&item.path).is_file() && seen_paths.insert(item.path.to_ascii_lowercase()) {
                            variants.push(item);
                        }
                    }
                }
            }
            for dir in dirs {                if let Ok(entries) = fs::read_dir(&dir) {
                    for entry in entries.flatten() {
                        let p = entry.path();
                        if !p.is_file() {
                            continue;
                        }
                        let ext = p
                            .extension()
                            .and_then(|s| s.to_str())
                            .map(|s| s.to_ascii_lowercase())
                            .unwrap_or_default();
                        if !is_font_ext(&ext) {
                            continue;
                        }
                        let path_str = p.to_string_lossy().into_owned();
                        if !seen_paths.insert(path_str.to_ascii_lowercase()) {
                            continue;
                        }
                        let stem = p
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("Font")
                            .replace(['_', '-'], " ");
                        let (family, weight, style) = infer_font_weight_and_style(&stem);
                        variants.push(SystemFontVariant {
                            family,
                            full_name: stem,
                            weight,
                            style,
                            path: path_str,
                            format: ext.to_ascii_uppercase(),
                        });
                    }
                }
            }
        }
        variants.sort_by(|a, b| {
            a.family
                .to_ascii_lowercase()
                .cmp(&b.family.to_ascii_lowercase())
                .then(a.style.cmp(&b.style))
                .then(a.weight.cmp(&b.weight))
                .then(a.full_name.cmp(&b.full_name))
        });
        Ok(variants)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn import_system_font(
    app: tauri::AppHandle,
    path: String,
    folder: Option<String>,
) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let candidate = PathBuf::from(&path);
        let canonical = fs::canonicalize(&candidate).map_err(|_| "System font file not found".to_string())?;
        if !canonical.is_file() {
            return Err("System font file not found".into());
        }
        let ext = canonical
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        if !is_font_ext(&ext) {
            return Err("Unsupported font format".into());
        }
        let allowed = system_font_dirs().into_iter().any(|dir| {
            fs::canonicalize(&dir)
                .map(|cdir| canonical.starts_with(&cdir))
                .unwrap_or(false)
        });
        if !allowed {
            return Err("Font path is outside Windows font folders".into());
        }
        let _lock = library_io_lock();
        import_asset_impl(app, canonical.to_string_lossy().into_owned(), folder)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoogleFontEntry {
    family: String,
    category: String,
    variants: Vec<String>,
    popularity: u32,
    designers: Vec<String>,
}

fn parse_google_fonts_metadata(raw: &str) -> Result<Vec<GoogleFontEntry>, String> {
    let trimmed = raw.trim_start();
    let json_text = trimmed.strip_prefix(")]}'").unwrap_or(trimmed).trim_start();
    let parsed: serde_json::Value =
        serde_json::from_str(json_text).map_err(|e| format!("Invalid Google Fonts catalog: {e}"))?;
    let list = parsed["familyMetadataList"]
        .as_array()
        .ok_or("Missing Google Fonts family list")?;
    let mut entries = Vec::with_capacity(list.len());
    for item in list {
        let Some(family) = item["family"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let category = item["category"].as_str().unwrap_or("Sans Serif").to_string();
        let popularity = item["popularity"].as_u64().unwrap_or(9999) as u32;
        let designers = item["designers"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let mut variants: Vec<String> = item["fonts"]
            .as_object()
            .map(|map| map.keys().cloned().collect())
            .unwrap_or_default();
        variants.sort_by_key(|v| {
            let is_italic = v.ends_with('i');
            let weight: u16 = v.trim_end_matches('i').parse().unwrap_or(400);
            (is_italic, weight)
        });
        if variants.is_empty() {
            variants.push("400".to_string());
        }
        entries.push(GoogleFontEntry {
            family: family.to_string(),
            category,
            variants,
            popularity,
            designers,
        });
    }
    entries.sort_by_key(|e| e.popularity);
    Ok(entries)
}

#[tauri::command]
async fn fetch_google_fonts_catalog(app: tauri::AppHandle) -> Result<Vec<GoogleFontEntry>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let cache = dir.join("google-fonts-catalog.json");
        if let Ok(meta) = fs::metadata(&cache) {
            if let Ok(modified) = meta.modified() {
                if modified.elapsed().map(|d| d.as_secs() < 86400).unwrap_or(false) {
                    if let Ok(raw) = fs::read_to_string(&cache) {
                        if let Ok(entries) = serde_json::from_str::<Vec<GoogleFontEntry>>(&raw) {
                            if !entries.is_empty() {
                                return Ok(entries);
                            }
                        }
                    }
                }
            }
        }
        let mut cmd = Command::new("curl.exe");
        #[cfg(target_os = "windows")]
        cmd.creation_flags(0x08000000);
        let fetched = cmd
            .args([
                "-fsSL",
                "--max-time",
                "15",
                "https://fonts.google.com/metadata/fonts",
            ])
            .output();
        match fetched {
            Ok(out) if out.status.success() => {
                let raw = String::from_utf8_lossy(&out.stdout);
                let entries = parse_google_fonts_metadata(&raw)?;
                if let Ok(serialized) = serde_json::to_vec(&entries) {
                    let _ = fs::write(&cache, serialized);
                }
                Ok(entries)
            }
            _ => {
                if let Ok(raw) = fs::read_to_string(&cache) {
                    if let Ok(entries) = serde_json::from_str::<Vec<GoogleFontEntry>>(&raw) {
                        return Ok(entries);
                    }
                }
                Err("Could not fetch Google Fonts catalog. Check your internet connection.".into())
            }
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedGoogleFontFace {
    style: String,
    weight: u16,
    url: String,
}

fn parse_google_font_css(css: &str) -> Vec<ParsedGoogleFontFace> {
    let mut faces = Vec::new();
    for block in css.split("@font-face") {
        let Some(body) = block.split('{').nth(1).and_then(|s| s.split('}').next()) else {
            continue;
        };
        let mut style = "normal".to_string();
        let mut weight: u16 = 400;
        let mut font_url = String::new();
        for line in body.split(';') {
            let trimmed = line.trim();
            if let Some(val) = trimmed.strip_prefix("font-style:") {
                let v = val.trim().to_ascii_lowercase();
                if v == "italic" || v == "oblique" {
                    style = "italic".to_string();
                }
            } else if let Some(val) = trimmed.strip_prefix("font-weight:") {
                let first = val.trim().split_whitespace().next().unwrap_or("400");
                if let Ok(w) = first.parse::<u16>() {
                    weight = w;
                }
            } else if let Some(val) = trimmed.strip_prefix("src:") {
                if let Some(start) = val.find("url(") {
                    let after = &val[start + 4..];
                    if let Some(end) = after.find(')') {
                        let candidate = after[..end].trim().trim_matches(|c| c == '"' || c == '\'');
                        if candidate.starts_with("https://fonts.gstatic.com/") {
                            font_url = candidate.to_string();
                        }
                    }
                }
            }
        }
        if !font_url.is_empty() {
            faces.push(ParsedGoogleFontFace {
                style,
                weight,
                url: font_url,
            });
        }
    }
    faces
}

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ImportedFontVariant {
    file: String,
    name: String,
    family: String,
    weight: u16,
    style: String,
}

#[tauri::command]
async fn import_google_font(
    app: tauri::AppHandle,
    family: String,
    variants: Vec<String>,
    folder: Option<String>,
) -> Result<Vec<ImportedFontVariant>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let clean_family = family.trim();
        if clean_family.is_empty() || clean_family.len() > 120 {
            return Err("Invalid font family name".into());
        }
        let mut tuples: Vec<(u8, u16)> = variants
            .iter()
            .filter_map(|v| {
                let trim = v.trim().to_ascii_lowercase();
                let is_italic = trim.ends_with('i') || trim.ends_with("italic");
                let digits: String = trim.chars().take_while(|c| c.is_ascii_digit()).collect();
                let w = if digits.is_empty() { 400 } else { digits.parse::<u16>().ok()? };
                Some((if is_italic { 1 } else { 0 }, w.clamp(100, 1000)))
            })
            .collect();
        if tuples.is_empty() {
            tuples.push((0, 400));
        }
        tuples.sort();
        tuples.dedup();
        let has_italic = tuples.iter().any(|(it, _)| *it == 1);
        let axis_spec = if has_italic {
            let parts: Vec<String> = tuples.iter().map(|(it, w)| format!("{it},{w}")).collect();
            format!("ital,wght@{}", parts.join(";"))
        } else {
            let parts: Vec<String> = tuples.iter().map(|(_, w)| w.to_string()).collect();
            format!("wght@{}", parts.join(";"))
        };
        let mut css_url = url::Url::parse("https://fonts.googleapis.com/css2").map_err(|e| e.to_string())?;
        css_url
            .query_pairs_mut()
            .append_pair("family", &format!("{clean_family}:{axis_spec}"));

        let mut cmd = Command::new("curl.exe");
        #[cfg(target_os = "windows")]
        cmd.creation_flags(0x08000000);
        let css_out = cmd
            .args(["-fsSL", "--max-time", "15", css_url.as_str()])
            .output()
            .map_err(|e| format!("Could not download Google Font CSS: {e}"))?;
        if !css_out.status.success() {
            return Err(format!(
                "Could not fetch \"{clean_family}\" from Google Fonts. Try selecting fewer weights."
            ));
        }
        let css = String::from_utf8_lossy(&css_out.stdout);
        let faces = parse_google_font_css(&css);
        if faces.is_empty() {
            return Err("No downloadable font files returned by Google Fonts".into());
        }

        let mut imported = Vec::new();
        for face in faces {
            let parsed_font_url = url::Url::parse(&face.url).map_err(|_| "Invalid font file URL")?;
            if parsed_font_url.scheme() != "https" || parsed_font_url.host_str() != Some("fonts.gstatic.com") {
                continue;
            }
            let ext = Path::new(parsed_font_url.path())
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_lowercase())
                .filter(|s| is_font_ext(s))
                .unwrap_or_else(|| "ttf".to_string());
            let temp = std::env::temp_dir().join(format!("sightline-gf-{}.{}", uuid::Uuid::new_v4(), ext));
            let mut dl = Command::new("curl.exe");
            #[cfg(target_os = "windows")]
            dl.creation_flags(0x08000000);
            let dl_out = dl
                .args(["-fsSL", "--max-time", "20", "-o"])
                .arg(&temp)
                .arg(parsed_font_url.as_str())
                .output();
            let import_res = match dl_out {
                Ok(out) if out.status.success() && temp.is_file() => {
                    let _lock = library_io_lock();
                    import_asset_impl(app.clone(), temp.to_string_lossy().into_owned(), folder.clone())
                }
                _ => Err(format!("Failed to download weight {}", face.weight)),
            };
            let _ = fs::remove_file(&temp);
            let file = import_res?;
            let style_label = if face.style == "italic" { " Italic" } else { "" };
            imported.push(ImportedFontVariant {
                file,
                name: format!("{clean_family} {}{}", face.weight, style_label),
                family: clean_family.to_string(),
                weight: face.weight,
                style: face.style,
            });
        }
        if imported.is_empty() {
            return Err("No font variants could be imported".into());
        }
        Ok(imported)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn capture_open_requests(app: tauri::AppHandle) -> Result<Vec<String>, String> {
    let dir = inbox(&app)?;
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err.to_string()),
    };
    Ok(entries.filter_map(Result::ok).filter_map(|entry| {
        let name = entry.file_name();
        let id = name.to_str()?.strip_suffix(".open")?;
        uuid::Uuid::parse_str(id).ok().map(|id| id.to_string())
    }).collect())
}

#[tauri::command]
fn take_capture_open_request(app: tauri::AppHandle, id: String) -> Result<bool, String> {
    let id = uuid::Uuid::parse_str(&id).map_err(|_| "Invalid asset ID")?;
    let marker = inbox(&app)?.join(format!("{id}.open"));
    match fs::remove_file(marker) {
        Ok(()) => {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
            Ok(true)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err.to_string()),
    }
}
#[tauri::command]
fn pending_captures(app: tauri::AppHandle) -> Result<Vec<Capture>, String> {
    let dir = inbox(&app)?;
    if !dir.exists() {
        return Ok(vec![]);
    }
    let mut captures = Vec::new();
    for entry in fs::read_dir(&dir).map_err(|e| e.to_string())?.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if let Ok(data) = fs::read_to_string(&path) {
            if let Ok(c) = serde_json::from_str::<Capture>(&data) {
                if valid_capture(&c)
                    && path.file_name().and_then(|s| s.to_str())
                        == Some(format!("{}.json", c.id).as_str())
                    && dir.join(&c.file).is_file()
                {
                    let stamp = fs::metadata(&path)
                        .ok()
                        .and_then(|m| m.created().or_else(|_| m.modified()).ok())
                        .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                    let name = path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or_default()
                        .to_string();
                    captures.push((stamp, name, c));
                }
            }
        }
    }
    captures.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    Ok(captures.into_iter().map(|(_, _, c)| c).collect())
}
#[tauri::command]
async fn import_capture(app: tauri::AppHandle, capture: Capture, folder: Option<String>) -> Result<String, String> {
    if !valid_capture(&capture) {
        return Err("Invalid capture".into());
    }
    let path = inbox(&app)?
        .join(&capture.file)
        .to_string_lossy()
        .to_string();
    tauri::async_runtime::spawn_blocking(move || {
        let _lock = library_io_lock();
        if capture.kind == "video" && capture.file.ends_with(".mp4") {
            // The bridge already rendered this clip; preserve it without a second encode.
            let root = library_path(&app)?;
            trash::check_library_dirs_safe(&root)?;
            let clean_folder = folder
                .as_deref()
                .map(str::trim)
                .filter(|f| !f.is_empty())
                .map(sanitize_folder_name);
            let target_dir = match clean_folder {
                Some(ref f) => {
                    trash::safe_single_name(f)?;
                    trash::ensure_safe_dir_under(&root, &["assets", f])?
                }
                None => trash::ensure_safe_dir_under(&root, &["assets"])?,
            };
            let name = format!("{}.mp4", uuid::Uuid::new_v4());
            let dest = target_dir.join(&name);
            trash::check_not_symlink(&dest)?;
            fs::copy(&path, dest).map_err(|e| e.to_string())?;
            Ok(match clean_folder {
                Some(f) => format!("{f}/{name}"),
                None => name,
            })
        } else {
            import_asset_impl(app, path, folder)
        }
    })
        .await
        .map_err(|e| e.to_string())?
}
#[tauri::command]
fn acknowledge_capture(app: tauri::AppHandle, capture: Capture) -> Result<(), String> {
    if !valid_capture(&capture) {
        return Err("Invalid capture".into());
    }
    let dir = inbox(&app)?;
    // Remove the manifest first: once the library index contains this id it is safe to retry cleanup.
    let manifest = dir.join(format!("{}.json", capture.id));
    if manifest.exists() {
        fs::remove_file(manifest).map_err(|e| e.to_string())?;
    }
    let media = dir.join(capture.file);
    if media.exists() {
        fs::remove_file(media).map_err(|e| e.to_string())?;
    }
    Ok(())
}
fn main() {
    #[cfg(target_os = "windows")]
    if std::env::args().any(|arg| arg == "--discover-refresh") {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            let dir = PathBuf::from(appdata).join("com.sightline.app");
            let stamp = dir.join("discover-scheduled-success.txt");
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
            let last = fs::read_to_string(&stamp).ok().and_then(|x| x.parse::<u64>().ok()).unwrap_or(0);
            if now.saturating_sub(last) >= 3600 || !dir.join("discover-server-state.json").exists() {
                let result = run_discover_refresh(&dir.join("discover-sites.json"));
                if let Ok(ref output) = result {
                    if serde_json::from_str::<serde_json::Value>(output).map(|v| v["centralized"] == true).unwrap_or(false) {
                        let _ = fs::write(&stamp, now.to_string());
                    }
                }
                let _ = fs::write(dir.join("discover-scheduled-status.txt"), format!("{now}: {:?}", result));
            }
            let instagram_stamp=dir.join("instagram-scan-success.txt");
            let instagram_last=fs::read_to_string(&instagram_stamp).ok().and_then(|x|x.parse::<u64>().ok()).unwrap_or(0);
            let instagram_attempt=fs::read_to_string(dir.join("instagram-scan-attempt.txt")).ok().and_then(|x|x.parse::<u64>().ok()).unwrap_or(0);
            if now.saturating_sub(instagram_last)>=7*86400 && now.saturating_sub(instagram_attempt)>=86400 {
                if let Ok(config)=fs::read(dir.join("instagram-sync-config.json")) {
                    if let Ok(collections)=serde_json::from_slice::<Vec<InstagramCollection>>(&config) {
                        use std::net::ToSocketAddrs;
                        let instagram_online=("www.instagram.com",443).to_socket_addrs().ok().map(|mut addresses|addresses.any(|address|std::net::TcpStream::connect_timeout(&address,std::time::Duration::from_secs(2)).is_ok())).unwrap_or(false);
                        if !instagram_online { return; }
                        let result=scan_instagram_at(&dir,&collections,false);
                        let complete=result.as_ref().map(|state|collections.iter().all(|c|state["collections"][&c.name]["status"]=="complete")).unwrap_or(false);
                        let _=fs::write(dir.join("instagram-scheduled-status.txt"),if complete{"Instagram scan completed; open Sightline to process the queue."}else{"Instagram scan failed; sign in and retry in Sightline."});
                    }
                }
            }
        }
        return;
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let handle = app.handle().clone();
            std::thread::spawn(move || {
                let _ = bridge_setup::sync_bundled_extension(&handle);
                let _ = bridge_setup::ensure_bridge_registered();
            });
            Ok(())
        })
        .register_asynchronous_uri_scheme_protocol(media_cache::THUMB_SCHEME, |ctx, request, responder| {
            let app = ctx.app_handle().clone();
            let path = request.uri().path().to_string();
            std::thread::spawn(move || responder.respond(media_cache::serve_discover_thumb(&app, &path)));
        })
        .invoke_handler(tauri::generate_handler![
            refresh_discover_catalog,
            add_discover_site,
            setup_discover_schedule,
            load_discover_catalog,
            discover_images_dir,
            load_discover_palettes,
            initialize_discover_catalog,
            scan_instagram_collections,
            load_instagram_queue,
            acknowledge_instagram_posts,
            export_app_data,
            restore_app_data,
            use_default_library,
            get_library,
            fetch_favicon,
            set_library,
            load_library,
            save_library,
            rename_source_folder,
            open_url,
            import_asset,
            import_asset_bytes,
            download_post_media,
            install_font,
            list_system_fonts,
            import_system_font,
            fetch_google_fonts_catalog,
            import_google_font,
            prepare_preview,
            delete_asset_file,
            trash_items,
            restore_from_trash,
            permanently_delete_trashed,
            clear_trash,
            purge_expired_trash,
            reveal_asset_file,
            get_asset_path,
            copy_image_to_clipboard,
            copy_video_frame_to_clipboard,
            pending_captures,
            capture_open_requests,
            take_capture_open_request,
            import_capture,
            acknowledge_capture,
            set_video_thumbnail,
            prepare_video_proxy,
            warm_discover_thumbs,
            reset_video_thumbnail,
            video_editor::probe_video_asset,
            video_editor::export_edited_video,
            runtime_tools::runtime_tools_status,
            runtime_tools::ensure_runtime_tools,
            bridge_setup::get_extension_setup_status,
            bridge_setup::open_extension_folder,
            bridge_setup::connect_browser_extension,
            bridge_setup::disconnect_browser_extension
        ])
        .run(tauri::generate_context!())
        .expect("failed to run Sightline");
}

#[cfg(test)]
mod font_name_tests {
    use super::*;
    #[test]
    fn non_ascii_family_names_do_not_panic() {
        for name in ["แบบอักษรไทย Regular (TrueType)", "ก Bold (TrueType)", "خط عربي (TrueType)", "ไทย", "Noto Sans Thai Bold (TrueType)"] {
            let (family, _, _) = infer_font_weight_and_style(name);
            assert!(!family.is_empty());
        }
        assert_eq!(infer_font_weight_and_style("Noto Sans Thai Bold (TrueType)").0, "Noto Sans Thai");
    }
}

#[cfg(test)]
mod capture_tests {
    use super::*;
    #[test]
    fn rendered_mp4_is_accepted_but_untrusted_paths_are_not() {
        let id = uuid::Uuid::new_v4().to_string();
        let mut c = Capture {
            id: id.clone(),
            file: format!("{id}.mp4"),
            title: "Example".into(),
            url: String::new(),
            kind: "video".into(),
            name: String::new(),
            family: None,
            weight: None,
            weight_min: None,
            weight_max: None,
            is_variable: None,
            style: None,
            font_source: None,
            tags: vec![],
            category: String::new(),
            notes: String::new(),
            annotations: vec![],
        };
        assert!(valid_capture(&c));
        c.file = format!("../{id}.mp4");
        assert!(!valid_capture(&c));
        c.file = format!("{id}.exe");
        assert!(!valid_capture(&c));
        c.kind = "image".into();
        for ext in ["jpg", "webp", "gif", "svg", "avif"] {
            c.file = format!("{id}.{ext}");
            assert!(valid_capture(&c));
        }
        c.file = format!("../{id}.gif");
        assert!(!valid_capture(&c));
    }

    #[test]
    fn font_capture_preserves_metadata_and_defaults_legacy_records() {
        let id = uuid::Uuid::new_v4().to_string();
        let legacy_json = serde_json::json!({
            "id": id,
            "file": format!("{id}.woff2"),
            "title": "Example",
            "url": "https://example.com",
            "kind": "font",
            "name": "Inter"
        });
        let legacy: Capture = serde_json::from_value(legacy_json).unwrap();
        assert!(valid_capture(&legacy));
        assert_eq!(legacy.family, None);
        assert_eq!(legacy.weight, None);
        assert_eq!(legacy.is_variable, None);

        let var_json = serde_json::json!({
            "id": id,
            "file": format!("{id}.woff2"),
            "title": "Example",
            "url": "https://example.com",
            "kind": "font",
            "name": "Inter 100-900",
            "family": "Inter",
            "weight": 400,
            "weightMin": 100,
            "weightMax": 900,
            "isVariable": true,
            "style": "normal",
            "fontSource": "capture"
        });
        let captured: Capture = serde_json::from_value(var_json).unwrap();
        assert!(valid_capture(&captured));
        assert_eq!(captured.family.as_deref(), Some("Inter"));
        assert_eq!(captured.weight, Some(400));
        assert_eq!(captured.weight_min, Some(100));
        assert_eq!(captured.weight_max, Some(900));
        assert_eq!(captured.is_variable, Some(true));
        assert_eq!(captured.style.as_deref(), Some("normal"));
        assert_eq!(captured.font_source.as_deref(), Some("capture"));
    }

    #[test]
    fn font_extensions_and_registry_parsing_work_across_formats_and_weights() {
        for ext in ["ttf", "otf", "woff", "woff2", "eot", "ttc", "dfont", "pfb"] {
            assert!(is_font_ext(ext), "expected {ext} to be recognized");
        }
        assert!(!is_font_ext("exe"));

        let win_fonts = Path::new(r"C:\Windows\Fonts");
        let parsed = parse_windows_font_reg_line(
            "    Arial Bold Italic (TrueType)    REG_SZ    arialbi.ttf",
            win_fonts,
        )
        .expect("registry font line should parse");
        assert_eq!(parsed.family, "Arial");
        assert_eq!(parsed.weight, 700);
        assert_eq!(parsed.style, "italic");
        assert_eq!(parsed.format, "TTF");
        assert_eq!(parsed.path, r"C:\Windows\Fonts\arialbi.ttf");

        let semilight = parse_windows_font_reg_line(
            "    Segoe UI Semilight (TrueType)    REG_SZ    segoeuisl.ttf",
            win_fonts,
        )
        .expect("semilight font line should parse");
        assert_eq!(semilight.family, "Segoe UI");
        assert_eq!(semilight.weight, 350);
        assert_eq!(semilight.style, "normal");
    }

    #[test]
    fn google_fonts_css_parser_extracts_styles_weights_and_gstatic_urls() {
        let sample = r#"
@font-face {
  font-family: 'Inter';
  font-style: italic;
  font-weight: 600;
  src: url(https://fonts.gstatic.com/s/inter/v20/italic600.ttf) format('truetype');
}
@font-face {
  font-family: 'Inter';
  font-style: normal;
  font-weight: 700;
  src: url(https://fonts.gstatic.com/s/inter/v20/bold700.ttf) format('truetype');
}
@font-face {
  font-family: 'Evil';
  font-style: normal;
  font-weight: 400;
  src: url(https://evil.example/font.ttf) format('truetype');
}
"#;
        let faces = parse_google_font_css(sample);
        assert_eq!(faces.len(), 2);
        assert_eq!(
            faces[0],
            ParsedGoogleFontFace {
                style: "italic".into(),
                weight: 600,
                url: "https://fonts.gstatic.com/s/inter/v20/italic600.ttf".into(),
            }
        );
        assert_eq!(faces[1].weight, 700);
    }

    #[test]
    fn sanitize_and_safe_asset_path_handle_subfolders_and_reject_traversal() {
        assert_eq!(
            sanitize_folder_name("Extrafazant | Social Content, Video's & Animatie"),
            "Extrafazant Social Content, Video's & Animatie"
        );
        assert_eq!(sanitize_folder_name("CON"), "CON source");
        assert_eq!(sanitize_folder_name("...   "), "Untitled");

        let root = std::env::temp_dir().join("sightline-safe-path-test");
        assert!(safe_asset_path(&root, "abc.webp").is_ok());
        let nested = safe_asset_path(&root, "Revolut/abc.webp").unwrap();
        assert_eq!(nested.1, "Revolut/abc.webp");
        assert_eq!(nested.0, root.join("assets").join("Revolut").join("abc.webp"));
        assert!(safe_asset_path(&root, "../secret.txt").is_err());
        assert!(safe_asset_path(&root, "a/b/c.webp").is_err());
        assert!(safe_asset_path(&root, "/abs.webp").is_err());
        assert!(safe_asset_path(&root, "").is_err());
    }

    #[test]
    fn organize_library_assets_migrates_flat_files_and_linked_fonts() {
        let root = std::env::temp_dir().join(format!("sightline-org-test-{}", uuid::Uuid::new_v4()));
        let assets = root.join("assets");
        fs::create_dir_all(&assets).unwrap();
        fs::write(assets.join("a1.webp"), b"img1").unwrap();
        fs::write(assets.join("font1.woff2"), b"fontdata").unwrap();
        fs::write(assets.join("ig1.mp4"), b"vid1").unwrap();
        fs::write(assets.join("ig2.webp"), b"img2").unwrap();

        let library = serde_json::json!([
            {
                "id": "11111111-1111-1111-1111-111111111111",
                "title": "Extrafazant | Social Content",
                "url": "https://extrafazant.nl/",
                "assets": [
                    { "id": "a1", "file": "a1.webp", "kind": "image", "name": "Shot" },
                    { "id": "f1", "file": "font1.woff2", "kind": "font", "name": "Inter" }
                ]
            },
            {
                "id": "22222222-2222-2222-2222-222222222222",
                "title": "Instagram post",
                "url": "https://www.instagram.com/p/AAA/",
                "assets": [
                    { "id": "i1", "file": "ig1.mp4", "kind": "video", "name": "Clip" }
                ]
            },
            {
                "id": "33333333-3333-3333-3333-333333333333",
                "title": "Instagram post",
                "url": "https://www.instagram.com/p/BBB/",
                "assets": [
                    { "id": "i2", "file": "ig2.webp", "kind": "image", "name": "Post" },
                    { "id": "f2", "file": "font1.woff2", "kind": "font", "name": "Inter" }
                ]
            }
        ]);
        fs::write(root.join("library.json"), serde_json::to_string_pretty(&library).unwrap()).unwrap();

        organize_library_assets_at(&root).unwrap();

        let updated: serde_json::Value = serde_json::from_str(&fs::read_to_string(root.join("library.json")).unwrap()).unwrap();
        assert_eq!(updated[0]["folder"], "Extrafazant Social Content");
        assert_eq!(updated[0]["assets"][0]["file"], "Extrafazant Social Content/a1.webp");
        assert_eq!(updated[0]["assets"][1]["file"], "Extrafazant Social Content/font1.woff2");
        assert_eq!(updated[1]["folder"], "Instagram post");
        assert_eq!(updated[1]["assets"][0]["file"], "Instagram post/ig1.mp4");
        assert_eq!(updated[2]["folder"], "Instagram post (333333)");
        assert_eq!(updated[2]["assets"][0]["file"], "Instagram post (333333)/ig2.webp");
        assert_eq!(updated[2]["assets"][1]["file"], "Extrafazant Social Content/font1.woff2");

        assert!(assets.join("Extrafazant Social Content").join("a1.webp").is_file());
        assert!(assets.join("Extrafazant Social Content").join("font1.woff2").is_file());
        assert!(assets.join("Instagram post").join("ig1.mp4").is_file());
        assert!(assets.join("Instagram post (333333)").join("ig2.webp").is_file());
        assert!(!assets.join("a1.webp").exists());
        assert!(!assets.join("font1.woff2").exists());

        // Calling organize again should be a clean idempotent no-op
        organize_library_assets_at(&root).unwrap();
        let _ = fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod library_palette_tests {
    #[test]
    fn removes_only_library_asset_palettes() {
        let mut data = serde_json::json!([{"title":"Keep", "assets":[{"id":"a", "palette":["#ffffff"], "paletteVersion":1, "annotations":[{"text":"Keep"}]}]}]);
        assert!(super::clear_library_palettes(&mut data));
        assert!(data[0]["assets"][0].get("palette").is_none());
        assert_eq!(data[0]["assets"][0]["annotations"][0]["text"], "Keep");
        assert!(!super::clear_library_palettes(&mut data));
    }
}

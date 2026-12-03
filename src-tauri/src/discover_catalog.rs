use serde_json::Value;
use std::{collections::{HashMap, HashSet}, fs, path::Path};

const TRACKING_QUERY_PARAMS: &[&str] = &[
    "ref", "ref_src", "ref_url", "referer", "referrer", "via", "source", "src",
    "fbclid", "gclid", "dclid", "msclkid", "yclid", "mc_cid", "mc_eid",
    "si", "srsltid", "igshid", "_hsenc", "_hsmi", "trk",
    "awwwards", "cssda", "fwa", "jury", "lapa", "lapaninja", "godly", "pixlpin", "gsap", "enter",
];

pub fn key(value: &str) -> Option<String> {
    let u = url::Url::parse(value).ok()?;
    if !matches!(u.scheme(), "http" | "https") { return None; }
    let host = u.host_str()?.trim_start_matches("www.").to_lowercase();
    let mut query: Vec<_> = u.query_pairs().filter(|(k, v)| {
        let k = k.to_lowercase();
        !k.starts_with("utm_")
            && !TRACKING_QUERY_PARAMS.contains(&k.as_str())
            && !(v.is_empty() && (k.len() <= 1 || k == "r"))
            && !((host == "youtube.com" || host == "youtu.be") && k == "t")
    }).map(|(k,v)| (k.into_owned(),v.into_owned())).collect();
    query.sort();
    serde_json::to_string(&(host, if u.path().trim_end_matches('/').is_empty() { "/" } else { u.path().trim_end_matches('/') }, query)).ok()
}

pub fn eligible(row: &Value) -> bool {
    row["sources"].as_array().map(|sources| sources.iter().any(|s| {
        match s["name"].as_str().unwrap_or("") {
            "FWA" | "CSS Design Awards" | "GSAP" | "Pixlpin" | "Manual" => true,
            "Awwwards" => s["awards"].as_array().map(|awards| awards.iter().any(|a| {
                matches!(a.as_str().unwrap_or("").to_lowercase().as_str(),
                    "site of the day" | "site of the month" | "site of the year" | "developer award")
            })).unwrap_or(false),
            _ => false,
        }
    })).unwrap_or(false)
}

fn row_key(row: &Value) -> Option<String> { key(row["url"].as_str()?) }

pub fn reconcile(seed: Vec<Value>, local: Vec<Value>, previous: &HashSet<String>) -> Vec<Value> {
    let mut local: HashMap<_, _> = local.into_iter().filter_map(|r| Some((row_key(&r)?, r))).collect();
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    for mut row in seed.into_iter().filter(eligible) {
        let Some(k) = row_key(&row) else { continue };
        if !seen.insert(k.clone()) { continue; }
        if let Some(old) = local.remove(&k) {
            // Preserve cached media only while it represents the current preview.
            if old["image"].as_str().unwrap_or("").starts_with("local:") &&
                (old["imageUrl"] == row["image"] || old["imageUrl"].is_null()) {
                row["imageUrl"] = row["image"].clone();
                row["image"] = old["image"].clone();
            }
            for field in ["colors", "colorSource"] {
                if row.get(field).is_none() && old.get(field).is_some() { row[field] = old[field].clone(); }
            }
            // A refresh can discover another award/source before the next release.
            if let Some(sources) = old["sources"].as_array() {
                let current = row["sources"].as_array_mut().unwrap();
                for source in sources {
                    if let Some(saved) = current.iter_mut().find(|s| s["name"] == source["name"] && s["url"] == source["url"]) {
                        if let Some(awards) = source["awards"].as_array() {
                            let mut combined = saved["awards"].as_array().cloned().unwrap_or_default();
                            for award in awards { if !combined.contains(award) { combined.push(award.clone()); } }
                            saved["awards"] = serde_json::json!(combined);
                        }
                        if source["date"].as_str() > saved["date"].as_str() { saved["date"] = source["date"].clone(); }
                    } else { current.push(source.clone()); }
                }
            }
        }
        result.push(row);
    }
    let mut extras: Vec<_> = local.into_iter().filter(|(k,r)| !previous.contains(k) && eligible(r)).collect();
    extras.sort_by(|a,b| a.0.cmp(&b.0));
    result.extend(extras.into_iter().map(|(_,r)| r));
    result
}

/// Appends websites the user added themselves. They are kept apart from the shared
/// catalog so syncs and updates cannot drop them.
pub fn with_user_sites(catalog: &str, user_path: &Path) -> Result<String, String> {
    if !user_path.exists() { return Ok(catalog.to_string()); }
    let mut rows: Vec<Value> = serde_json::from_str(catalog).map_err(|e| e.to_string())?;
    let user: Vec<Value> = serde_json::from_slice(&fs::read(user_path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let mut seen: HashSet<String> = rows.iter().filter_map(row_key).collect();
    for row in user {
        if let Some(k) = row_key(&row) { if seen.insert(k) { rows.push(row); } }
    }
    serde_json::to_string(&rows).map_err(|e| e.to_string())
}

pub fn load_cached(path: &Path) -> Result<String, String> {
    // Writers atomically replace snapshots; readers never need the update lock.
    let data = match fs::read_to_string(path) {
        Ok(data) => data,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound =>
            include_str!("../../public/study-sites.json").to_owned(),
        Err(error) => return Err(error.to_string()),
    };
    with_user_sites(&data, &path.with_file_name("discover-user-sites.json"))
}

fn write_changed(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if fs::read(path).ok().as_deref() == Some(bytes) { return Ok(()); }
    let temp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    fs::write(&temp, bytes).map_err(|e| e.to_string())?;
    if let Err(e) = fs::rename(&temp, path) { let _ = fs::remove_file(temp); return Err(e.to_string()); }
    Ok(())
}

// Caller holds discover-sites.lock. Keep all past bundle keys so removed entries
// cannot return through a stale local catalog or a restored backup.
pub fn sync_unlocked(path: &Path) -> Result<String, String> {
    // A synced server catalog is authoritative; a bundle or backup must never merge into it.
    if path.with_file_name("discover-server-state.json").exists() && path.exists() {
        return fs::read_to_string(path).map_err(|e| e.to_string());
    }
    let seed: Vec<Value> = serde_json::from_str(include_str!("../../public/study-sites.json")).map_err(|e| e.to_string())?;
    let local = if path.exists() { serde_json::from_slice(&fs::read(path).map_err(|e|e.to_string())?).map_err(|e|e.to_string())? } else { Vec::new() };
    let state_path = path.with_file_name("discover-bundled-keys.json");
    let state: Value = if state_path.exists() { serde_json::from_slice(&fs::read(&state_path).map_err(|e|e.to_string())?).map_err(|e|e.to_string())? } else { serde_json::json!({"known":[],"current":[]}) };
    let mut known: HashSet<String> = serde_json::from_value(state["known"].clone()).map_err(|e|e.to_string())?;
    let rows = reconcile(seed.clone(), local, &known);
    known.extend(seed.iter().filter_map(row_key));
    let data = serde_json::to_string(&rows).map_err(|e|e.to_string())?;
    write_changed(path, data.as_bytes())?;
    let mut keys: Vec<_> = known.into_iter().collect(); keys.sort();
    let current: Vec<_> = seed.iter().filter_map(row_key).collect();
    write_changed(&state_path, &serde_json::to_vec(&serde_json::json!({"known":keys,"current":current})).map_err(|e|e.to_string())?)?;
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn site(url: &str, source: &str, awards: &[&str]) -> Value {
        json!({"title":"Site","url":url,"image":"https://img.test/a.jpg","tags":[],
            "sources":[{"name":source,"url":"https://source.test/","awards":awards}]})
    }
    #[test]
    fn qualification_preserves_overlap_and_stronger_awards() {
        let mut row = site("https://site.test", "Lapa Ninja", &[]);
        assert!(!eligible(&row));
        row["sources"].as_array_mut().unwrap().push(json!({"name":"GSAP"}));
        assert!(eligible(&row));
        assert!(!eligible(&site("https://site.test", "Awwwards", &["Honorable Mention"])));
        assert!(eligible(&site("https://site.test", "Awwwards", &["Honorable Mention", "Site of the Day"])));
    }
    #[test]
    fn release_adds_updates_and_retires_without_losing_fresh_or_manual_sites() {
        let old = site("http://www.existing.test/?utm_source=old&awwwards=true&jury", "GSAP", &[]);
        let retired = site("https://retired.test", "GSAP", &[]);
        let fresh = site("https://fresh.test", "FWA", &[]);
        let manual = site("https://manual.test", "Manual", &[]);
        let previous = [row_key(&old).unwrap(), row_key(&retired).unwrap()].into_iter().collect();
        let mut updated = site("https://existing.test", "GSAP", &[]);
        updated["title"] = json!("Updated");
        let added = site("https://new.test", "CSS Design Awards", &[]);
        let result = reconcile(vec![updated, added], vec![old, retired.clone(), fresh, manual], &previous);
        assert_eq!(result.len(), 4);
        assert_eq!(result[0]["title"], "Updated");
        assert!(!result.iter().any(|r| row_key(r) == row_key(&retired)));
        // Restoring an older backup must not revive a previously bundled removal.
        let again = reconcile(result.clone(), vec![retired], &previous);
        assert_eq!(again, result);
        assert_eq!(key("https://www.youtube.com/watch?v=ic-bHSoIUaA&t=1s"), key("https://youtube.com/watch?v=ic-bHSoIUaA"));
    }
    #[test]
    fn cached_previews_and_palettes_survive_release_updates() {
        let seed = site("https://cached.test", "GSAP", &[]);
        let mut old = seed.clone();
        old["imageUrl"] = old["image"].clone();
        old["image"] = json!("local:preview.webp");
        old["colors"] = json!(["#abcdef"]);
        let result = reconcile(vec![seed], vec![old], &HashSet::new());
        assert_eq!(result[0]["image"], "local:preview.webp");
        assert_eq!(result[0]["colors"][0], "#abcdef");
    }
    #[test]
    fn cached_catalog_stays_readable_during_an_update() {
        let dir = std::env::temp_dir().join(format!("discover-read-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("discover-sites.json");
        let old = serde_json::to_string(&vec![site("https://cached.test", "GSAP", &[])]).unwrap();
        fs::write(&path, &old).unwrap();
        let lock = fs::OpenOptions::new().read(true).write(true).create(true).open(path.with_extension("lock")).unwrap();
        lock.try_lock().unwrap();
        assert_eq!(load_cached(&path).unwrap(), old);
        let next = serde_json::to_string(&vec![site("https://updated.test", "GSAP", &[])]).unwrap();
        write_changed(&path, next.as_bytes()).unwrap();
        assert_eq!(load_cached(&path).unwrap(), next);
        drop(lock);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn first_launch_can_read_the_bundle_without_writing_or_taking_a_lock() {
        let dir = std::env::temp_dir().join(format!("discover-first-read-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("discover-sites.json");
        let lock = fs::OpenOptions::new().read(true).write(true).create(true).open(path.with_extension("lock")).unwrap();
        lock.try_lock().unwrap();
        let rows: Vec<Value> = serde_json::from_str(&load_cached(&path).unwrap()).unwrap();
        assert!(!rows.is_empty());
        assert!(!path.exists());
        drop(lock);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn server_catalog_is_not_merged_with_a_release_bundle() {
        let dir = std::env::temp_dir().join(format!("discover-server-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("discover-sites.json");
        let data = serde_json::to_string(&vec![site("https://server-only.test", "GSAP", &[])]).unwrap();
        fs::write(&path, &data).unwrap();
        fs::write(dir.join("discover-server-state.json"), r#"{"schema":1}"#).unwrap();
        assert_eq!(sync_unlocked(&path).unwrap(), data);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn sync_migrates_existing_catalog_and_is_idempotent() {
        let dir = std::env::temp_dir().join(format!("discover-sync-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("discover-sites.json");
        fs::write(&path, serde_json::to_vec(&vec![
            site("https://manual.test", "Manual", &[]),
            site("https://lapa-only.test", "Lapa Ninja", &[])
        ]).unwrap()).unwrap();
        let first = sync_unlocked(&path).unwrap();
        assert_eq!(first, sync_unlocked(&path).unwrap());
        let rows: Vec<Value> = serde_json::from_str(&first).unwrap();
        assert!(rows.iter().any(|r| r["url"] == "https://manual.test"));
        assert!(!rows.iter().any(|r| r["url"] == "https://lapa-only.test"));
        assert!(dir.join("discover-bundled-keys.json").exists());
        fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod user_site_tests {
    use super::*;
    #[test]
    fn user_sites_are_appended_once_and_survive_a_catalog_change() {
        let path = std::env::temp_dir().join(format!("sightline-user-sites-{}.json", uuid::Uuid::new_v4()));
        let mine = serde_json::json!({"title":"Mine","url":"https://mine.test/","sources":[{"name":"Manual"}]});
        let shared = serde_json::json!({"title":"Shared","url":"https://shared.test/","sources":[{"name":"GSAP"}]});
        fs::write(&path, serde_json::to_vec(&vec![mine.clone(), shared.clone()]).unwrap()).unwrap();
        let catalog = serde_json::to_string(&vec![shared]).unwrap();
        let merged: Vec<Value> = serde_json::from_str(&with_user_sites(&catalog, &path).unwrap()).unwrap();
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[1]["url"], "https://mine.test/");
        let empty: Vec<Value> = serde_json::from_str(&with_user_sites("[]", &path).unwrap()).unwrap();
        assert_eq!(empty.len(), 2);
        fs::remove_file(path).unwrap();
    }
}

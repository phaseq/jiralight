use crate::{api_error, issue_key, string, Client, Result};
use serde_json::{json, Value};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How long attachments opened in a viewer stay cached.
const KEEP_OPENED_FILES: Duration = Duration::from_secs(24 * 60 * 60);

/// Cache for attachment files, shared by all sessions for a Jira site: files opened in
/// a viewer, image previews, and media IDs. Attachments never change, so entries only
/// expire. Attachment IDs are unique per site, so the site's host separates the caches.
pub(crate) fn opened_files(host: &str) -> PathBuf {
    std::env::temp_dir()
        .join("JiraLight Attachments")
        .join(host)
}

impl Drop for Client {
    fn drop(&mut self) {
        remove_expired(&self.files);
        // Test clients each use their own cache folder.
        #[cfg(test)]
        if self
            .files
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(crate::tests::TEST_CACHE))
        {
            let _ = fs::remove_dir_all(&self.files);
        }
    }
}

impl Client {
    pub(crate) fn download(&self, data: &Value) -> Result<Value> {
        let id = string(data, "id")?;
        let destination = Path::new(string(data, "path")?);
        let parent = destination
            .parent()
            .ok_or("Choose a destination for the download.")?;
        let scratch = self.stream_attachment(id, parent)?;
        fs::rename(&scratch.0, destination).map_err(save_error)?;
        Ok(Value::Null)
    }

    /// Saves an attachment in the cache for a viewer, such as Quick Look, and returns its
    /// path. Files are reused for a day and deleted after that.
    pub(crate) fn attachment_file(&self, data: &Value) -> Result<Value> {
        let id = attachment_id(data)?;
        let name = safe_filename(data["name"].as_str().unwrap_or("Attachment"), id);
        remove_expired(&self.files);
        let folder = self.files.join(id);
        let path = folder.join(name);
        if age(&path).is_none_or(|age| age >= KEEP_OPENED_FILES) {
            fs::create_dir_all(&folder).map_err(save_error)?;
            let scratch = self.stream_attachment(id, &folder)?;
            fs::rename(&scratch.0, &path).map_err(save_error)?;
        }
        Ok(json!(path))
    }

    /// Reads data cached for an attachment, such as its preview, if it is less than a day old.
    pub(crate) fn read_cached(&self, id: &str, item: CachedItem) -> Option<Vec<u8>> {
        let path = self.files.join(id).join(item.file());
        age(&path).filter(|age| *age < KEEP_OPENED_FILES)?;
        fs::read(path).ok()
    }

    /// Caches data for an attachment. Failures only cost a later download.
    pub(crate) fn write_cached(&self, id: &str, item: CachedItem, data: &[u8]) {
        let folder = self.files.join(id);
        if fs::create_dir_all(&folder).is_err() {
            return;
        }
        // Write a scratch file and rename it, so readers never see partial data.
        let scratch = folder.join(format!(".{}-{}.partial", item.file(), std::process::id()));
        if fs::write(&scratch, data).is_ok()
            && fs::rename(&scratch, folder.join(item.file())).is_ok()
        {
            return;
        }
        let _ = fs::remove_file(scratch);
    }

    pub(crate) fn download_all(&self, data: &Value) -> Result<Value> {
        let issue = issue_key(data)?;
        let current = self.json(
            "GET",
            &format!("rest/api/3/issue/{issue}"),
            &[("fields", "attachment")],
            None,
        )?;
        let attachments = current["fields"]["attachment"]
            .as_array()
            .ok_or("Jira did not return this issue's attachments.")?;
        let base = Path::new(string(data, "directory")?);
        if !base.is_absolute() {
            return Err("The Downloads folder path is invalid.".into());
        }
        fs::create_dir_all(base).map_err(save_error)?;
        let folder = base.join(issue);
        fs::create_dir_all(&folder).map_err(save_error)?;
        if fs::symlink_metadata(&folder)
            .map_err(save_error)?
            .file_type()
            .is_symlink()
        {
            return Err("The issue's download folder is a symbolic link.".into());
        }
        let actual_base = fs::canonicalize(base).map_err(save_error)?;
        let actual_folder = fs::canonicalize(&folder).map_err(save_error)?;
        if actual_folder.parent() != Some(actual_base.as_path()) {
            return Err("The issue's download folder points outside Downloads.".into());
        }

        let mut saved = Vec::new();
        let mut failed = Vec::new();
        for attachment in attachments {
            let original = attachment["filename"].as_str().unwrap_or("Attachment");
            let result = (|| {
                let id = string(attachment, "id")?;
                let scratch = self.stream_attachment(id, &actual_folder)?;
                let name = safe_filename(original, id);
                place_without_overwriting(&scratch.0, &actual_folder, &name).map_err(save_error)
            })();
            match result {
                Ok(name) => saved.push(name),
                Err(error) => failed.push(json!({"name": original, "error": error})),
            }
        }
        Ok(json!({"path": folder, "saved": saved, "failed": failed}))
    }

    fn stream_attachment(&self, id: &str, directory: &Path) -> Result<PartialFile> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let response = self.attachment(id, false, false)?;
        if !response.status().is_success() {
            return Err(api_error(response));
        }
        let mark = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = directory.join(format!(
            ".jiralight-{}-{mark}-{sequence}.partial",
            std::process::id()
        ));
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)
            .map_err(save_error)?;
        let scratch = PartialFile(path);
        let mut body = response.into_body();
        let result = io::copy(&mut body.as_reader(), &mut file).and_then(|_| file.flush());
        drop(file);
        result.map_err(save_error)?;
        Ok(scratch)
    }
}

/// Data kept beside an attachment's opened file. The names start with a dot, which
/// `safe_filename` never produces, so they cannot collide with an attachment's name.
#[derive(Clone, Copy)]
pub(crate) enum CachedItem {
    Preview,
    MediaId,
}

impl CachedItem {
    fn file(self) -> &'static str {
        match self {
            CachedItem::Preview => ".preview",
            CachedItem::MediaId => ".media-id",
        }
    }
}

/// The attachment ID in a request. Jira uses digits only, which also keeps the ID safe
/// to use as a folder name.
pub(crate) fn attachment_id(data: &Value) -> Result<&str> {
    let id = string(data, "id")?;
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return Err("Invalid Jira attachment ID.".into());
    }
    Ok(id)
}

/// Time since a file was saved, or None if it is missing.
fn age(path: &Path) -> Option<Duration> {
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    Some(modified.elapsed().unwrap_or_default())
}

/// Deletes cached files older than a day, including unfinished downloads, and
/// the attachment folders they leave empty.
fn remove_expired(cache: &Path) {
    let Ok(folders) = fs::read_dir(cache) else {
        return;
    };
    for folder in folders.flatten().map(|entry| entry.path()) {
        for file in fs::read_dir(&folder).into_iter().flatten().flatten() {
            if age(&file.path()).is_some_and(|age| age >= KEEP_OPENED_FILES) {
                let _ = fs::remove_file(file.path());
            }
        }
        // Fails while the folder still holds a recent file.
        let _ = fs::remove_dir(&folder);
    }
}

struct PartialFile(PathBuf);

impl Drop for PartialFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn save_error(error: io::Error) -> String {
    format!("Could not save attachment. {error}")
}

fn safe_filename(name: &str, id: &str) -> String {
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let safe = safe.trim_matches([' ', '.']);
    if safe.is_empty() {
        return format!("attachment-{id}");
    }
    let stem = safe
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    let reserved = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|suffix| {
            matches!(
                suffix,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        });
    let (stem, ext) = filename_parts(safe);
    let stem = truncate_utf8(stem, 165);
    let ext = truncate_utf8(ext, 48);
    format!("{}{stem}{ext}", if reserved { "_" } else { "" })
}

fn truncate_utf8(text: &str, max_bytes: usize) -> &str {
    &text[..text.floor_char_boundary(max_bytes)]
}

fn filename_parts(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(index) if index > 0 => name.split_at(index),
        _ => (name, ""),
    }
}

fn place_without_overwriting(scratch: &Path, folder: &Path, name: &str) -> io::Result<String> {
    let (stem, extension) = filename_parts(name);
    for counter in 1..=10_000 {
        let name = if counter == 1 {
            name.to_owned()
        } else {
            format!("{stem} ({counter}){extension}")
        };
        let path = folder.join(&name);
        match fs::hard_link(scratch, &path) {
            Ok(()) => return Ok(name),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            // Some Downloads folders are on a filesystem without hard links.
            Err(_) => {
                let mut file = match OpenOptions::new().create_new(true).write(true).open(&path) {
                    Ok(file) => file,
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(error) => return Err(error),
                };
                let result = File::open(scratch)
                    .and_then(|mut source| io::copy(&mut source, &mut file))
                    .and_then(|_| file.flush());
                drop(file);
                if let Err(error) = result {
                    let _ = fs::remove_file(&path);
                    return Err(error);
                }
                return Ok(name);
            }
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "Too many attachments share this filename.",
    ))
}

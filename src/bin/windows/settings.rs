use jiralight::{site_host, Client};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use windows_sys::Win32::Security::Credentials::*;

use super::wide;

#[derive(Default)]
pub(super) struct Settings {
    pub site: String,
    pub email: String,
    pub board: String,
    pub cloud_id: String,
}

#[derive(Clone, Default)]
pub(super) struct SprintFilters {
    pub sprint: Option<u64>,
    pub assignee: Option<String>,
    pub assignee_name: Option<String>,
}

// Both files keep the JSON keys of earlier versions.
impl SprintFilters {
    fn from_json(data: &Value) -> Self {
        let text = |key: &str| data[key].as_str().map(str::to_owned);
        Self {
            sprint: data["sprint"].as_u64(),
            assignee: text("assignee"),
            assignee_name: text("assignee_name"),
        }
    }

    fn to_json(&self) -> Value {
        json!({"sprint": self.sprint, "assignee": self.assignee, "assignee_name": self.assignee_name})
    }
}

impl Settings {
    pub fn load() -> Self {
        let data: Value = Self::path()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let text = |key: &str| data[key].as_str().unwrap_or_default().to_owned();
        Self {
            site: text("site"),
            email: text("email"),
            board: text("board"),
            cloud_id: text("cloud_id"),
        }
    }

    fn path() -> Option<PathBuf> {
        Some(
            PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
                .join("JiraLight")
                .join("settings.json"),
        )
    }

    fn account(&self) -> String {
        let site = site_host(&self.site).unwrap_or_else(|| self.site.to_lowercase());
        format!(
            "JiraLight/{site}/{}/{}",
            self.email.to_lowercase(),
            self.cloud_id.to_lowercase()
        )
    }

    fn filter_key(&self) -> String {
        format!(
            "{}/{}",
            self.account(),
            self.board.parse::<u64>().unwrap_or_default()
        )
    }

    fn filter_path() -> Option<PathBuf> {
        Self::path().map(|path| path.with_file_name("filters.json"))
    }

    fn read_filters(path: &Path) -> BTreeMap<String, SprintFilters> {
        let data: Option<Map<String, Value>> = std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok());
        data.into_iter()
            .flatten()
            .map(|(key, value)| (key, SprintFilters::from_json(&value)))
            .collect()
    }

    pub fn filters(&self) -> SprintFilters {
        Self::filter_path()
            .and_then(|path| Self::read_filters(&path).remove(&self.filter_key()))
            .unwrap_or_default()
    }

    pub fn save_filters(&self, filters: &SprintFilters) -> Result<(), String> {
        let path = Self::filter_path().ok_or("Could not locate the Windows app data directory.")?;
        let mut saved = Self::read_filters(&path);
        saved.insert(self.filter_key(), filters.clone());
        let next = path.with_extension(format!("{}.tmp", std::process::id()));
        let saved: Map<_, _> = saved
            .into_iter()
            .map(|(key, f)| (key, f.to_json()))
            .collect();
        let bytes = Value::Object(saved).to_string();
        if let Err(error) = std::fs::write(&next, bytes).and_then(|_| std::fs::rename(&next, path))
        {
            let _ = std::fs::remove_file(next);
            return Err(format!("Could not save your sprint filters. {error}"));
        }
        Ok(())
    }

    pub fn token(&self) -> Option<String> {
        let target = wide(&self.account());
        let mut item = null_mut();
        unsafe {
            if CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut item) == 0 {
                return None;
            }
            let token = if (*item).CredentialBlob.is_null() || (*item).CredentialBlobSize == 0 {
                None
            } else {
                let bytes = std::slice::from_raw_parts(
                    (*item).CredentialBlob,
                    (*item).CredentialBlobSize as usize,
                );
                std::str::from_utf8(bytes).ok().map(str::to_owned)
            };
            CredFree(item.cast());
            token
        }
    }

    pub fn client(&self, token: &str) -> Result<Client, String> {
        let board = self
            .board
            .parse::<u64>()
            .map_err(|_| "Enter a numeric Jira board ID.")?;
        Client::from_json(
            &json!({"site": self.site, "email": self.email, "token": token,
            "board": board, "cloud_id": self.cloud_id})
            .to_string(),
        )
    }

    pub fn save(&self, token: &str) -> Result<(), String> {
        let path = Self::path().ok_or("Could not locate the Windows app data directory.")?;
        let target = wide(&self.account());
        let email = wide(&self.email);
        let item = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: target.as_ptr().cast_mut(),
            UserName: email.as_ptr().cast_mut(),
            CredentialBlob: token.as_ptr().cast_mut(),
            CredentialBlobSize: token
                .len()
                .try_into()
                .map_err(|_| "The Jira API token is too large.")?,
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            ..Default::default()
        };
        if unsafe { CredWriteW(&item, 0) } == 0 {
            return Err(format!(
                "Could not save your API token in Credential Manager. {}",
                std::io::Error::last_os_error()
            ));
        }
        std::fs::create_dir_all(
            path.parent()
                .ok_or("Could not locate the settings folder.")?,
        )
        .map_err(|error| error.to_string())?;
        let saved = json!({"site": self.site, "email": self.email,
                           "board": self.board, "cloud_id": self.cloud_id});
        std::fs::write(path, saved.to_string()).map_err(|error| error.to_string())
    }
}

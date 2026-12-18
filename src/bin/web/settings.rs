use jiralight::{site_host, Client};
use serde_json::{json, Value};
use std::path::PathBuf;

#[derive(Default)]
pub(super) struct Settings {
    site: String,
    email: String,
    board: String,
    cloud_id: String,
}

impl Settings {
    pub fn from_json(data: &Value) -> Self {
        let field = |key: &str| data[key].as_str().unwrap_or_default().trim().to_owned();
        Self {
            site: field("site"),
            email: field("email"),
            board: field("board"),
            cloud_id: field("cloud_id"),
        }
    }

    pub fn load() -> Self {
        path()
            .ok()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .map(|data| Self::from_json(&data))
            .unwrap_or_default()
    }

    pub fn public(&self) -> Value {
        json!({"site": self.site, "email": self.email, "board": self.board, "cloud_id": self.cloud_id})
    }

    fn account(&self) -> String {
        let site = site_host(&self.site).unwrap_or_else(|| self.site.to_lowercase());
        format!(
            "{site}/{}/{}",
            self.email.to_lowercase(),
            self.cloud_id.to_lowercase()
        )
    }

    pub fn scope(&self) -> String {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hash = DefaultHasher::new();
        self.account().hash(&mut hash);
        format!("{:016x}", hash.finish())
    }

    pub fn client(&self, token: &str, rovo: Option<&str>) -> Result<Client, String> {
        let mut config = self.public();
        config["board"] = json!(self
            .board
            .parse::<u64>()
            .map_err(|_| "Enter a numeric Jira board ID.")?);
        config["token"] = json!(token);
        config["rovo_token"] = json!(rovo);
        let client = Client::from_json(&config.to_string())?;
        // One file per site, next to the settings file.
        let site: String = self
            .site
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-')
            .collect();
        if let Ok(path) = path() {
            client.set_inbox_file(path.with_file_name(format!("notifications-{site}.json")));
        }
        Ok(client)
    }

    pub fn token(&self) -> Option<String> {
        if self.site.is_empty() || self.email.is_empty() {
            return None;
        }
        credentials::read(&self.account())
    }

    /// The separate token for Rovo search, if the user set it up.
    pub fn rovo_token(&self) -> Option<String> {
        if self.site.is_empty() || self.email.is_empty() {
            return None;
        }
        credentials::read(&format!("{}/rovo", self.account()))
    }

    pub fn save_rovo(&self, token: &str) -> Result<(), String> {
        credentials::write(&format!("{}/rovo", self.account()), &self.email, token)
    }

    pub fn save(&self, token: &str) -> Result<(), String> {
        let path = path()?;
        let directory = path
            .parent()
            .ok_or("Could not locate JiraLight's settings directory.")?;
        std::fs::create_dir_all(directory).map_err(|error| error.to_string())?;
        credentials::write(&self.account(), &self.email, token)?;
        let temporary = path.with_extension("tmp");
        std::fs::write(&temporary, self.public().to_string())
            .and_then(|_| std::fs::rename(temporary, path))
            .map_err(|error| format!("Could not save your settings. {error}"))
    }
}

fn path() -> Result<PathBuf, String> {
    let directory = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Application Support"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
    }
    .ok_or("Could not locate JiraLight's settings directory.")?;
    Ok(directory.join("JiraLight/settings.json"))
}

#[cfg(windows)]
mod credentials {
    use std::ptr::null_mut;
    use windows_sys::Win32::Security::Credentials::*;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    pub(super) fn read(account: &str) -> Option<String> {
        let target = wide(&format!("JiraLight/{account}"));
        let mut item = null_mut();
        unsafe {
            if CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut item) == 0 {
                return None;
            }
            let credential = &*item;
            let token = (!credential.CredentialBlob.is_null()
                && credential.CredentialBlobSize != 0)
                .then(|| {
                    std::slice::from_raw_parts(
                        credential.CredentialBlob,
                        credential.CredentialBlobSize as usize,
                    )
                })
                .and_then(|bytes| std::str::from_utf8(bytes).ok())
                .map(str::to_owned);
            CredFree(item.cast());
            token
        }
    }

    pub(super) fn write(account: &str, email: &str, token: &str) -> Result<(), String> {
        let target = wide(&format!("JiraLight/{account}"));
        let user = wide(email);
        let item = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: target.as_ptr().cast_mut(),
            UserName: user.as_ptr().cast_mut(),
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
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod credentials {
    use security_framework::passwords::{get_generic_password, set_generic_password};

    pub(super) fn read(account: &str) -> Option<String> {
        String::from_utf8(get_generic_password("JiraLight", account).ok()?).ok()
    }

    pub(super) fn write(account: &str, _email: &str, token: &str) -> Result<(), String> {
        set_generic_password("JiraLight", account, token.as_bytes())
            .map_err(|error| format!("Could not save your API token in Keychain. {error}"))
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod credentials {
    pub(super) fn read(_account: &str) -> Option<String> {
        None
    }

    pub(super) fn write(_account: &str, _email: &str, _token: &str) -> Result<(), String> {
        Err("JiraLight's credential store requires Windows or macOS.".into())
    }
}

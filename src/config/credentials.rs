use std::{collections::BTreeMap, env, fs, fs::OpenOptions, path::Path};

use anyhow::{Context, Result};
use fs2::FileExt;

use super::Config;

fn read_keys(home: &Path) -> Result<BTreeMap<String, String>> {
    let path = home.join("credentials.json");
    match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::anyhow!("Cannot read credentials.json")),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(err) => Err(err).context("Cannot read credentials.json"),
    }
}

impl Config {
    fn credential_id(&self) -> String {
        format!(
            "{}|{}",
            self.base_url.trim_end_matches('/'),
            self.api_key_env
        )
    }

    pub fn api_key(&self) -> Result<String> {
        if let Some(home) = &self.credentials_home
            && let Some(key) = read_keys(home)?.get(&self.credential_id())
            && !key.trim().is_empty()
        {
            return Ok(key.trim().into());
        }
        Ok(env::var(&self.api_key_env)
            .unwrap_or_default()
            .trim()
            .into())
    }

    pub fn save_api_key(&self, home: &Path, key: &str) -> Result<()> {
        crate::session::private_dir(home)?;
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let lock = options.open(home.join(".credentials.lock"))?;
        FileExt::lock_exclusive(&lock)?;
        let mut keys = read_keys(home)?;
        if key.trim().is_empty() {
            keys.remove(&self.credential_id());
        } else {
            keys.insert(self.credential_id(), key.trim().into());
        }
        crate::session::atomic_write(&home.join("credentials.json"), &serde_json::to_vec(&keys)?)
    }
}

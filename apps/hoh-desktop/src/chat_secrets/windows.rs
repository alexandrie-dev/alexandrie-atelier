//! Secret files require an owner-only directory and file access checks.

use hoh_protocol::SecretString;
use std::path::{Path, PathBuf};

pub struct ChatSecrets {
    directory: PathBuf,
}

impl ChatSecrets {
    pub fn new(directory: PathBuf) -> Self {
        Self { directory }
    }

    pub(crate) fn directory(&self) -> &Path {
        &self.directory
    }

    pub fn store(&self, _: &SecretString) -> Result<String, String> {
        Err("Temporary secret files are unavailable on Windows.".into())
    }

    pub fn store_for_turn(&self, _: &str, secret: &SecretString) -> Result<String, String> {
        self.store(secret)
    }

    pub fn clean_expired(&self) {}
    pub fn discard(&self, _: &Path) {}
    pub fn close_session(&self, _: &str) {}
    pub fn close_turns(&self) {}
    pub fn close(&self) {}
}

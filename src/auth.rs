use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, OptionalExtension};

use crate::registry::{private_file, Registry};

const CODE_SECONDS: i64 = 120;
pub const SESSION_SECONDS: i64 = 8 * 60 * 60;

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

pub(crate) fn random_hex() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("operating system randomness is unavailable");
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn credential_path(state_dir: &Path) -> PathBuf {
    state_dir.join("credential")
}

/// Creates the local credential if it does not exist yet.
pub fn ensure_credential(state_dir: &Path) -> io::Result<()> {
    match private_file(&credential_path(state_dir)) {
        Ok(mut file) => file.write_all(random_hex().as_bytes()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

/// Replaces the credential and deletes every browser token.
pub fn reset_credential(registry: &Registry) -> io::Result<()> {
    let path = credential_path(registry.state_dir());
    let temp = path.with_extension("tmp");
    let _ = fs::remove_file(&temp);
    let mut file = private_file(&temp)?;
    file.write_all(random_hex().as_bytes())?;
    file.sync_all()?;
    drop(file);
    fs::rename(&temp, &path)?;
    registry.revoke_browser_tokens().map_err(io::Error::other)
}

/// The credential on disk, for the local CLI and MCP adapter that talk to the service.
pub fn read_credential(state_dir: &Path) -> io::Result<String> {
    Ok(fs::read_to_string(credential_path(state_dir))?
        .trim()
        .to_string())
}

/// Compares the presented bearer with the credential read from disk now.
pub fn bearer_matches(state_dir: &Path, presented: &str) -> bool {
    match fs::read_to_string(credential_path(state_dir)) {
        Ok(expected) => {
            let expected = expected.trim();
            !expected.is_empty() && constant_time_eq(expected.as_bytes(), presented.as_bytes())
        }
        Err(_) => false,
    }
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}

impl Registry {
    /// Issues a single-use login code valid for two minutes.
    pub fn issue_login_code(&self) -> rusqlite::Result<String> {
        let code = random_hex();
        self.insert_browser_token(&code, "code", now() + CODE_SECONDS)?;
        Ok(code)
    }

    /// Consumes a login code and returns a new session token, or None if the code is unknown, used or expired.
    pub fn redeem_login_code(&self, code: &str) -> rusqlite::Result<Option<String>> {
        let consumed: Option<String> = {
            let conn = self.conn();
            conn.query_row(
                "DELETE FROM browser_token \
                 WHERE token = ?1 AND kind = 'code' AND expires_at > ?2 RETURNING token",
                params![code, now()],
                |row| row.get(0),
            )
            .optional()?
        };
        if consumed.is_none() {
            return Ok(None);
        }
        let session = random_hex();
        self.insert_browser_token(&session, "session", now() + SESSION_SECONDS)?;
        Ok(Some(session))
    }

    pub fn session_is_valid(&self, token: &str) -> rusqlite::Result<bool> {
        let conn = self.conn();
        conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM browser_token \
             WHERE token = ?1 AND kind = 'session' AND expires_at > ?2)",
            params![token, now()],
            |row| row.get(0),
        )
    }

    fn insert_browser_token(
        &self,
        token: &str,
        kind: &str,
        expires_at: i64,
    ) -> rusqlite::Result<()> {
        let conn = self.conn();
        conn.execute(
            "DELETE FROM browser_token WHERE expires_at <= ?1",
            params![now()],
        )?;
        conn.execute(
            "INSERT INTO browser_token (token, kind, expires_at) VALUES (?1, ?2, ?3)",
            params![token, kind, expires_at],
        )?;
        Ok(())
    }

    fn revoke_browser_tokens(&self) -> rusqlite::Result<()> {
        let conn = self.conn();
        conn.execute("DELETE FROM browser_token", [])?;
        Ok(())
    }
}

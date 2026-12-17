//! Sent mail waiting out the undo delay, on disk next to the cache. A message is written here
//! before the delay starts and removed once the server took it, so a crash, a kill or a power
//! cut during the wait loses nothing. Nothing in here is ever sent on its own: the next start
//! opens it again in the composer.
//!
//! Every running brief holds a lock file and stamps its messages with its id, so a second
//! window (Windows has no single instance) leaves the messages of a living one alone.

use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::path::PathBuf;
use std::sync::OnceLock;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// In the undo delay.
    Waiting,
    /// Handed to the SMTP server; it may or may not have it.
    Sending,
    /// Not sent and set aside (send undone or failed while another message was open).
    Kept,
}

/// What the composer needs back; attachments and inline images come from the `.eml`.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Entry {
    pub id: String,
    /// The brief that wrote it.
    pub owner: String,
    pub state: State,
    /// Account name and address, the address finds it after a rename.
    pub acct: String,
    pub email: String,
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    pub body: String,
    pub html: Option<String>,
    pub in_reply_to: String,
    pub references: String,
}

pub fn dir() -> PathBuf {
    crate::store::path().parent().map(|d| d.join("outbox")).unwrap_or_else(|| PathBuf::from("outbox"))
}

/// This process's id and its lock, held until it exits.
fn me() -> &'static str {
    static ME: OnceLock<(String, Option<File>)> = OnceLock::new();
    &ME.get_or_init(|| {
        let id = random_id();
        let _ = fs::create_dir_all(dir());
        let lock = File::create(dir().join(format!("{id}.lock"))).ok().filter(|f| f.try_lock().is_ok());
        (id, lock)
    })
    .0
}

pub fn random_id() -> String {
    use ring::rand::SecureRandom as _;
    let mut b = [0u8; 8];
    let _ = ring::rand::SystemRandom::new().fill(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Whether the brief that owns `owner` is gone (its lock can be taken).
fn dead(owner: &str) -> bool {
    if owner == me() {
        return false;
    }
    let path = dir().join(format!("{owner}.lock"));
    match File::options().write(true).open(&path) {
        Ok(f) => f.try_lock().is_ok(),
        Err(_) => true,
    }
}

fn json_path(id: &str) -> PathBuf {
    dir().join(format!("{id}.json"))
}

fn eml_path(id: &str) -> PathBuf {
    dir().join(format!("{id}.eml"))
}

/// Writes through a temp file, so a crash leaves the old or the new version, never half.
fn write_atomic(path: &PathBuf, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    crate::platform::write_private(&tmp, bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;
    fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Saves a message: the `.eml` first, then the entry that points to it.
pub fn save(e: &mut Entry, raw: &[u8]) -> Result<(), String> {
    fs::create_dir_all(dir()).map_err(|err| err.to_string())?;
    e.owner = me().to_owned();
    write_atomic(&eml_path(&e.id), raw)?;
    write_atomic(&json_path(&e.id), serde_json::to_string(e).map_err(|err| err.to_string())?.as_bytes())
}

pub fn set_state(id: &str, state: State) {
    let path = json_path(id);
    let Some(mut e) = fs::read(&path).ok().and_then(|b| serde_json::from_slice::<Entry>(&b).ok()) else { return };
    e.state = state;
    if let Ok(json) = serde_json::to_string(&e)
        && let Err(err) = write_atomic(&path, json.as_bytes())
    {
        crate::log::warn(&format!("outbox: {err}"));
    }
}

pub fn remove(id: &str) {
    let _ = fs::remove_file(json_path(id));
    let _ = fs::remove_file(eml_path(id));
}

/// Messages a brief that is no longer running left behind, oldest first, now owned by this one.
pub fn orphans() -> Vec<(Entry, Vec<u8>)> {
    let Ok(rd) = fs::read_dir(dir()) else { return Vec::new() };
    let mut out = Vec::new();
    let mut locks = Vec::new();
    for f in rd.flatten() {
        let p = f.path();
        match p.extension().and_then(|x| x.to_str()) {
            Some("json") => {}
            Some("lock") => {
                locks.push(p);
                continue;
            }
            _ => continue,
        }
        let Some(mut e) = fs::read(&p).ok().and_then(|b| serde_json::from_slice::<Entry>(&b).ok()) else { continue };
        if !dead(&e.owner) {
            continue;
        }
        let Ok(raw) = fs::read(eml_path(&e.id)) else { continue };
        let when = f.metadata().and_then(|m| m.modified()).ok();
        // taken over: only the owner changes, the state keeps what happened to it
        if save(&mut e, &raw).is_ok() {
            out.push((when, e, raw));
        }
    }
    // lock files of briefs that are gone
    for l in locks {
        let owner = l.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_owned();
        if dead(&owner) {
            let _ = fs::remove_file(&l);
        }
    }
    out.sort_by_key(|(w, ..)| *w);
    out.into_iter().map(|(_, e, raw)| (e, raw)).collect()
}

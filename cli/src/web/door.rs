//! Who gets in (design D4 of `add-web-chat`): the link that works once, and
//! the two secrets of each session. Only their digests are kept, and
//! compared: how long that takes tells nothing of a secret.

use super::lock;
use crate::keys;
use sha2::{Digest as _, Sha256};
use std::sync::Mutex;

type Digest = [u8; 32];

/// Most sessions at once.
pub const MAX_SESSIONS: usize = 64;

/// What a browser that got in shows with each request.
#[derive(Debug)]
pub struct Keys {
    pub cookie: String,
    pub token: String,
}

#[derive(Default)]
pub struct Door {
    /// The secret of the last link, until it is used.
    link: Mutex<Option<Digest>>,
    /// The cookie and the token of each session.
    sessions: Mutex<Vec<(Digest, Digest)>>,
}

/// 128 random bits.
fn secret() -> Result<String, String> {
    Ok(format!("{:032x}", u128::from_ne_bytes(keys::random()?)))
}

fn digest(secret: &str) -> Digest {
    Sha256::digest(secret.as_bytes()).into()
}

impl Door {
    /// The secret of a new link; the one before works no more.
    pub fn link(&self) -> Result<String, String> {
        let secret = secret()?;
        *lock(&self.link) = Some(digest(&secret));
        Ok(secret)
    }

    /// A new session for who has the link's `secret`, which is used up;
    /// `None` for another secret, an error if there is no place.
    pub fn enter(&self, secret: &str) -> Result<Option<Keys>, ()> {
        let mut link = lock(&self.link);
        if *link != Some(digest(secret)) {
            return Ok(None);
        }
        let mut sessions = lock(&self.sessions);
        if sessions.len() == MAX_SESSIONS {
            return Err(());
        }
        let new = || self::secret().map_err(|_| ());
        let keys = Keys {
            cookie: new()?,
            token: new()?,
        };
        sessions.push((digest(&keys.cookie), digest(&keys.token)));
        *link = None;
        Ok(Some(keys))
    }

    /// Whether a request with this `Cookie` header and this token is of a
    /// session: both of the same one. Another server of this address may
    /// have set a cookie `name` too, so each of them counts.
    pub fn knows(&self, name: &str, cookies: &str, token: &str) -> bool {
        let token = digest(token);
        let sessions = lock(&self.sessions);
        cookies
            .split(';')
            .filter_map(|c| c.trim().strip_prefix(name)?.strip_prefix('='))
            .any(|cookie| sessions.contains(&(digest(cookie), token)))
    }
}

//! Who gets in (design D4 of `add-web-chat`): the link that works once, and
//! the two secrets of each session. Only their digests are kept, and
//! compared: how long that takes tells nothing of a secret.

use super::lock;
use crate::keys;
use sha2::{Digest as _, Sha256};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub type Digest = [u8; 32];

/// Most sessions at once: one more ends the one that has had no request open
/// for longest.
pub const MAX_SESSIONS: usize = 64;
/// How long a session lasts with no request open. An open page has one, its
/// stream of events.
pub const UNUSED: Duration = Duration::from_secs(12 * 60 * 60);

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
    sessions: Mutex<Vec<Session>>,
}

struct Session {
    /// The name of this server its browser knows.
    host: String,
    cookie: Digest,
    token: Digest,
    /// It began with a link, on this computer.
    here: bool,
    /// Its requests open, and when there last was one.
    open: usize,
    last: Instant,
}

impl Session {
    fn lasts(&self, now: Instant) -> bool {
        self.open > 0 || now.saturating_duration_since(self.last) < UNUSED
    }
}

/// A request of a session, which does not end while there is one.
pub struct Visit<'a> {
    door: &'a Door,
    /// The digest of its session's cookie, which tells sessions apart.
    pub cookie: Digest,
    /// Whether its session began on this computer: only those administer.
    pub here: bool,
}

impl Drop for Visit<'_> {
    fn drop(&mut self) {
        let mut sessions = lock(&self.door.sessions);
        if let Some(session) = sessions.iter_mut().find(|s| s.cookie == self.cookie) {
            session.open -= 1;
            session.last = Instant::now();
        }
    }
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

    /// A new session, by the name `host`, for who has the link's `secret`,
    /// which is used up; `None` for another secret, an error if there is no
    /// place. Whether it is `here`, on this computer, is written down now: no
    /// request says it later.
    pub fn enter(
        &self,
        host: &str,
        secret: &str,
        here: bool,
        now: Instant,
    ) -> Result<Option<Keys>, ()> {
        let mut link = lock(&self.link);
        if *link != Some(digest(secret)) {
            return Ok(None);
        }
        let mut sessions = lock(&self.sessions);
        sessions.retain(|s| s.lasts(now));
        if sessions.len() == MAX_SESSIONS {
            let unused = sessions.iter().enumerate().filter(|(_, s)| s.open == 0);
            let oldest = unused.min_by_key(|(_, s)| s.last).ok_or(())?.0;
            sessions.remove(oldest);
        }
        let new = || self::secret().map_err(|_| ());
        let keys = Keys {
            cookie: new()?,
            token: new()?,
        };
        sessions.push(Session {
            host: host.into(),
            cookie: digest(&keys.cookie),
            token: digest(&keys.token),
            here,
            open: 0,
            last: now,
        });
        *link = None;
        Ok(Some(keys))
    }

    /// The visit of a request to `host` with this `Cookie` header and this
    /// token, if they are of a session: both of the same one, by that name.
    /// Another server of this address may have set a cookie `name` too, so
    /// each of them counts.
    pub fn visit(
        &self,
        host: &str,
        name: &str,
        cookies: &str,
        token: &str,
        now: Instant,
    ) -> Option<Visit<'_>> {
        let token = digest(token);
        let mut sessions = lock(&self.sessions);
        let (cookie, here) = cookies
            .split(';')
            .filter_map(|c| c.trim().strip_prefix(name)?.strip_prefix('='))
            .map(digest)
            .find_map(|cookie| {
                let of =
                    |s: &&mut Session| s.host == host && (s.cookie, s.token) == (cookie, token);
                let session = sessions.iter_mut().find(of).filter(|s| s.lasts(now))?;
                session.open += 1;
                Some((cookie, session.here))
            })?;
        Some(Visit {
            door: self,
            cookie,
            here,
        })
    }
}

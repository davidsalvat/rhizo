//! Who gets in (design D4 of `add-web-chat`): the link that works once, and
//! the two secrets of each session. Only their digests are kept, and
//! compared: how long that takes tells nothing of a secret.

use super::lock;
use crate::{keys, module};
use sha2::{Digest as _, Sha256};
use std::net::Ipv4Addr;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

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

/// Who came in from the local network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Guest {
    /// What they typed as their name: nobody checked it.
    pub name: String,
    pub address: Ipv4Addr,
}

struct Session {
    /// The name of this server its browser knows.
    host: String,
    cookie: Digest,
    token: Digest,
    /// Who it is of, if it did not begin with a link, on this computer.
    guest: Option<Guest>,
    since: SystemTime,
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
    /// The name of its messages, if it has one.
    pub name: Option<String>,
}

/// A session, for the list of them.
#[derive(Debug, PartialEq, Eq)]
pub struct Row {
    /// What ends it: part of the digest of its cookie, which opens nothing.
    pub id: String,
    pub guest: Option<Guest>,
    pub since: SystemTime,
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
    /// place.
    pub fn enter(&self, host: &str, secret: &str, now: Instant) -> Result<Option<Keys>, ()> {
        let mut link = lock(&self.link);
        if *link != Some(digest(secret)) {
            return Ok(None);
        }
        let keys = self.begin(host, None, now)?;
        *link = None;
        Ok(Some(keys))
    }

    /// A new session, by the name `host`, of `guest`, who gave the password,
    /// or on this computer if there is none; an error if there is no place.
    /// Which of them it is is written down now: no request says it later.
    pub fn begin(&self, host: &str, guest: Option<Guest>, now: Instant) -> Result<Keys, ()> {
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
            guest,
            since: SystemTime::now(),
            open: 0,
            last: now,
        });
        Ok(keys)
    }

    /// The sessions there are, the first to come in first.
    pub fn list(&self, now: Instant) -> Vec<Row> {
        let mut sessions = lock(&self.sessions);
        sessions.retain(|s| s.lasts(now));
        let row = |s: &Session| Row {
            id: id(&s.cookie),
            guest: s.guest.clone(),
            since: s.since,
        };
        sessions.iter().map(row).collect()
    }

    /// Ends the session that [`list`](Self::list) has as `id`, whatever it has
    /// open, and says whose it was; `None` if there is none, or it is here
    /// and who asks is not: the owner would be left out.
    pub fn end(&self, id: &str, by_here: bool) -> Option<Option<Guest>> {
        let mut sessions = lock(&self.sessions);
        let of = sessions.iter().position(|s| self::id(&s.cookie) == id)?;
        let may = by_here || sessions[of].guest.is_some();
        may.then(|| sessions.remove(of).guest)
    }

    /// Whether the session with this `cookie` has not ended: a stream of it
    /// goes on only while it has not.
    pub fn has(&self, cookie: &Digest) -> bool {
        lock(&self.sessions).iter().any(|s| s.cookie == *cookie)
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
        let (cookie, guest) = cookies
            .split(';')
            .filter_map(|c| c.trim().strip_prefix(name)?.strip_prefix('='))
            .map(digest)
            .find_map(|cookie| {
                let of =
                    |s: &&mut Session| s.host == host && (s.cookie, s.token) == (cookie, token);
                let session = sessions.iter_mut().find(of).filter(|s| s.lasts(now))?;
                session.open += 1;
                Some((cookie, session.guest.clone()))
            })?;
        Some(Visit {
            door: self,
            cookie,
            here: guest.is_none(),
            name: guest.map(|g| g.name),
        })
    }
}

/// What the list has a session as.
pub fn id(cookie: &Digest) -> String {
    module::hex(&cookie[..8])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Spec `web-chat`, "A session ended": its keys open nothing more, what it
    /// has open is told so, and the others go on.
    #[test]
    fn a_session_is_ended_from_the_list() {
        let (door, now) = (Door::default(), Instant::now());
        let guest = |name: &str| Guest {
            name: name.into(),
            address: Ipv4Addr::new(192, 168, 1, 9),
        };
        let link = door.link().unwrap();
        let own = door.enter("h", &link, now).unwrap().unwrap();
        let ana = door.begin("h", Some(guest("Ana")), now).unwrap();
        let visit = |keys: &Keys| {
            let cookie = format!("c={}", keys.cookie);
            door.visit("h", "c", &cookie, &keys.token, now)
        };
        let (here, there) = (visit(&own).unwrap(), visit(&ana).unwrap());
        assert_eq!((here.here, &here.name), (true, &None));
        assert_eq!((there.here, there.name.as_deref()), (false, Some("Ana")));

        let list = door.list(now);
        let guests: Vec<_> = list.iter().map(|row| row.guest.clone()).collect();
        assert_eq!(guests, [None, Some(guest("Ana"))]);
        assert_eq!(door.end("", true), None);
        // A guest does not end the owner's.
        assert_eq!(door.end(&list[0].id, false), None);
        assert_eq!(door.end(&list[1].id, false), Some(Some(guest("Ana"))));
        assert_eq!(door.end(&list[1].id, true), None);
        assert!(visit(&ana).is_none());
        assert!(!door.has(&there.cookie));
        assert!(door.has(&here.cookie));
        drop(there);
        assert!(visit(&own).is_some());
        assert_eq!(door.list(now).len(), 1);
        assert_eq!(door.end(&list[0].id, true), Some(None));
        assert!(!door.has(&here.cookie));
    }
}

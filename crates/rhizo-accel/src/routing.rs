//! Cache-aware routing of sessions on hosted models (design D8): every
//! session of a fork family goes to the same provider and cache key, so
//! ten forks of a long prompt reuse one cached prefix instead of writing
//! ten. Cache breakpoints sit at the family's fork points, and the cache
//! lifetime follows the cell's state. Families never span domains, and a
//! route's cache key input names its domain, so two domains never share a
//! provider cache.
//!
//! The broker hashes [`Route::key_input`] with a secret of its own into
//! the provider's cache key; this crate holds no secret.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

/// Most cache breakpoints a request carries (Anthropic allows four).
pub const BREAKPOINTS_MAX: usize = 4;

/// Where a session's requests go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Route {
    /// Which of the operator's provider routes (provider, region, key).
    pub provider: u16,
    pub domain: u32,
    /// The fork family.
    pub family: u32,
}

impl Route {
    /// What the broker hashes with its secret into the provider's cache
    /// key: the domain, then the family.
    pub fn key_input(&self) -> [u8; 8] {
        let mut out = [0; 8];
        out[..4].copy_from_slice(&self.domain.to_le_bytes());
        out[4..].copy_from_slice(&self.family.to_le_bytes());
        out
    }
}

/// How long a provider should keep a session's cached prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lifetime {
    /// The provider's default.
    Short,
    /// The extended lifetime, which costs more to write.
    Long,
}

/// The lifetime for a cell that will be idle for `idle` seconds before
/// its next request (`None`: no request expected, as for a short-lived
/// fork that ends), when the provider keeps prefixes `short` seconds by
/// default and `long` at most: long only when the short one would expire
/// first and the long one would not.
pub fn lifetime(idle: Option<u64>, short: u64, long: u64) -> Lifetime {
    match idle {
        Some(idle) if idle >= short && idle < long => Lifetime::Long,
        _ => Lifetime::Short,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Family {
    domain: u32,
    provider: u16,
    members: u32,
    /// Fork points in tokens, oldest first.
    breakpoints: Vec<u32>,
}

/// The routes of the sessions of every domain. A refused operation
/// changes nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Routing {
    providers: u16,
    next: u32,
    /// (domain, session) to family.
    sessions: BTreeMap<(u32, u32), u32>,
    families: BTreeMap<u32, Family>,
}

impl Routing {
    /// Routing over `providers` provider routes (at least one).
    pub fn new(providers: u16) -> Self {
        Self {
            providers: providers.max(1),
            next: 0,
            sessions: BTreeMap::new(),
            families: BTreeMap::new(),
        }
    }

    fn route_of(&self, family: u32) -> Option<Route> {
        let f = self.families.get(&family)?;
        Some(Route {
            provider: f.provider,
            domain: f.domain,
            family,
        })
    }

    /// The route of a session of `domain`.
    pub fn route(&self, domain: u32, session: u32) -> Option<Route> {
        self.route_of(*self.sessions.get(&(domain, session))?)
    }

    /// The cache breakpoints of a session's family, in tokens, ascending.
    pub fn breakpoints(&self, domain: u32, session: u32) -> Vec<u32> {
        let mut out = self
            .sessions
            .get(&(domain, session))
            .and_then(|f| self.families.get(f))
            .map_or_else(Vec::new, |f| f.breakpoints.clone());
        out.sort_unstable();
        out
    }

    /// A new session in a family of its own, on the next provider route in
    /// turn; `None` if the session already has a route.
    pub fn open(&mut self, domain: u32, session: u32) -> Option<Route> {
        if self.sessions.contains_key(&(domain, session)) {
            return None;
        }
        let family = self.next;
        self.next = self.next.checked_add(1)?;
        let provider = (family % u32::from(self.providers)) as u16;
        self.families.insert(
            family,
            Family {
                domain,
                provider,
                members: 1,
                breakpoints: Vec::new(),
            },
        );
        self.sessions.insert((domain, session), family);
        self.route_of(family)
    }

    /// Session `to` of `domain`, forked from its session `from` when
    /// `from` held `at` tokens: it joins `from`'s family and route, and
    /// `at` becomes one of the family's breakpoints. `None` if `from` is
    /// not a session of `domain` or `to` already has a route.
    pub fn fork(&mut self, domain: u32, from: u32, to: u32, at: u32) -> Option<Route> {
        let family = *self.sessions.get(&(domain, from))?;
        if self.sessions.contains_key(&(domain, to)) {
            return None;
        }
        let f = self.families.get_mut(&family)?;
        f.members += 1;
        if !f.breakpoints.contains(&at) {
            if f.breakpoints.len() == BREAKPOINTS_MAX {
                f.breakpoints.remove(0);
            }
            f.breakpoints.push(at);
        }
        self.sessions.insert((domain, to), family);
        self.route_of(family)
    }

    /// Ends a session's route; its family goes with its last session.
    pub fn close(&mut self, domain: u32, session: u32) -> bool {
        let Some(family) = self.sessions.remove(&(domain, session)) else {
            return false;
        };
        if let Some(f) = self.families.get_mut(&family) {
            f.members -= 1;
            if f.members == 0 {
                self.families.remove(&family);
            }
        }
        true
    }
}

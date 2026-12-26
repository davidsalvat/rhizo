//! What the cells of a domain asked for that takes an identifier of the
//! kernel (change `bound-asked-identifiers`): one count for each family,
//! the domains that came out of one another.

use super::Tree;
use crate::{Error, reserve};

/// A domain asks for less than one part in this many of what is left.
const SHARE: u32 = 16;

/// The count of a family: identifiers taken for what its cells asked. It is
/// made at the family's first request or its second domain; until then its
/// count is 0 and its one domain gives it its identifier. It goes with its
/// last domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Family {
    id: u32,
    asked: u32,
    domains: u32,
}

/// The living count that asked for most ([`Tree::asked_most`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Asked {
    /// A root of it.
    pub root: u32,
    /// How many identifiers its cells asked for.
    pub most: u32,
    /// How many those of all living counts did.
    pub all: u64,
}

impl Tree {
    /// Whether cell `by` may ask for what takes an identifier, `left` of
    /// those cells may ask for being left: its family, whose count
    /// [`took`](Self::took) raises once one is taken, or [`Error::Budget`]
    /// if that is a sixteenth of them already.
    pub fn may_ask(&mut self, by: u32, left: u32) -> Result<u32, Error> {
        let domain = self.domain(by).ok_or(Error::NotFound)?;
        let family = self.family_of(domain);
        let at = self.family_at(family);
        let asked = at.map_or(0, |at| self.families[at].asked);
        if asked >= left / SHARE {
            return Err(Error::Budget);
        }
        if at.is_err() {
            self.family_room()?;
            self.count_of(family);
        }
        Ok(family)
    }

    /// Counts `ids` identifiers taken for what a cell of `family` asked.
    pub fn took(&mut self, family: u32, ids: u32) {
        if let Ok(at) = self.family_at(family) {
            self.families[at].asked += ids;
        }
    }

    /// The living count that asked for most; `None` if no cell asked.
    pub fn asked_most(&self) -> Option<Asked> {
        let some = self.families.iter().filter(|f| f.asked > 0);
        let most = some.max_by_key(|f| f.asked)?;
        let of = |id| self.family_of(id) == most.id;
        let root = self.iter().find(|n| n.is_root() && of(n.domain))?;
        Some(Asked {
            root: root.id,
            most: most.asked,
            all: self.families.iter().map(|f| u64::from(f.asked)).sum(),
        })
    }

    /// Room for one count more.
    pub(super) fn family_room(&mut self) -> Result<(), Error> {
        reserve(&mut self.families, 1)
    }

    /// The family of domain `domain`, which is open.
    pub(super) fn family_of(&self, domain: u32) -> u32 {
        let at = self.domain_at(domain).expect("an open domain");
        self.domains[at].family
    }

    fn family_at(&self, id: u32) -> Result<usize, usize> {
        self.families.binary_search_by_key(&id, |f| f.id)
    }

    /// Where the count of family `id` is, made if it has none (room
    /// reserved).
    fn count_of(&mut self, id: u32) -> usize {
        self.family_at(id).unwrap_or_else(|at| {
            let new = Family {
                id,
                asked: 0,
                domains: 1,
            };
            self.families.insert(at, new);
            at
        })
    }

    /// One domain more is on the count of family `id` (room reserved).
    pub(super) fn family_joined(&mut self, id: u32) {
        let at = self.count_of(id);
        self.families[at].domains += 1;
    }

    /// A domain on the count of family `id` closed.
    pub(super) fn family_left(&mut self, id: u32) {
        if let Ok(at) = self.family_at(id) {
            self.families[at].domains -= 1;
            if self.families[at].domains == 0 {
                self.families.remove(at);
            }
        }
    }

    /// Domain `domain`, which shares its count, was born as a parent ended:
    /// counted, though nothing could refuse it.
    pub(super) fn family_born(&mut self, domain: u32) {
        let at = self.count_of(self.family_of(domain));
        self.families[at].asked += 1;
    }

    /// Checks that the counts hold the domains there are.
    pub(super) fn check_families(&self) -> Result<(), &'static str> {
        if self.families.windows(2).any(|w| w[0].id >= w[1].id) {
            return Err("families out of order");
        }
        let on = |id: u32| self.domains.iter().filter(|d| d.family == id).count();
        let wrong = |f: &Family| f.domains == 0 || on(f.id) != f.domains as usize;
        if self.families.iter().any(wrong) {
            return Err("a family's domains miscounted");
        }
        let alone = |id: u32, family: u32| id == family && on(family) == 1;
        let lost = |f: u32, id: u32| self.family_at(f).is_err() && !alone(id, f);
        match self.domains.iter().any(|d| lost(d.family, d.id)) {
            true => Err("a shared count lost"),
            false => Ok(()),
        }
    }
}

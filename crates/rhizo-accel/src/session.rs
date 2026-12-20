//! The sessions opened under one accelerator handle (design D5): each
//! with rights no wider than the handle's, or than the session it was
//! forked from, and a budget carved from what the handle has left and
//! returned when it closes, so the sessions together never hold more than
//! the handle. Every operation checks before it changes anything: a
//! refused one leaves the table as it was.

use crate::{Budget, Rights};
use alloc::vec::Vec;

/// Most sessions open under one handle, whatever its budget says.
pub const SESSIONS_MAX: usize = 1024;

/// Why an operation was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Rights the handle or the forked session does not hold, or none.
    Rights,
    /// More than the handle has left (`EDQUOT` to the cell).
    OverBudget,
    /// No such session.
    NoSession,
    /// [`SESSIONS_MAX`] sessions are open.
    Full,
}

/// One open session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Session {
    /// The cell that holds it.
    pub holder: u32,
    pub rights: Rights,
    /// What it reserved of the handle's budget (one session included).
    pub budget: Budget,
    /// Device memory the broker last said it holds.
    pub mem: u64,
    /// The broker's number for it, once the broker opened it.
    pub broker: Option<u32>,
}

/// The sessions of one handle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sessions {
    rights: Rights,
    left: Budget,
    slots: Vec<Option<Session>>,
}

impl Sessions {
    /// No session yet, under a handle with `rights` and `budget`.
    pub fn new(rights: Rights, budget: Budget) -> Self {
        Self {
            rights,
            left: budget,
            slots: Vec::new(),
        }
    }

    /// What the handle has not carved out for its sessions.
    pub fn left(&self) -> Budget {
        self.left
    }

    pub fn get(&self, id: u32) -> Option<&Session> {
        self.slots.get(id as usize)?.as_ref()
    }

    /// The open sessions and their numbers.
    pub fn iter(&self) -> impl Iterator<Item = (u32, &Session)> {
        (0..)
            .zip(&self.slots)
            .filter_map(|(id, s)| Some((id, s.as_ref()?)))
    }

    /// Opens a session for cell `holder` with `rights` (some of the
    /// handle's) and the device memory, host KV bytes and device time of
    /// `ask` (its session count is taken as one); returns its number.
    pub fn open(&mut self, holder: u32, rights: Rights, ask: Budget) -> Result<u32, Error> {
        self.carve(holder, rights, self.rights, ask)
    }

    /// Forks session `id` for cell `holder`: the copy has `rights`, which
    /// the session must hold, and a budget as large as the session's.
    pub fn fork(&mut self, id: u32, holder: u32, rights: Rights) -> Result<u32, Error> {
        let parent = *self.get(id).ok_or(Error::NoSession)?;
        self.carve(holder, rights, parent.rights, parent.budget)
    }

    fn carve(
        &mut self,
        holder: u32,
        rights: Rights,
        within: Rights,
        ask: Budget,
    ) -> Result<u32, Error> {
        if rights == Rights::NONE || !within.contains(rights) {
            return Err(Error::Rights);
        }
        let budget = Budget { sessions: 1, ..ask };
        let left = self.left.minus(budget).ok_or(Error::OverBudget)?;
        let free = self.slots.iter().position(Option::is_none);
        if free.is_none() && self.slots.len() >= SESSIONS_MAX {
            return Err(Error::Full);
        }
        if free.is_none() && self.slots.try_reserve(1).is_err() {
            return Err(Error::Full);
        }
        let session = Some(Session {
            holder,
            rights,
            budget,
            mem: 0,
            broker: None,
        });
        let id = match free {
            Some(i) => {
                self.slots[i] = session;
                i
            }
            None => {
                self.slots.push(session);
                self.slots.len() - 1
            }
        };
        self.left = left;
        Ok(id as u32)
    }

    /// Records the broker's number for session `id`.
    pub fn opened(&mut self, id: u32, broker: u32) -> Result<(), Error> {
        self.slot(id)?.broker = Some(broker);
        Ok(())
    }

    /// Records the device memory the broker says session `id` holds;
    /// [`Error::OverBudget`] past its budget, which ends it.
    pub fn charge(&mut self, id: u32, mem: u64) -> Result<(), Error> {
        let s = self.slot(id)?;
        if mem > s.budget.mem {
            return Err(Error::OverBudget);
        }
        s.mem = mem;
        Ok(())
    }

    /// Closes session `id`, giving its budget back to the handle.
    pub fn close(&mut self, id: u32) -> Result<Session, Error> {
        let s = self
            .slots
            .get_mut(id as usize)
            .and_then(Option::take)
            .ok_or(Error::NoSession)?;
        self.left = self
            .left
            .plus(s.budget)
            .expect("a returned budget was carved from this one");
        Ok(s)
    }

    fn slot(&mut self, id: u32) -> Result<&mut Session, Error> {
        self.slots
            .get_mut(id as usize)
            .and_then(Option::as_mut)
            .ok_or(Error::NoSession)
    }
}

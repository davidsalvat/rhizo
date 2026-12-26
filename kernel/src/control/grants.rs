//! The host's grants (protocol version 4, design D9 and D14 of
//! `add-cell-hierarchy`, task 2.7): granting a running cell a handle on a
//! cell, one end of a new channel or (version 6, `rhizo grant accel`) an
//! accelerator, revoking a grant, listing the table,
//! and binding the labels of a loaded snapshot's cell handles to cells of
//! this kernel (`load --bind`). The host names cells by its own
//! identifiers; the grant table knows the kernel's.

use super::{Body, Error, Outcome, Server, no_memory};
use crate::audit::{self, Kind};
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use rhizo_cap::{self as cap, Object, Rights};
use rhizo_control::cell::Approval;
use rhizo_control::part::{Names, Part};
use rhizo_control::{Bind, GrantInfo, Grantable, Held, rights};
use rhizo_snapshot::{HandleKind, Handles};

/// A refusal of the grant table, for people.
pub(super) fn grant_error(e: cap::Error) -> (Error, String) {
    if e == cap::Error::TooComplex {
        return super::tree::too_complex();
    }
    let (error, why) = match e {
        cap::Error::NotFound => (Error::NoCell, "no such cell, or the holder is not running"),
        cap::Error::Exists => (Error::Invalid, "the holder has that label taken"),
        cap::Error::Denied => (
            Error::Denied,
            "control of a cell to itself or a descendant, or the holder's ceiling does not \
             allow what the object reaches",
        ),
        cap::Error::Invalid => (
            Error::Invalid,
            "no label (1 to 64 bytes, no `/`), or both ends of a channel to one cell",
        ),
        cap::Error::TooManyHandles => (Error::Invalid, "the holder holds too many handles"),
        cap::Error::TooDeep => (Error::Invalid, "the derivation chain is too long"),
        cap::Error::NoMemory => (Error::NoMemory, "the grant table does not fit"),
        _ => (Error::Failed, "refused by the grant table"),
    };
    (error, String::from(why))
}

/// The rights a loaded cell's snapshot `recorded` for its cell handle
/// `label`, if it has one.
fn asked(recorded: &Handles, label: &[u8]) -> Option<u16> {
    let mut cells = recorded
        .handles
        .iter()
        .filter(|h| h.kind == HandleKind::Cell);
    let handle = cells.find(|h| h.label.as_bytes() == label)?;
    Some(handle.rights.bits())
}

/// Checks the bindings of a loaded cell against the cell handles its
/// snapshot `recorded`: each label names one, at most once, that recorded
/// some of the rights stated (design D2 of `bind-states-the-rights`).
pub(super) fn recorded(recorded: &Handles, bind: &[Bind]) -> Result<(), (Error, String)> {
    for (i, b) in bind.iter().enumerate() {
        let label = &b.label;
        let Some(asked) = asked(recorded, label) else {
            return Err((
                Error::Invalid,
                format!(
                    "the snapshot records no cell handle `{}`",
                    String::from_utf8_lossy(label)
                ),
            ));
        };
        if bind[..i].iter().any(|b| b.label == *label) {
            return Err((
                Error::Invalid,
                format!("`{}` bound twice", String::from_utf8_lossy(label)),
            ));
        }
        if asked & b.rights == 0 {
            return Err((
                Error::Invalid,
                format!(
                    "binding `{}` to cell {}: the file asks for {}, and {} was given",
                    String::from_utf8_lossy(label),
                    b.cell,
                    rights::text(asked),
                    rights::text(b.rights)
                ),
            ));
        }
    }
    Ok(())
}

impl Server {
    /// `grant`: running cell `to` gets `object` with `rights` under
    /// `label`; replies the grants made.
    pub(super) fn grant(
        &mut self,
        to: u32,
        object: &Grantable,
        rights: u16,
        label: &[u8],
    ) -> Outcome {
        if rights == 0 {
            return Err((
                Error::Invalid,
                String::from("a grant holds at least one right"),
            ));
        }
        let holder = self.live(to)?;
        let r = Rights::from_bits(rights);
        let made: Vec<u32> = match object {
            Grantable::Cell(id) => {
                let target = self.node_of(*id)?;
                let g = self
                    .host
                    .grant(cap::Actor::Host, holder, target, r, label)
                    .map_err(grant_error)?;
                Vec::from([g])
            }
            Grantable::Channel(id) => {
                let other = self.live(*id)?;
                Vec::from(
                    self.host
                        .grant_channel(holder, other, r, label)
                        .map_err(grant_error)?,
                )
            }
            Grantable::Accel { accel, budget } => {
                let Some(i) = self.accels.iter().position(|d| d.id == *accel) else {
                    return Err((Error::Invalid, format!("no accelerator {accel}")));
                };
                Vec::from([self.give_accel(holder, i, rights, budget, label)?])
            }
            Grantable::Volume { name, at } => {
                Vec::from([self.give_volume(holder, (name, at), rights, label)?])
            }
        };
        let rows = self.rows(None, |g, _| made.contains(&g))?.0.rows;
        for row in &rows {
            let what = match row.object {
                Held::Cell(c) => format!("a handle on cell {c}"),
                Held::Endpoint(e) => format!("end {} of channel {}", e & 1, e >> 1),
                Held::Volume(v) => match object {
                    Grantable::Volume { name, .. } => {
                        format!("volume `{}`", String::from_utf8_lossy(name))
                    }
                    _ => format!("volume {v}"),
                },
                Held::Accel(a) => match object {
                    Grantable::Accel { budget: b, .. } => format!(
                        "accelerator {a}, mem {}, kv_host {}, time {} ms/s, sessions {}",
                        b.mem, b.kv_host, b.time, b.sessions
                    ),
                    _ => format!("accelerator {a}"),
                },
            };
            let detail = format!(
                "grant {}: {what}, rights {:#x}, label `{}`",
                row.id,
                row.rights,
                String::from_utf8_lossy(&row.label)
            );
            audit::record(
                Kind::Granted,
                self.kernel_of(row.holder),
                0,
                detail.as_bytes(),
            );
        }
        Ok(Body::Grants(rows))
    }

    /// `revoke`: grant `g` and everything derived from it.
    pub(super) fn revoke(&mut self, g: u32) -> Outcome {
        let (found, _) = self.rows(None, |id, _| id == g)?;
        let holder = found.rows.first().map(|r| r.holder);
        let Some(holder) = holder else {
            return Err((Error::Invalid, format!("no grant {g}")));
        };
        self.host.revoke(cap::Actor::Host, g).map_err(grant_error)?;
        let detail = format!("grant {g} and what was derived from it");
        audit::record(Kind::Revoked, self.kernel_of(holder), 0, detail.as_bytes());
        Ok(Body::None)
    }

    /// `grants`: those cell `id` holds or that are on it, every grant for
    /// 0; from grant `from` on, if in parts.
    pub(super) fn grants(&mut self, id: u32, from: Option<u32>) -> Outcome {
        let cell = match id {
            0 => None,
            id => Some(self.node_of(id)?),
        };
        let (part, end) = self.rows(from, |_, x| {
            cell.is_none_or(|c| x.holder() == c || x.object() == Object::Cell(c))
        })?;
        Ok(part.body(end, 0))
    }

    /// `approvals`: the adds waiting for the operator, from the one
    /// numbered `from` on, if in parts.
    pub(super) fn approvals(&mut self, from: Option<u32>) -> Outcome {
        let mut part = Part::new(from);
        let waiting = self.host.approvals_from(from.unwrap_or(0));
        let waiting = waiting.map_err(no_memory)?;
        let mut end = 0;
        for (id, approval) in waiting {
            let rules = match &approval.egress {
                rhizo_control::Egress::Rules(rules) => size_of_val(&rules[..]),
                _ => 0,
            };
            let names = [&approval.label, &approval.module, &approval.version];
            let g = &approval.grants;
            let policy = g.delegate.as_deref().map_or(0, |m| {
                let names = m.entries.iter().map(|e| e.module.len() + e.version.len());
                size_of_val(m) + size_of_val(&m.entries[..]) + names.sum::<usize>()
            });
            let more = g.files.as_ref().map_or(0, Vec::len) + policy;
            let heap = rules + more + names.iter().map(|n| n.len()).sum::<usize>();
            part.offer(id, Some(heap), || (id, approval.clone()))
                .map_err(no_memory)?;
            end = id.saturating_add(1);
        }
        let mut names = Names::new(part.rows.iter().map(|r| r.1.cell)).map_err(no_memory)?;
        self.name(&mut names);
        for (_, approval) in &mut part.rows {
            approval.cell = names.host(approval.cell);
        }
        Ok(part.body(end, 0))
    }

    /// `answer`: denies the add waiting as approval `n`, or approves it if
    /// it is the one the operator was `shown` (design D2 of
    /// `show-whole-approvals`).
    pub(super) fn answer(
        &mut self,
        n: u32,
        approve: bool,
        shown: Option<Box<Approval>>,
    ) -> Outcome {
        let shown = match (approve, shown) {
            (false, _) => None,
            (true, Some(mut a)) => {
                a.cell = self.kernel_of(a.cell);
                Some(a)
            }
            (true, None) => {
                let why = "an approval names what it approves, as `approvals` lists it";
                return Err((Error::Invalid, String::from(why)));
            }
        };
        let why = match self.host.answer_approval(n, shown.as_deref()) {
            Some(true) => return Ok(Body::None),
            Some(false) => format!(
                "approval {n} is of another add than the one shown: it still waits, look again"
            ),
            None => format!("no add waits for the operator as approval {n}"),
        };
        Err((Error::Invalid, why))
    }

    /// Binds the labels `bind` names, of the cell handles `recorded`, of
    /// host cell `id`, kernel cell `cell`, just resumed: each a grant on
    /// the cell it is bound to with the rights stated that are recorded
    /// too. On a refusal the
    /// grants made are revoked.
    pub(super) fn bind(
        &mut self,
        id: u32,
        cell: u32,
        recorded: &Handles,
        bind: &[Bind],
    ) -> Result<(), (Error, String)> {
        let mut made = Vec::new();
        for b in bind {
            let (label, to) = (&b.label, b.cell);
            let bound = self.node_of(to).and_then(|target| {
                self.host
                    .bind(cell, recorded, label, target, Rights::from_bits(b.rights))
                    .map_err(grant_error)
            });
            match bound {
                Ok(g) => made.push(g),
                Err((error, why)) => {
                    for g in made {
                        let _ = self.host.revoke(cap::Actor::Host, g);
                    }
                    let label = String::from_utf8_lossy(label);
                    return Err((error, format!("binding `{label}` to cell {to}: {why}")));
                }
            }
        }
        for row in self.rows(None, |g, _| made.contains(&g))?.0.rows {
            let Held::Cell(to) = row.object else { continue };
            let detail = format!(
                "grant {} on cell {to} bound to loaded cell {id}, rights {} (the file asked for \
                 {}), label `{}`",
                row.id,
                rights::text(row.rights),
                rights::text(asked(recorded, &row.label).unwrap_or(0)),
                String::from_utf8_lossy(&row.label)
            );
            audit::record(Kind::Granted, cell, 0, detail.as_bytes());
        }
        Ok(())
    }

    /// The grants `keep` picks, from the one numbered `from` on if in parts,
    /// with the host's identifiers, and a number above every grant's; views
    /// but volumes are not the host's to list here.
    fn rows(
        &mut self,
        from: Option<u32>,
        keep: impl Fn(u32, &cap::Grant) -> bool,
    ) -> Result<(Part<GrantInfo>, u32), (Error, String)> {
        let mut part = Part::new(from);
        let (mut end, mut held) = (0, Ok(true));
        self.host.grants_from(from.unwrap_or(0), |id, x| {
            end = id.saturating_add(1);
            if held.is_err() {
                return;
            }
            let object = match x.object() {
                Object::Cell(c) => Some(Held::Cell(c)),
                Object::Endpoint(e) => Some(Held::Endpoint(e)),
                Object::Accel(a) => Some(Held::Accel(a)),
                Object::View(v) => crate::cell::is_volume(v).then_some(Held::Volume(v)),
            };
            let object = object.filter(|_| keep(id, x));
            let label = x.label().as_bytes();
            let heap = object.map(|_| label.len());
            held = part.offer(id, heap, || GrantInfo {
                id,
                holder: x.holder(),
                object: object.expect("shown"),
                rights: x.rights().bits(),
                label: label.to_vec(),
                grantor: x.grantor(),
                parent: x.parent(),
            });
        });
        held.map_err(no_memory)?;
        let on = |r: &GrantInfo| match r.object {
            Held::Cell(c) => c,
            _ => 0,
        };
        let cells = part.rows.iter().flat_map(|r| [r.holder, r.grantor, on(r)]);
        let mut names = Names::new(cells).map_err(no_memory)?;
        self.name(&mut names);
        for row in &mut part.rows {
            row.holder = names.host(row.holder);
            row.grantor = names.host(row.grantor);
            if let Held::Cell(c) = &mut row.object {
                *c = names.host(*c);
            }
        }
        Ok((part, end))
    }
}

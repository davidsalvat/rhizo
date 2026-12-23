//! The host's grants (protocol version 4, design D9 and D14 of
//! `add-cell-hierarchy`, task 2.7): granting a running cell a handle on a
//! cell, one end of a new channel or (version 6, `rhizo grant accel`) an
//! accelerator, revoking a grant, listing the table,
//! and binding the labels of a loaded snapshot's cell handles to cells of
//! this kernel (`load --bind`). The host names cells by its own
//! identifiers; the grant table knows the kernel's.

use super::{Body, Error, Outcome, Server};
use crate::audit::{self, Kind};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use rhizo_cap::{self as cap, Object, Rights};
use rhizo_control::{GrantInfo, Grantable, Held};
use rhizo_snapshot::{HandleKind, Handles};

/// A refusal of the grant table, for people.
fn grant_error(e: cap::Error) -> (Error, String) {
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

/// Checks the bindings of a loaded cell against the cell handles its
/// snapshot `recorded`: each label names one, at most once.
pub(super) fn recorded(recorded: &Handles, bind: &[(Vec<u8>, u32)]) -> Result<(), (Error, String)> {
    for (i, (label, _)) in bind.iter().enumerate() {
        let named = recorded
            .handles
            .iter()
            .any(|h| h.kind == HandleKind::Cell && h.label.as_bytes() == label.as_slice());
        if !named {
            return Err((
                Error::Invalid,
                format!(
                    "the snapshot records no cell handle `{}`",
                    String::from_utf8_lossy(label)
                ),
            ));
        }
        if bind[..i].iter().any(|(l, _)| l == label) {
            return Err((
                Error::Invalid,
                format!("`{}` bound twice", String::from_utf8_lossy(label)),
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
        object: Grantable,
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
                let target = self.node_of(id)?;
                let g = self
                    .host
                    .grant(cap::Actor::Host, holder, target, r, label)
                    .map_err(grant_error)?;
                Vec::from([g])
            }
            Grantable::Channel(id) => {
                let other = self.live(id)?;
                Vec::from(
                    self.host
                        .grant_channel(holder, other, r, label)
                        .map_err(grant_error)?,
                )
            }
            Grantable::Accel { accel, budget } => {
                let Some(i) = self.accels.iter().position(|d| d.id == accel) else {
                    return Err((Error::Invalid, format!("no accelerator {accel}")));
                };
                Vec::from([self.give_accel(holder, i, rights, &budget, label)?])
            }
        };
        let rows = self.rows(|g, _| made.contains(&g));
        for row in &rows {
            let what = match row.object {
                Held::Cell(c) => format!("a handle on cell {c}"),
                Held::Endpoint(e) => format!("end {} of channel {}", e & 1, e >> 1),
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
        let holder = self.rows(|id, _| id == g).first().map(|r| r.holder);
        let Some(holder) = holder else {
            return Err((Error::Invalid, format!("no grant {g}")));
        };
        self.host.revoke(cap::Actor::Host, g).map_err(grant_error)?;
        let detail = format!("grant {g} and what was derived from it");
        audit::record(Kind::Revoked, self.kernel_of(holder), 0, detail.as_bytes());
        Ok(Body::None)
    }

    /// `grants`: those cell `id` holds or that are on it, every grant for 0.
    pub(super) fn grants(&mut self, id: u32) -> Outcome {
        if id == 0 {
            return Ok(Body::Grants(self.rows(|_, _| true)));
        }
        let cell = self.node_of(id)?;
        Ok(Body::Grants(self.rows(|_, x| {
            x.holder() == cell || x.object() == Object::Cell(cell)
        })))
    }

    /// Binds the labels `bind` names, of the cell handles `recorded`, of
    /// host cell `id`, kernel cell `cell`, just resumed: each a grant on
    /// the cell it is bound to with the rights recorded. On a refusal the
    /// grants made are revoked.
    pub(super) fn bind(
        &mut self,
        id: u32,
        cell: u32,
        recorded: &Handles,
        bind: &[(Vec<u8>, u32)],
    ) -> Result<(), (Error, String)> {
        let mut made = Vec::new();
        for (label, to) in bind {
            let bound = self.node_of(*to).and_then(|target| {
                self.host
                    .bind(cell, recorded, label, target)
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
        for row in self.rows(|g, _| made.contains(&g)) {
            let Held::Cell(to) = row.object else { continue };
            let detail = format!(
                "bound `{}` of loaded cell {id} to cell {to}: grant {}, rights {:#x}",
                String::from_utf8_lossy(&row.label),
                row.id,
                row.rights
            );
            audit::record(Kind::Granted, cell, 0, detail.as_bytes());
        }
        Ok(())
    }

    /// The grants `keep` picks, with the host's identifiers; views are
    /// not the host's to list here.
    fn rows(&mut self, keep: impl Fn(u32, &cap::Grant) -> bool) -> Vec<GrantInfo> {
        let list = self.host.grant_list();
        list.iter()
            .filter(|(g, x)| keep(*g, x))
            .filter_map(|(g, x)| {
                let object = match x.object() {
                    Object::Cell(c) => Held::Cell(self.host_id(c)),
                    Object::Endpoint(e) => Held::Endpoint(e),
                    Object::Accel(a) => Held::Accel(a),
                    Object::View(_) => return None,
                };
                let grantor = match x.grantor() {
                    cap::HOST => 0,
                    c => self.host_id(c),
                };
                Some(GrantInfo {
                    id: *g,
                    holder: self.host_id(x.holder()),
                    object,
                    rights: x.rights().bits(),
                    label: x.label().as_bytes().to_vec(),
                    grantor,
                    parent: x.parent(),
                })
            })
            .collect()
    }
}

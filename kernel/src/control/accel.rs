//! The host's accelerators (protocol version 6, design D10 of
//! `add-accelerators`): registering one served by the broker at the
//! kernel's `accel=`, listing them with the handles the host granted on
//! them, the handles `run` gives its cell before it first runs, and
//! those a loaded cell's model sessions take under their labels when it
//! is resumed (`load --bind-accel`).

use super::{Body, Error, Outcome, Server};
use crate::audit::{self, Kind};
use crate::cell;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use rhizo_accel::greet::Key;
use rhizo_cap::{self as cap, AccelTerms, Object, Rights};
use rhizo_control::{AccelBudget, AccelGrant, AccelInfo, AccelKey, AccelUse};
use rhizo_snapshot::Handles;

/// An accelerator the host registered.
pub(super) struct Device {
    pub name: Vec<u8>,
    /// Its number in the grant table, from 1.
    pub id: u32,
    pub models: u32,
    pub budget: AccelBudget,
}

fn cap_budget(b: &AccelBudget) -> cap::AccelBudget {
    cap::AccelBudget {
        mem: b.mem,
        kv_host: b.kv_host,
        time: b.time,
        sessions: b.sessions,
    }
}

fn wire_budget(b: &cap::AccelBudget) -> AccelBudget {
    AccelBudget {
        mem: b.mem,
        kv_host: b.kv_host,
        time: b.time,
        sessions: b.sessions,
    }
}

impl Server {
    /// `accel`: registers accelerator `name` (again: its models and
    /// budget replaced), served by the broker at `accel=`, which holds
    /// `key`. Refused without a hardware random source, since neither side
    /// could prove itself (design D2 of `authenticate-broker-link`).
    pub(super) fn register_accel(
        &mut self,
        name: Vec<u8>,
        models: &[[u8; 32]],
        budget: AccelBudget,
        key: AccelKey,
    ) -> Outcome {
        if crate::wire::options().accel.is_none() {
            return Err((
                Error::Invalid,
                String::from("the kernel has no accelerator broker (`accel=`)"),
            ));
        }
        if !cell::random_bytes(&mut []) {
            return Err((
                Error::Invalid,
                String::from("no hardware random source to prove the accelerator broker with"),
            ));
        }
        if name.is_empty() || models.is_empty() {
            return Err((
                Error::Invalid,
                String::from("an accelerator has a name and serves a model"),
            ));
        }
        let id = match self.accels.iter().find(|d| d.name == name) {
            Some(d) => d.id,
            None => self.accels.iter().map(|d| d.id).max().unwrap_or(0) + 1,
        };
        self.host
            .register_accel(id, models, cap_budget(&budget))
            .map_err(|_| (Error::Invalid, String::from("too many models")))?;
        cell::Host::set_accel_key(Key(key.0));
        self.accels.retain(|d| d.id != id);
        self.accels.push(Device {
            name,
            id,
            models: models.len() as u32,
            budget,
        });
        Ok(Body::None)
    }

    /// `accels`: the accelerators and the handles the host granted on
    /// them.
    pub(super) fn accels(&mut self) -> Outcome {
        let grants = self.host.grant_list();
        let open: Vec<(u32, u32)> = grants
            .iter()
            .filter(|(_, x)| matches!(x.object(), Object::Accel(_)))
            .map(|(g, _)| (*g, self.host.accel_sessions(*g)))
            .collect();
        let sessions = |g: u32| open.iter().find(|o| o.0 == g).map_or(0, |o| o.1);
        let rows = self
            .accels
            .iter()
            .map(|d| AccelInfo {
                id: d.id,
                name: d.name.clone(),
                models: d.models,
                budget: d.budget,
                held: grants
                    .iter()
                    .filter(|(_, x)| x.object() == Object::Accel(d.id) && x.grantor() == cap::HOST)
                    .map(|(g, x)| AccelUse {
                        grant: *g,
                        holder: self.host_id(x.holder()),
                        domain: self
                            .host
                            .tree()
                            .root_of(x.holder())
                            .map_or(0, |r| self.host_id(r)),
                        budget: wire_budget(&x.accel().budget),
                        sessions: sessions(*g),
                    })
                    .collect(),
            })
            .collect();
        Ok(Body::Accels(rows))
    }

    /// Gives kernel cell `cell` a handle on every model of the host's
    /// accelerator at `self.accels[i]`, with `rights` and `budget`, as
    /// `/run/rhizo/accel/<label>`; returns the grant. A refusal says why,
    /// as [`Error::Denied`] or [`Error::Invalid`], which the tree's
    /// refusals audit.
    pub(super) fn give_accel(
        &mut self,
        cell: u32,
        i: usize,
        rights: u16,
        budget: &AccelBudget,
        label: &[u8],
    ) -> Result<u32, (Error, String)> {
        if rights == 0 {
            return Err((
                Error::Invalid,
                String::from("a grant holds at least one right"),
            ));
        }
        let d = &self.accels[i];
        let terms = AccelTerms {
            models: (1u64 << d.models).wrapping_sub(1),
            budget: cap_budget(budget),
        };
        let name = String::from_utf8_lossy(&d.name).into_owned();
        self.host
            .grant_accel(cell, d.id, Rights::from_bits(rights), terms, label)
            .map_err(|e| accel_error(e, &name))
    }

    /// Gives kernel cell `cell`, host cell `id`, just made by `run`, the
    /// accelerator handles `asked`; each is audited. On a refusal the
    /// handles given are revoked and the reply says why.
    pub(super) fn grant_accels(
        &mut self,
        id: u32,
        cell: u32,
        asked: &[AccelGrant],
    ) -> Result<(), (Error, String)> {
        let mut made = Vec::new();
        for a in asked {
            let granted = match self.accels.iter().position(|d| d.name == a.accel) {
                None => Err((
                    Error::Invalid,
                    format!("no accelerator `{}`", String::from_utf8_lossy(&a.accel)),
                )),
                Some(i) => self.give_accel(cell, i, a.rights, &a.budget, &a.label),
            };
            match granted {
                Ok(g) => made.push((g, a)),
                Err(refused) => {
                    for (g, _) in made {
                        let _ = self.host.revoke(cap::Actor::Host, g);
                    }
                    return Err(refused);
                }
            }
        }
        for (g, a) in made {
            let b = &a.budget;
            let detail = format!(
                "grant {g}: accelerator `{}` to cell {id}, rights {:#x}, label `{}`, mem {}, \
                 kv_host {}, time {} ms/s, sessions {}",
                String::from_utf8_lossy(&a.accel),
                a.rights,
                String::from_utf8_lossy(&a.label),
                b.mem,
                b.kv_host,
                b.time,
                b.sessions
            );
            audit::record(Kind::Granted, cell, 0, detail.as_bytes());
        }
        Ok(())
    }
}

/// Refused unless every label of `asked` is one the model sessions
/// `recorded` were opened under, each bound once.
pub(super) fn recorded(recorded: &Handles, asked: &[AccelGrant]) -> Result<(), (Error, String)> {
    for (i, a) in asked.iter().enumerate() {
        let label = String::from_utf8_lossy(&a.label);
        if !recorded
            .sessions
            .iter()
            .any(|s| s.label.as_bytes() == a.label.as_slice())
        {
            return Err((
                Error::Invalid,
                format!("the snapshot records no model session under `{label}`"),
            ));
        }
        if asked[..i].iter().any(|b| b.label == a.label) {
            return Err((Error::Invalid, format!("`{label}` bound twice")));
        }
    }
    Ok(())
}

impl Server {
    /// Refused unless the accelerator bindings `asked` of a load (a
    /// `template` or not) name accelerators the host registered, each with
    /// a right; checked before any byte moves.
    pub(super) fn accel_bindable(
        &self,
        template: bool,
        asked: &[AccelGrant],
    ) -> Result<(), (Error, String)> {
        if asked.is_empty() {
            return Ok(());
        }
        if template {
            return Err((
                Error::Invalid,
                String::from("a template holds no handle: grant its copies theirs once they run"),
            ));
        }
        for a in asked {
            self.device(a)?;
        }
        Ok(())
    }

    /// The accelerator `a` names, if the host registered it, and `a` has
    /// a right.
    fn device(&self, a: &AccelGrant) -> Result<&Device, (Error, String)> {
        if a.rights == 0 {
            return Err((
                Error::Invalid,
                String::from("a grant holds at least one right"),
            ));
        }
        self.accels
            .iter()
            .find(|d| d.name == a.accel)
            .ok_or_else(|| {
                (
                    Error::Invalid,
                    format!("no accelerator `{}`", String::from_utf8_lossy(&a.accel)),
                )
            })
    }

    /// The accelerator handles loaded cell `target` (host identifier)
    /// gives its model sessions when it is resumed (`load --bind-accel`),
    /// on every model of each accelerator; refused if one is no longer
    /// registered.
    #[inline(never)]
    pub(super) fn accel_binds(
        &mut self,
        target: u32,
    ) -> Result<Vec<cell::AccelBind>, (Error, String)> {
        let asked = match &self.entry(target)?.pending {
            Some(p) if !p.bind_accel.is_empty() => p.bind_accel.clone(),
            _ => return Ok(Vec::new()),
        };
        asked
            .iter()
            .map(|a| {
                let d = self.device(a)?;
                Ok(cell::AccelBind {
                    label: a.label.clone(),
                    accel: d.id,
                    rights: Rights::from_bits(a.rights),
                    terms: AccelTerms {
                        models: (1u64 << d.models).wrapping_sub(1),
                        budget: cap_budget(&a.budget),
                    },
                })
            })
            .collect()
    }

    /// Kernel cell `cell`, host cell `id`, just resumed with the handles
    /// `asked` (`refused`: the one refused, then it holds none): each
    /// grant audited, or why it holds none.
    #[inline(never)]
    pub(super) fn accel_bound(
        &mut self,
        id: u32,
        cell: u32,
        asked: &[AccelGrant],
        refused: Option<cap::Error>,
    ) -> Result<(), (Error, String)> {
        if let Some(e) = refused {
            let names: Vec<String> = asked
                .iter()
                .map(|a| String::from_utf8_lossy(&a.accel).into_owned())
                .collect();
            return Err(accel_error(e, &names.join("`, `")));
        }
        for (g, x) in self.host.grant_list() {
            let Some(a) = asked.iter().find(|a| a.label == x.label().as_bytes()) else {
                continue;
            };
            if x.holder() != cell || !matches!(x.object(), Object::Accel(_)) {
                continue;
            }
            let b = &a.budget;
            let detail = format!(
                "grant {g}: accelerator `{}` to cell {id}, rights {:#x}, label `{}` (bound at \
                 load), mem {}, kv_host {}, time {} ms/s, sessions {}",
                String::from_utf8_lossy(&a.accel),
                a.rights,
                String::from_utf8_lossy(&a.label),
                b.mem,
                b.kv_host,
                b.time,
                b.sessions
            );
            audit::record(Kind::Granted, cell, 0, detail.as_bytes());
        }
        Ok(())
    }
}

/// Says on the console how many tokens the broker computed again to put
/// back model sessions resumed without their KV, since boot, at the power
/// off: what the `control` test step reads of a load
/// (`accel.resume_prefill_tokens`).
pub(super) fn report() {
    use core::fmt::Write;
    let _ = writeln!(
        rhizo_hal::ConsoleWriter(&mut crate::arch::console::BootConsole),
        "accel: {} tokens prefilled again",
        crate::cell::Host::accel_reprefilled()
    );
}

/// A refusal of an accelerator handle, for people: [`Error::Denied`] or
/// [`Error::Invalid`], so that it is audited as the tree's refusals are,
/// unless the grant table ran out of memory.
fn accel_error(e: cap::Error, name: &str) -> (Error, String) {
    match e {
        cap::Error::Budget | cap::Error::Denied => (
            Error::Denied,
            format!("beyond what accelerator `{name}` has left to give"),
        ),
        cap::Error::Exists => (
            Error::Invalid,
            String::from("the cell has that label taken"),
        ),
        cap::Error::Invalid => (
            Error::Invalid,
            String::from("no label (1 to 64 bytes, no `/`), or rights an accelerator has not"),
        ),
        cap::Error::NotFound => (Error::Invalid, String::from("the holder is not running")),
        cap::Error::TooManyHandles => (
            Error::Invalid,
            String::from("the cell holds too many handles"),
        ),
        cap::Error::NoMemory => (
            Error::NoMemory,
            String::from("the grant table does not fit"),
        ),
        _ => (Error::Invalid, format!("refused by the grant table: {e:?}")),
    }
}

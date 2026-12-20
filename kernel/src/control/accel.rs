//! The host's accelerators (protocol version 6, design D10 of
//! `add-accelerators`): registering one served by the broker at the
//! kernel's `accel=`, listing them with the handles the host granted on
//! them, and the handles `run` gives its cell before it first runs.

use super::{Body, Error, Outcome, Server};
use crate::audit::{self, Kind};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use rhizo_cap::{self as cap, AccelTerms, Object, Rights};
use rhizo_control::{AccelBudget, AccelGrant, AccelInfo, AccelUse};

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
    /// budget replaced), served by the broker at `accel=`.
    pub(super) fn register_accel(
        &mut self,
        name: Vec<u8>,
        models: &[[u8; 32]],
        budget: AccelBudget,
    ) -> Outcome {
        if crate::wire::options().accel.is_none() {
            return Err((
                Error::Invalid,
                String::from("the kernel has no accelerator broker (`accel=`)"),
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
            let name = String::from_utf8_lossy(&a.accel).into_owned();
            let granted = match self.accels.iter().find(|d| d.name == a.accel) {
                _ if a.rights == 0 => Err((
                    Error::Invalid,
                    String::from("a grant holds at least one right"),
                )),
                None => Err((Error::Invalid, format!("no accelerator `{name}`"))),
                Some(d) => {
                    let terms = AccelTerms {
                        models: (1u64 << d.models).wrapping_sub(1),
                        budget: cap_budget(&a.budget),
                    };
                    self.host
                        .grant_accel(cell, d.id, Rights::from_bits(a.rights), terms, &a.label)
                        .map_err(|e| accel_error(e, &name))
                }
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

/// A refusal of an accelerator handle, for people.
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
        _ => (Error::Failed, format!("refused by the grant table: {e:?}")),
    }
}

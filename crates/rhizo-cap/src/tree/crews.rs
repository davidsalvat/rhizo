//! Crews: a lead and its processes, each a child of the lead whatever
//! process made it (designs D1 and D6 of `add-cell-processes`).

use super::{
    Actor, CREW, DEPTH_MAX, Error, HOST, Limits, Mode, Node, OnParentEnd, PROCS, Tree, Usage, place,
};

impl Tree {
    /// Whom cell `id` acts as: its lead if it is a process, else itself.
    /// Grants are held by the party, and requests are its.
    pub fn party(&self, id: u32) -> u32 {
        match self.get(id) {
            Some(n) if n.mode() == Mode::Crew => n.parent,
            _ => id,
        }
    }

    /// Cell `id`'s node, or [`Error::Process`]: what is asked of a crew is
    /// asked of its lead.
    pub(crate) fn whole(&self, id: u32) -> Result<&Node, Error> {
        match self.get(id).ok_or(Error::NotFound)? {
            n if n.mode() == Mode::Crew => Err(Error::Process),
            n => Ok(n),
        }
    }

    /// Whether `by` may let a cell it makes have processes: the host, or a
    /// cell that may itself.
    pub(super) fn may_give_procs(&self, by: Actor) -> bool {
        match by {
            Actor::Host => true,
            Actor::Cell(a) => self.get(a).is_some_and(Node::procs),
        }
    }

    /// Adds cell `id` as a process that cell `by` made, a process itself or
    /// a lead: a child of the lead, which uses `usage(lead)` itself, with
    /// one descendant for each process that ended and was not waited for.
    /// [`Error::Denied`] if `by` may have no processes.
    pub fn add_process(&mut self, id: u32, by: u32, usage: Usage) -> Result<(), Error> {
        let lead = self.party(by);
        let p = self.get(lead).ok_or(Error::NotFound)?;
        self.unsealed(by)?;
        if !p.procs() {
            return Err(Error::Denied);
        }
        self.room_for(lead, false, Limits::ZERO.charge(), 1, usage)?;
        if p.level() >= DEPTH_MAX {
            return Err(Error::TooDeep);
        }
        let mut node = Node {
            id,
            parent: lead,
            first_child: HOST,
            next_sibling: HOST,
            domain: p.domain,
            pid: 0,
            cpu_max: p.cpu_max,
            children: 0,
            place: place(p.level() + 1, OnParentEnd::Cascade) | PROCS | CREW,
            flags: 0,
            limits: Limits::ZERO,
            policy: self.default.clone(),
        };
        let at = self.insert_at(id)?;
        node.pid = self.enroll(node.domain, 0, 1)?;
        self.policed.tally(&node.policy, true);
        node.next_sibling = self.first_of(lead, id);
        self.nodes.insert(at, node);
        self.touch(id);
        Ok(())
    }

    /// The invariants of crews, for [`check`](Self::check).
    pub(super) fn check_crews(&self) -> Result<(), &'static str> {
        for n in self.iter() {
            if n.mode() == Mode::Reserved {
                if n.procs() && !n.limits.bounded() {
                    return Err("processes under unbounded limits");
                }
                continue;
            }
            let lead = self.get(n.parent).ok_or("a process without a lead")?;
            if !n.procs() || !lead.procs() || lead.mode() == Mode::Crew {
                return Err("a process under a cell that leads no crew");
            }
            if n.limits != Limits::ZERO
                || n.policy != self.default
                || n.on_parent_end() != OnParentEnd::Cascade
                || n.is_module()
                || n.children != 0
            {
                return Err("a process with something of its own");
            }
        }
        Ok(())
    }
}

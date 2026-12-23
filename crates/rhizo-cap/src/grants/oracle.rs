//! The exposure check as it was before design D10 of `park-idle-cells`:
//! every cell connected to the change walks, every holder of an object is
//! enumerated from each holder, nothing is bounded. Kept for the tests,
//! which compare the bounded check with it.

use super::{FROM_CELL, Grants, Rec, TO_CELL};
use crate::tree::Shape;
use crate::{Egress, Error, HOST, Object, Rights};
use alloc::vec::Vec;

/// The edges of design D8, with `extra` added.
struct Edges<'g, S> {
    tree: S,
    grants: &'g Grants,
    extra: &'g [Rec],
}

impl<'t, S: Shape<'t>> Edges<'_, S> {
    fn held(&self, cell: u32) -> impl Iterator<Item = Rec> + '_ {
        let extra = self.extra.iter().filter(move |r| r.holder == cell);
        let held = self.grants.held_by(cell).map(|(_, g)| Rec::of(g));
        held.chain(extra.copied())
    }

    fn on(&self, object: Object) -> impl Iterator<Item = Rec> + '_ {
        let extra = self.extra.iter().filter(move |r| r.object == object);
        let on = self.grants.on(object).map(|(_, g)| Rec::of(g));
        on.chain(extra.copied())
    }

    fn next(&self, x: u32, directed: bool, f: &mut dyn FnMut(u32)) {
        let (to, from) = match directed {
            true => (TO_CELL, FROM_CELL),
            false => (TO_CELL.union(FROM_CELL), TO_CELL.union(FROM_CELL)),
        };
        let parent = self.tree.parent(x);
        if parent != HOST {
            f(parent);
        }
        for c in self.tree.children(x) {
            f(c);
        }
        for r in self.held(x) {
            match r.object {
                Object::Endpoint(e) => {
                    for s in self.on(r.object) {
                        f(s.holder);
                    }
                    if !directed || r.rights.any(Rights::SEND) {
                        for s in self.on(Object::Endpoint(e ^ 1)) {
                            f(s.holder);
                        }
                    }
                }
                Object::Cell(y) if r.rights.any(to) => f(y),
                Object::Cell(_) => {}
                Object::Accel(_) => {
                    for s in self.on(r.object) {
                        f(s.holder);
                    }
                }
                Object::View(_) => {
                    for s in self.on(r.object) {
                        let flows = r.rights.any(Rights::WRITE) && s.rights.any(Rights::READ);
                        if !directed || flows {
                            f(s.holder);
                        }
                    }
                }
            }
        }
        for r in self.on(Object::Cell(x)) {
            if r.rights.any(from) {
                f(r.holder);
            }
        }
    }

    fn reach(&self, starts: &[u32], from: Option<u32>) -> Vec<u32> {
        let mut ancestors = Vec::new();
        if let Some(c) = from {
            let mut at = self.tree.parent(c);
            while at != HOST {
                ancestors.push(at);
                at = self.tree.parent(at);
            }
        }
        let (mut order, mut seen) = (Vec::new(), Vec::new());
        let mut visit = |order: &mut Vec<u32>, y: u32| {
            if ancestors.contains(&y) {
                return;
            }
            if let Err(at) = seen.binary_search(&y) {
                seen.insert(at, y);
                order.push(y);
            }
        };
        for &s in starts {
            visit(&mut order, s);
        }
        let mut i = 0;
        while let Some(&x) = order.get(i) {
            self.next(x, from.is_some(), &mut |y| visit(&mut order, y));
            i += 1;
        }
        order
    }
}

/// The exposure check of design D8 with the grants `extra` added, around
/// `starts`, unbounded.
pub(crate) fn exposed<'t>(
    grants: &Grants,
    tree: impl Shape<'t>,
    starts: &[u32],
    extra: &[Rec],
) -> Result<(), Error> {
    let edges = Edges {
        tree,
        grants,
        extra,
    };
    let near = edges.reach(starts, None);
    let mut policies: Vec<&Egress> = Vec::new();
    for &c in &near {
        let e = tree.egress(c);
        if !policies.contains(&e) {
            policies.push(e);
        }
    }
    for &c in &near {
        let ceiling = tree.ceiling(c);
        if policies.iter().all(|e| e.within(ceiling)) {
            continue;
        }
        for r in edges.reach(&[c], Some(c)) {
            if !tree.egress(r).within(ceiling) {
                return Err(Error::Denied);
            }
        }
    }
    Ok(())
}

/// [`Grants::admits`] unbounded: no control flowing up from `cells`, and
/// the exposure check around them.
pub(crate) fn admits<'t>(
    grants: &Grants,
    tree: impl Shape<'t>,
    cells: &[u32],
) -> Result<(), Error> {
    for (_, g) in cells.iter().flat_map(|&c| grants.held_by(c)) {
        if let Object::Cell(x) = g.object
            && g.rights.any(Rights::CONTROL)
            && (g.holder == x || tree.is_ancestor(x, g.holder))
        {
            return Err(Error::Denied);
        }
    }
    exposed(grants, tree, cells, &[])
}

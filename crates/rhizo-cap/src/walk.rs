//! A walk's cursor over a subtree (design D2 of `tree-in-parts`): plain
//! data, the next node to act on and the walk's top, moved in post-order
//! so that a node comes after every node below it. It reads the tree at
//! each step and holds nothing of it: only walks change the shape of a
//! sealed subtree (D1), and a node that dies meanwhile stays where it was.
//!
//! The end of a cell takes two: a [`Kind::Suspend`] walk that acts on
//! nothing and notes the cells to promote ([`crate::Kept`]), then, once
//! [`Tree::promote_below`] took them out, a [`Kind::Kill`] one.

use crate::{HOST, Tree};

/// What a walk does to the cells of its subtree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// `kill --tree`: every cell ends, whatever its policy, and each node
    /// goes as the walk passes it.
    Kill,
    /// `suspend --tree`: every cell is suspended and keeps its node.
    Suspend,
}

/// What a walk does to the node at its cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    /// End the live cell: [`Tree::end`] makes its node dead. The walk then
    /// comes to the dead node.
    End(u32),
    /// Suspend the live cell; its node stays.
    Suspend(u32),
    /// Remove the dead node, with nothing left below it, with
    /// [`Tree::end`].
    Remove(u32),
    /// A dead node in a suspend walk, every cell below it suspended: its
    /// children's policies apply, then its node goes.
    Settle(u32),
}

/// A walk over the subtree of [`top`](Self::top), in post-order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Walk {
    top: u32,
    kind: Kind,
    /// The next node to act on; [`HOST`] once the walk is done.
    cursor: u32,
}

impl Walk {
    /// A walk of `kind` over the subtree of `top`, from its first node in
    /// post-order. `None` if `top` is not in `tree`.
    pub fn new(tree: &Tree, top: u32, kind: Kind) -> Option<Self> {
        tree.get(top)?;
        Some(Self {
            top,
            kind,
            cursor: leaf(tree, top),
        })
    }

    /// The top of the walk.
    pub fn top(&self) -> u32 {
        self.top
    }

    /// The kind of the walk.
    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// What to do next, the caller doing it before the next call; `None`
    /// once the walk is done. A cell ended ([`Act::End`]) stays at the
    /// cursor until its node is dead.
    pub fn next(&mut self, tree: &Tree) -> Option<Act> {
        let c = self.cursor;
        let n = tree.get(c)?;
        let act = match (self.kind, n.is_dead()) {
            (Kind::Kill, false) => return Some(Act::End(c)),
            (Kind::Kill, true) => Act::Remove(c),
            (Kind::Suspend, false) => Act::Suspend(c),
            (Kind::Suspend, true) => Act::Settle(c),
        };
        self.cursor = self.after(tree, c);
        Some(act)
    }

    /// The node after `c` in post-order, taken before acting on `c`:
    /// [`HOST`] after the top, else the first node of its next sibling's
    /// subtree, else its parent.
    fn after(&self, tree: &Tree, c: u32) -> u32 {
        let Some(n) = tree.get(c).filter(|_| c != self.top) else {
            return HOST;
        };
        match n.next_sibling() {
            HOST => n.parent(),
            s => leaf(tree, s),
        }
    }
}

/// The first node in post-order of `x`'s subtree.
fn leaf(tree: &Tree, mut x: u32) -> u32 {
    while let Some(n) = tree.get(x).filter(|n| n.first_child() != HOST) {
        x = n.first_child();
    }
    x
}

#[cfg(test)]
mod tests;

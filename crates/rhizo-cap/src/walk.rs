//! A walk's cursor over a subtree (design D2 of `tree-in-parts`): plain
//! data, the next node to act on and the walk's top, moved in post-order
//! so that a node comes after every node below it. It reads the tree at
//! each step and holds nothing of it: only walks change the shape of a
//! sealed subtree (D1), and a node that dies meanwhile stays where it was.

use crate::{HOST, OnParentEnd, Tree};

/// What a walk does to the cells of its subtree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// `kill --tree`: every cell ends, whatever its policy, and each node
    /// goes as the walk passes it.
    Kill,
    /// `suspend --tree`: every cell is suspended and keeps its node.
    Suspend,
    /// A cell ended with descendants: those whose policy is `cascade` end,
    /// their nodes staying dead, and the walk's last act removes its top,
    /// which applies every policy at once, as one end does with no walk.
    /// A `promote` child is not walked into: its subtree is promoted whole,
    /// and the walk that goes on over it ends what died there.
    End,
}

/// What a walk does to the node at its cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    /// End the live cell: [`Tree::end`] makes its node dead. The walk then
    /// comes to the dead node.
    End(u32),
    /// Suspend the live cell; its node stays.
    Suspend(u32),
    /// Remove the dead node with [`Tree::end`]: in a kill walk a node with
    /// nothing left below it; in an end walk its top, last.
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
        let mut walk = Self {
            top,
            kind,
            cursor: HOST,
        };
        walk.cursor = walk.leaf(tree, top);
        Some(walk)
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
        loop {
            let c = self.cursor;
            let n = tree.get(c)?;
            let act = match (self.kind, n.is_dead()) {
                (Kind::Kill | Kind::End, false) => return Some(Act::End(c)),
                (Kind::Suspend, false) => Act::Suspend(c),
                (Kind::Suspend, true) => Act::Settle(c),
                (Kind::Kill, true) => Act::Remove(c),
                (Kind::End, true) if c == self.top => Act::Remove(c),
                (Kind::End, true) => {
                    self.cursor = self.after(tree, c);
                    continue;
                }
            };
            self.cursor = self.after(tree, c);
            return Some(act);
        }
    }

    /// The node after `c` in post-order, taken before acting on `c`:
    /// [`HOST`] after the top, else the first node of its next sibling's
    /// subtree, else its parent.
    fn after(&self, tree: &Tree, c: u32) -> u32 {
        let Some(n) = tree.get(c).filter(|_| c != self.top) else {
            return HOST;
        };
        match self.first(tree, n.next_sibling()) {
            HOST => n.parent(),
            s => self.leaf(tree, s),
        }
    }

    /// `x` or the first of its next siblings the walk goes into, [`HOST`]
    /// if none: an end walk leaves a `promote` child, live or dead, with
    /// its whole subtree to its top's removal, which promotes it.
    fn first(&self, tree: &Tree, mut x: u32) -> u32 {
        while self.kind == Kind::End
            && let Some(n) = tree.get(x)
            && n.on_parent_end() == OnParentEnd::Promote
        {
            x = n.next_sibling();
        }
        x
    }

    /// The first node in post-order of `x`'s subtree, as the walk goes.
    fn leaf(&self, tree: &Tree, mut x: u32) -> u32 {
        while let Some(n) = tree.get(x) {
            match self.first(tree, n.first_child()) {
                HOST => break,
                c => x = c,
            }
        }
        x
    }
}

#[cfg(test)]
mod tests;

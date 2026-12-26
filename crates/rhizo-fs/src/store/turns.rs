//! Whose request goes next to a disk that had no room (design D11).

use super::Request;
use super::commit::FLYING_MAX;
use alloc::collections::VecDeque;

/// The requests of volumes, by number, that the disk had no room for. One
/// of each volume goes in turn: however many a volume has here, another
/// waits behind one of them.
#[derive(Debug)]
pub struct Turns(VecDeque<(u32, Request)>);

impl Turns {
    #[expect(clippy::new_without_default, reason = "for a static")]
    pub const fn new() -> Self {
        Self(VecDeque::new())
    }

    /// Makes room for all that `volumes` volumes can have here, so that no
    /// [`push`](Self::push) needs memory; whether there was enough.
    pub fn reserve(&mut self, volumes: usize) -> bool {
        let more = (volumes * FLYING_MAX).saturating_sub(self.0.len());
        self.0.try_reserve(more).is_ok()
    }

    /// The disk had no room for `request` of `volume`.
    pub fn push(&mut self, volume: u32, request: Request) {
        self.0.push_back((volume, request));
    }

    /// The request that goes next. If the disk takes it, or fails it, its
    /// volume was [`served`](Self::served); else it is [put
    /// back](Self::put_back).
    pub fn take(&mut self) -> Option<(u32, Request)> {
        self.0.pop_front()
    }

    pub fn put_back(&mut self, volume: u32, request: Request) {
        self.0.push_front((volume, request));
    }

    /// `volume` had its turn: what else it has here goes behind the others.
    pub fn served(&mut self, volume: u32) {
        let mut at = 0;
        for _ in 0..self.0.len() {
            if self.0[at].0 != volume {
                at += 1;
            } else if let Some(later) = self.0.remove(at) {
                self.0.push_back(later);
            }
        }
    }

    /// The volume of each request here, in order.
    pub fn volumes(&self) -> impl Iterator<Item = u32> {
        self.0.iter().map(|&(volume, _)| volume)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Op;

    fn queue(volumes: &[u32]) -> Turns {
        let mut turns = Turns::new();
        for (tag, &volume) in (0..).zip(volumes) {
            turns.push(volume, Request { tag, op: Op::Flush });
        }
        turns
    }

    /// The volume and tag of each request as a disk with room takes them.
    fn sent(mut turns: Turns) -> Vec<(u32, u32)> {
        core::iter::from_fn(|| {
            let (volume, request) = turns.take()?;
            turns.served(volume);
            Some((volume, request.tag))
        })
        .collect()
    }

    /// Two CPUs may queue requests of one volume before any other's.
    #[test]
    fn a_volume_queued_twice_goes_once_per_turn() {
        assert_eq!(sent(queue(&[7, 7, 8])), [(7, 0), (8, 2), (7, 1)]);
        assert_eq!(
            sent(queue(&[1, 1, 2, 1, 3, 2])),
            [(1, 0), (2, 2), (3, 4), (1, 1), (2, 5), (1, 3)]
        );
    }

    #[test]
    fn a_request_put_back_keeps_its_turn() {
        let mut turns = queue(&[1, 2]);
        let (volume, request) = turns.take().unwrap();
        turns.push(3, request.clone());
        turns.put_back(volume, request);
        assert!(turns.volumes().eq([1, 2, 3]));
    }

    #[test]
    fn a_push_needs_no_memory() {
        let mut turns = Turns::new();
        assert!(turns.reserve(1) && turns.reserve(3));
        let room = turns.0.capacity();
        for tag in 0..3 * FLYING_MAX as u32 {
            turns.push(tag % 3, Request { tag, op: Op::Flush });
        }
        assert_eq!(turns.0.capacity(), room);
    }
}

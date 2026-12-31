//! What each cell pays of a poll that carried its turns (design D1 of
//! `count-turns`).

/// A turn sent, or a reply to one, in a poll.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Carried {
    pub cell: u32,
    /// What the kernel took to frame it, or to read it and answer.
    pub ns: u64,
    /// Its length on the link.
    pub bytes: u64,
}

/// A poll of the network card.
#[derive(Debug, Clone, Copy, Default)]
pub struct CardPoll {
    pub ns: u64,
    /// What one that moves no frame takes: nobody's.
    pub empty: u64,
    /// The frames it moved: the broker's, and all.
    pub frames: [u32; 2],
}

/// The cells that pay for `carried` and how much, in order: each its own
/// `ns`, and of the card's poll the part of its frames that were the broker's,
/// by its bytes. What a cell that is not `there` any more would pay, nobody
/// does.
pub fn charges(
    card: CardPoll,
    carried: &[Carried],
    there: impl Fn(u32) -> bool,
) -> impl Iterator<Item = (u32, u64)> {
    let part = |ns: u64, of: u64, all: u64| {
        // Never more than `ns`: `of` is at most `all`.
        (u128::from(ns) * u128::from(of) / u128::from(all.max(1))) as u64
    };
    let [ours, all] = card.frames.map(u64::from);
    let moved = part(card.ns.saturating_sub(card.empty), ours.min(all), all);
    let bytes = carried.iter().map(|c| c.bytes).sum();
    carried
        .iter()
        .filter(move |c| there(c.cell))
        .map(move |c| (c.cell, c.ns + part(moved, c.bytes, bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn paid(card: CardPoll, carried: &[Carried], gone: Option<u32>) -> Vec<(u32, u64)> {
        charges(card, carried, |c| Some(c) != gone).collect()
    }

    const CARD: CardPoll = CardPoll {
        ns: 11_000,
        empty: 1_000,
        frames: [3, 4],
    };

    fn turn(cell: u32, ns: u64, bytes: u64) -> Carried {
        Carried { cell, ns, bytes }
    }

    #[test]
    fn a_cell_pays_its_own_work_and_its_bytes_of_the_card() {
        let turns = [turn(1, 100, 100), turn(2, 9_000, 400)];
        assert_eq!(paid(CARD, &turns, None), [(1, 1_600), (2, 15_000)]);
        let none = CardPoll {
            frames: [0, 4],
            ..CARD
        };
        assert_eq!(paid(none, &turns, None), [(1, 100), (2, 9_000)]);
    }

    #[test]
    fn what_an_ended_cell_would_pay_nobody_does() {
        let turns = [turn(1, 100, 100), turn(2, 9_000, 400)];
        assert_eq!(paid(CARD, &turns, Some(2)), [(1, 1_600)]);
        assert_eq!(paid(CARD, &turns[1..], Some(2)), []);
    }

    proptest! {
        #[test]
        fn no_more_is_charged_than_the_poll_took(
            ns in 0u64..1 << 40,
            empty in 0u64..1 << 40,
            frames in any::<[u32; 2]>(),
            turns in prop::collection::vec((0u32..4, 0u64..1 << 40, 0u64..1 << 40), 0..8),
        ) {
            let turns: Vec<_> = turns.iter().map(|&(c, ns, b)| turn(c, ns, b)).collect();
            let card = CardPoll { ns, empty, frames };
            let own: u64 = turns.iter().map(|c| c.ns).sum();
            let all: u64 = paid(card, &turns, None).iter().map(|c| c.1).sum();
            prop_assert!((own..=own + ns.saturating_sub(empty)).contains(&all));
        }
    }
}

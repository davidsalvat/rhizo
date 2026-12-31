//! Cells of sheets that nobody uses (design D10 of `add-cell-creator`):
//! suspended by `rhizo web` after the time their sheet says, and ended once
//! they have been so for as long as they may live. The kernel holds the end
//! of those that run.

use super::group;
use crate::audit;
use crate::client::Client;
use crate::state::Dir;
use rhizo_control::{Body, Error, Request, UsageInfo};
use serde_json::json;
use std::collections::BTreeMap;
use std::io::Write;
use std::time::{Duration, Instant};

/// The times of a sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Times {
    /// Without work, before it is suspended; `None`: it never is.
    pub unused: Option<Duration>,
    pub ends: Duration,
}

/// Less of a CPU than one part in this is no work.
const WORK: u128 = 100;
/// The longest between two looks, and the shortest.
const LOOK: Duration = Duration::from_secs(30);
const LEAST: Duration = Duration::from_secs(1);

/// Notes that `cell` was made from a sheet with `times`, for `rhizo web`: until
/// its VM ends.
pub fn note(dir: &Dir, cell: u32, times: Times) -> Result<(), String> {
    let Some(unused) = times.unused else {
        return Ok(());
    };
    let to = dir.sheets();
    let line = format!("{cell} {} {}\n", unused.as_millis(), times.ends.as_millis());
    // In one piece: another `rhizo` may write at once.
    (std::fs::OpenOptions::new().create(true).append(true))
        .open(&to)
        .and_then(|mut f| f.write_all(line.as_bytes()))
        .map_err(|e| format!("{}: {e}", to.display()))
}

/// Cell `to` is a copy that goes on in the place of `from`: it is noted with
/// the same times, if that one was.
pub fn goes_on(dir: &Dir, from: u32, to: u32) -> Result<(), String> {
    let text = std::fs::read_to_string(dir.sheets()).unwrap_or_default();
    let times = noted(&text).find(|(cell, _)| *cell == from);
    times.map_or(Ok(()), |(_, times)| note(dir, to, times))
}

/// The cells that `text` notes.
fn noted(text: &str) -> impl Iterator<Item = (u32, Times)> {
    text.lines().filter_map(|line| {
        let mut words = line.split(' ');
        let cell = words.next()?.parse().ok()?;
        let mut time = || Some(Duration::from_millis(words.next()?.parse().ok()?));
        let (unused, ends) = (Some(time()?), time()?);
        Some((cell, Times { unused, ends }))
    })
}

/// How a cell is found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Seen {
    /// With its CPU time since the kernel counts it, if it does.
    Runs(Option<u64>),
    Suspended,
}

impl Seen {
    fn of(u: &UsageInfo) -> Self {
        match u.open {
            Some(_) => Seen::Runs(u.cpu.map(|t| t.ns)),
            None => Seen::Suspended,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Do {
    Suspend,
    End,
}

/// A cell that is looked at from time to time.
#[derive(Debug)]
struct Watched {
    times: Times,
    /// When it last worked, or was seen first.
    worked: Instant,
    /// Its CPU time at the last look.
    last: Option<(Instant, u64)>,
    suspended: Option<Instant>,
}

impl Watched {
    fn new(times: Times, now: Instant) -> Self {
        Self {
            times,
            worked: now,
            last: None,
            suspended: None,
        }
    }

    /// What is to be done with it, found as `seen`.
    fn look(&mut self, seen: Seen, now: Instant) -> Option<Do> {
        let Seen::Runs(cpu) = seen else {
            self.last = None;
            let since = *self.suspended.get_or_insert(now);
            return (now - since >= self.times.ends).then_some(Do::End);
        };
        let woken = self.suspended.take().is_some();
        let works = match (self.last, cpu) {
            // Not known: it may.
            (_, None) | (None, _) => true,
            (Some((at, before)), Some(cpu)) => cpu
                .checked_sub(before)
                .is_none_or(|ns| u128::from(ns) * WORK >= (now - at).as_nanos()),
        };
        self.last = cpu.map(|cpu| (now, cpu));
        if works || woken {
            self.worked = now;
        }
        let unused = self.times.unused?;
        (now - self.worked >= unused).then_some(Do::Suspend)
    }
}

/// Looks at the cells noted in `dir`, for as long as `rhizo web` runs, and
/// tells of each that is suspended (true) or runs again, whoever did it.
pub fn keep(dir: &Dir, tell: impl Fn(u32, bool)) {
    let mut cells: BTreeMap<u32, Watched> = BTreeMap::new();
    // Those that ended, whose lines stay.
    let mut gone: Vec<u32> = Vec::new();
    let mut of = String::new();
    loop {
        // Without a VM there is nothing to look at.
        if let Ok(mut client) = Client::connect(dir) {
            // Another VM begins its numbers anew.
            let vm = group::vm(&client);
            if of != vm {
                cells.clear();
                gone.clear();
                of = vm;
            }
            let text = std::fs::read_to_string(dir.sheets()).unwrap_or_default();
            for (cell, times) in noted(&text).filter(|(cell, _)| !gone.contains(cell)) {
                let now = Instant::now();
                cells
                    .entry(cell)
                    .or_insert_with(|| Watched::new(times, now));
            }
            cells.retain(|&cell, watched| {
                let stays = look(&mut client, cell, watched, &tell);
                if !stays {
                    gone.push(cell);
                }
                stays
            });
        }
        std::thread::sleep(pause(cells.values().map(|w| w.times)));
    }
}

/// How long until the cells with `times` are looked at again: a part of the
/// shortest, as one is found unused up to a look late.
fn pause(times: impl Iterator<Item = Times>) -> Duration {
    let shortest = times.filter_map(|t| t.unused).min();
    shortest.map_or(LOOK, |t| (t / 8).clamp(LEAST, LOOK))
}

/// Looks at `cell`; whether it is still there.
fn look(client: &mut Client, cell: u32, of: &mut Watched, tell: &impl Fn(u32, bool)) -> bool {
    let reply = match client.attempt(&Request::Usage { from: 0, cell }) {
        Ok(Ok(reply)) => reply,
        // The VM ends, or does not answer: the next look says.
        Err(_) => return true,
        Ok(Err((why, _))) => return !matches!(why, Error::NoCell | Error::NotRunning),
    };
    let rows = match reply.body {
        Body::Part { body, .. } => *body,
        body => body,
    };
    let Body::Usage(rows) = rows else {
        return true;
    };
    let Some(usage) = rows.iter().find(|u| u.cell == cell) else {
        return false;
    };
    let was = of.suspended.is_some();
    let todo = of.look(Seen::of(usage), Instant::now());
    let request = match todo {
        None => None,
        Some(Do::Suspend) => Some(("suspended", Request::Suspend(cell))),
        Some(Do::End) => Some(("ended", Request::Kill(cell))),
    };
    if let Some((what, request)) = request {
        // One that cannot be is tried again at the next look.
        if client.call(&request).is_err() {
            return true;
        }
        let record = json!({ "kind": "unused", "cell": cell, "was": what });
        let _ = audit::append_host(&audit::dir(&client.dir.0), &record);
    }
    let is = of.suspended.is_some() || todo == Some(Do::Suspend);
    if todo == Some(Do::Suspend) {
        of.suspended = Some(Instant::now());
    }
    if was != is {
        tell(cell, is);
    }
    todo != Some(Do::End)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: Duration = Duration::from_secs(60);

    fn times(unused: u32, ends: u32) -> Times {
        let unused = Some(MINUTE * unused);
        let ends = MINUTE * ends;
        Times { unused, ends }
    }

    /// Spec `cell-creator`, "Cells nobody uses end": one that does nothing is
    /// suspended after its time and ended after the other, one that polls is
    /// neither, and work or being woken starts the time again.
    #[test]
    fn a_cell_nobody_uses_is_suspended_and_then_ended() {
        let start = Instant::now();
        let at = |minutes: u32| start + MINUTE * minutes;
        let ns = |time: Duration| time.as_nanos() as u64;
        let mut cell = Watched::new(times(10, 30), start);
        // It is not known before the second look what it does.
        assert_eq!(cell.look(Seen::Runs(None), at(1)), None);
        assert_eq!(cell.look(Seen::Runs(Some(0)), at(2)), None);
        // A hundredth of a CPU is work.
        let worked = ns(MINUTE) / 100;
        assert_eq!(cell.look(Seen::Runs(Some(worked)), at(3)), None);
        for m in 4..13 {
            let little = worked + u64::from(m);
            assert_eq!(cell.look(Seen::Runs(Some(little)), at(m)), None, "{m}");
        }
        let little = Seen::Runs(Some(worked + 20));
        assert_eq!(cell.look(little, at(13)), Some(Do::Suspend));
        // One that could not be is tried again.
        assert_eq!(cell.look(little, at(14)), Some(Do::Suspend));
        assert_eq!(cell.look(Seen::Suspended, at(15)), None);
        assert_eq!(cell.look(Seen::Suspended, at(44)), None);
        // Woken, both times start again, though the count goes on.
        assert_eq!(cell.look(little, at(46)), None);
        assert_eq!(cell.look(little, at(55)), None);
        assert_eq!(cell.look(little, at(56)), Some(Do::Suspend));
        assert_eq!(cell.look(Seen::Suspended, at(57)), None);
        assert_eq!(cell.look(Seen::Suspended, at(86)), None);
        assert_eq!(cell.look(Seen::Suspended, at(87)), Some(Do::End));

        // One that polls, and one that is always working.
        for part in [50, 1] {
            let mut cell = Watched::new(times(10, 30), start);
            for m in 0..200 {
                let cpu = Seen::Runs(Some(ns(MINUTE) / part * u64::from(m)));
                assert_eq!(cell.look(cpu, at(m)), None);
            }
        }
    }

    #[test]
    fn a_copy_has_the_times_of_its_origin() {
        let at = std::env::temp_dir().join(format!("rhizo-goes-on-{}", std::process::id()));
        std::fs::create_dir_all(&at).unwrap();
        let dir = Dir(at);
        goes_on(&dir, 7, 8).unwrap();
        assert!(!dir.sheets().exists(), "its origin is of no sheet");
        note(&dir, 7, times(10, 30)).unwrap();
        goes_on(&dir, 7, 8).unwrap();
        goes_on(&dir, 6, 9).unwrap();
        let text = std::fs::read_to_string(dir.sheets()).unwrap();
        let read: Vec<_> = noted(&text).collect();
        assert_eq!(read, [(7, times(10, 30)), (8, times(10, 30))]);
        let _ = std::fs::remove_dir_all(&dir.0);
    }

    #[test]
    fn what_is_noted_is_read_again() {
        let read: Vec<_> = noted("7 600000 1800000\nbroken\n9 1 \n8 60000 60000\n").collect();
        assert_eq!(read, [(7, times(10, 30)), (8, times(1, 1))]);
        assert_eq!(pause([times(10, 30)].into_iter()), LOOK);
        let short = Times {
            unused: Some(LEAST),
            ends: LOOK,
        };
        assert_eq!(pause([times(10, 30), short].into_iter()), LEAST);
        assert_eq!(pause(std::iter::empty()), LOOK);
    }
}

//! Tools that run in another cell (change `add-chat-tools`, design D2, D5
//! and D6): calls and their answers are messages on a channel. A snippet of
//! the model's may own that cell, so nothing that comes from it is trusted.

use crate::json::{self, Json};
use crate::tools::MESSAGE;
use std::fs;
use std::io::ErrorKind;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixDatagram;
use std::path::Path;
use std::time::{Duration, Instant};

/// How long a call may take.
const TIME: Duration = Duration::from_secs(20);
/// Messages that answer no call dropped during one.
const DROPPED: usize = 64;
/// How long the host may take to give a channel: it makes the cell first.
const CHANNEL: Duration = Duration::from_secs(10);
const CHANNELS: &str = "/run/rhizo/chan";

/// The channel with the greatest number but the one given, and its number.
type Newest = Box<dyn FnMut(u64) -> Option<(u64, UnixDatagram)>>;

pub struct Far {
    newest: Newest,
    channel: Option<UnixDatagram>,
    /// The number of the last channel used.
    number: u64,
    calls: u64,
    /// How long a call may take, and a channel to come.
    times: (Duration, Duration),
    /// The cell is of no use ([`Far::take_lost`]).
    lost: bool,
}

impl std::fmt::Debug for Far {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Far").field("number", &self.number).finish()
    }
}

/// Calls go to the newest channel `tools-K` that the host gave.
impl Default for Far {
    fn default() -> Self {
        Self::on(
            Box::new(|last| given(Path::new(CHANNELS), last)),
            TIME,
            CHANNEL,
        )
    }
}

impl Far {
    /// Calls go to the channels that `newest` gives.
    pub fn on(newest: Newest, call: Duration, channel: Duration) -> Self {
        Self {
            newest,
            channel: None,
            number: 0,
            calls: 0,
            times: (call, channel),
            lost: false,
        }
    }

    /// The number of the last channel used, if there is no cell behind it, or
    /// one that did not answer as it should, since the last look.
    pub fn take_lost(&mut self) -> Option<u64> {
        std::mem::take(&mut self.lost).then_some(self.number)
    }

    /// The answer to a call of `tool` with the members `args`, or an error.
    pub fn call(&mut self, tool: &str, args: &[(&str, Json)]) -> Result<Vec<u8>, Vec<u8>> {
        let id = self.calls + 1;
        let mut call = format!("{{\"id\": {id}, \"tool\": \"{tool}\"").into_bytes();
        for (name, value) in args {
            call.extend(format!(", \"{name}\": ").bytes());
            match value {
                Json::Text(t) => json::write_text(&mut call, t),
                other => other.write(&mut call),
            }
        }
        call.push(b'}');
        if call.len() > MESSAGE {
            let why = format!(
                "the call takes {} bytes as JSON and at most {MESSAGE} fit: \
                 write a long text in parts, with `append` for all but the first",
                call.len()
            );
            return Err(why.into());
        }
        // The host gives a new channel after a fork and with a new cell.
        if let Some((number, channel)) = (self.newest)(self.number) {
            (self.number, self.channel) = (number, Some(channel));
        }
        // All of it, a wait for a new channel included, ends by then.
        let until = Instant::now() + self.times.0 + self.times.1;
        // One that ended is found out here: a copy of this cell reads its
        // source's channels as ended. What was sent is never sent again.
        if !(self.channel.as_ref()).is_some_and(|c| sent(c, &call, until)) {
            self.wait_for_channel()?;
            if !(self.channel.as_ref()).is_some_and(|c| sent(c, &call, until)) {
                (self.channel, self.lost) = (None, true);
                return Err(b"the tools' cell is gone".into());
            }
        }
        self.calls = id;
        let answer = self.answer(id, until);
        if let Err(Gone(why)) = &answer {
            (self.channel, self.lost) = (None, true);
            let why = format!("{why}, and its variables and files are lost");
            return Err(why.into());
        }
        let Ok(answer) = answer else { unreachable!() };
        // The first call this cell answers, and not the agent's first.
        let new = id > 1 && matches!(answer.get("first"), Some(Json::Bool(true)));
        let note = match new {
            true => &b"[a new tools' cell: earlier variables and files are gone]\n"[..],
            false => b"",
        };
        let text = |name| answer.get(name).and_then(Json::text);
        match (text("output"), text("error")) {
            (Some(output), _) => Ok([note, output].concat()),
            (_, Some(error)) => Err([note, error].concat()),
            _ => Err([note, b"the tools' cell gave no result"].concat()),
        }
    }

    fn wait_for_channel(&mut self) -> Result<(), Vec<u8>> {
        let until = Instant::now() + self.times.1;
        loop {
            if let Some((number, channel)) = (self.newest)(self.number) {
                (self.number, self.channel) = (number, Some(channel));
                return Ok(());
            }
            if Instant::now() >= until {
                (self.channel, self.lost) = (None, true);
                return Err(
                    b"there is no tools' cell: `rhizo` gives one when it is attached".into(),
                );
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The answer to call `id`. The time counts from here, whatever comes, and
    /// ends at `until` at the latest.
    fn answer(&self, id: u64, until: Instant) -> Result<Json, Gone> {
        let Some(channel) = &self.channel else {
            return Err(Gone("the tools' cell ended".into()));
        };
        let number = id.to_string();
        let until = until.min(Instant::now() + self.times.0);
        let mut message = vec![0; MESSAGE + 1];
        let mut dropped = 0;
        while dropped < DROPPED {
            let left = until.saturating_duration_since(Instant::now());
            let late = || {
                let time = self.times.0.as_secs_f32();
                Gone(format!("the tools' cell did not answer in {time} seconds"))
            };
            if left.is_zero() {
                return Err(late());
            }
            let _ = channel.set_read_timeout(Some(left.max(Duration::from_millis(1))));
            let n = match channel.recv(&mut message) {
                Ok(n @ 1..) => n,
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    return Err(late());
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                _ => return Err(Gone("the tools' cell ended".into())),
            };
            if n <= MESSAGE
                && let Ok(answer) = json::parse(&message[..n])
                && matches!(answer.get("id"), Some(Json::Number(i)) if *i == number.as_bytes())
            {
                return Ok(answer);
            }
            dropped += 1;
        }
        Err(Gone("the tools' cell sent what nobody asked for".into()))
    }
}

/// Whether `call` went out, which a server that reads nothing holds up to
/// `until` at most.
fn sent(channel: &UnixDatagram, call: &[u8], until: Instant) -> bool {
    let left = until.saturating_duration_since(Instant::now());
    let time = left.max(Duration::from_millis(1));
    channel.set_write_timeout(Some(time)).is_ok() && channel.send(call).is_ok()
}

/// The cell is no use any more, and why.
struct Gone(String);

/// The newest channel `tools-K`, if `K` is not `last`. The entries of all
/// others go: each counts as a socket of this cell, and so do its copies'. So
/// any other that comes is new, a lower number too: the host does not see the
/// channels of a copy that `rhizo fork` made, and counts from 1 again there.
fn given(channels: &Path, last: u64) -> Option<(u64, UnixDatagram)> {
    let numbers = fs::read_dir(channels).ok()?.filter_map(|e| {
        let name = e.ok()?.file_name();
        name.to_str()?.strip_prefix("tools-")?.parse().ok()
    });
    let mut numbers: Vec<u64> = numbers.collect();
    numbers.sort_unstable();
    let number = *numbers.iter().rfind(|k| **k != last)?;
    for old in numbers.into_iter().filter(|k| *k != number) {
        let _ = fs::remove_file(channels.join(format!("tools-{old}")));
    }
    let path = channels.join(format!("tools-{number}"));
    let end = fs::File::options().read(true).write(true).open(path).ok()?;
    // An end of a channel is a socket that keeps messages apart, which is
    // all that is asked of it here.
    Some((number, OwnedFd::from(end).into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The host sees no channel of a copy that plain `rhizo fork` made, and
    /// counts from 1 again: any number but the last used is a new channel.
    #[test]
    fn a_channel_with_a_lower_number_is_new() {
        let dir = std::env::temp_dir().join(format!("rhizo-far-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let give = |number: u64| fs::write(dir.join(format!("tools-{number}")), b"").unwrap();
        let next = |last: u64| given(&dir, last).map(|(number, _)| number);
        let left = || fs::read_dir(&dir).unwrap().count();
        give(1);
        give(3);
        assert_eq!((next(0), left()), (Some(3), 1), "the older one is removed");
        assert_eq!(next(3), None);
        give(1);
        assert_eq!((next(3), left()), (Some(1), 1));
        assert_eq!(next(1), None);
        give(2);
        assert_eq!((next(1), left()), (Some(2), 1));
        fs::remove_dir_all(&dir).unwrap();
    }
}

//! One client's connection to the server of `rhizo up` (change
//! `separate-clients`): what the client has not read yet waits in a queue of
//! its own, so that it holds up neither the other clients nor the audit log.

use rhizo_control::{HEADER_LEN, MAGIC, MAX_OUTPUT, MAX_PAYLOAD, Message};
use std::collections::VecDeque;
use std::io::{ErrorKind, Write};
use std::net::Shutdown;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::thread;

/// Most bytes kept for a client that has not read them yet. Past them the
/// output of cells is lost, and the client told how much of it; past twice as
/// many, of the replies to its own requests, its connection ends.
pub const QUEUED: usize = 16 << 20;

/// The connection.
pub struct Peer {
    stream: UnixStream,
    queue: Mutex<Queue>,
}

#[derive(Default)]
struct Queue {
    /// What waits, in order; a thread writes them while there are any
    /// ([`Peer::drain`]).
    frames: VecDeque<Queued>,
    /// Their bytes.
    size: usize,
    /// Output lost since the last frame kept, by cell and by the version
    /// and identifier of the request that watches it.
    lost: Vec<((u32, u8, u32), usize)>,
    /// The client went: nothing more is taken.
    gone: bool,
}

struct Queued {
    bytes: Arc<Vec<u8>>,
    /// Where the bytes not written yet start.
    at: usize,
    /// The cell whose output it is, if it is a cell's.
    output: Option<u32>,
}

/// What takes the place of `n` bytes of output in what a client reads.
pub fn lost(n: usize) -> String {
    format!("\n[rhizo: {n} bytes of output lost, as this client reads too slowly]\n")
}

impl Queue {
    fn push(&mut self, bytes: Arc<Vec<u8>>, at: usize, output: Option<u32>) {
        self.size += bytes.len();
        self.frames.push_back(Queued { bytes, at, output });
    }

    /// Puts what was lost where it was lost.
    fn tell_lost(&mut self) {
        for ((cell, version, id), n) in std::mem::take(&mut self.lost) {
            let data = lost(n).into_bytes();
            let notice = Message::Output { cell, data }.encode_as(version, id);
            self.push(Arc::new(notice), 0, None);
        }
    }
}

impl Peer {
    pub fn new(stream: UnixStream) -> Arc<Self> {
        let queue = Mutex::default();
        Arc::new(Peer { stream, queue })
    }

    fn queue(&self) -> std::sync::MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Sends one frame, of a cell's `output` or not, without waiting for the
    /// client to read it. `false`: the client is gone, or left too much
    /// unread, or there is no thread to write to it: the frame was not sent.
    pub fn send(self: &Arc<Self>, bytes: &Arc<Vec<u8>>, output: Option<u32>) -> bool {
        let mut queue = self.queue();
        if queue.gone {
            return false;
        }
        if queue.frames.is_empty() {
            let sent = match self.send_now(bytes) {
                Ok(n) => n,
                Err(e) if e.kind() == ErrorKind::WouldBlock => 0,
                Err(_) => return false,
            };
            if sent < bytes.len() {
                let peer = Arc::clone(self);
                // It waits for the lock held here.
                let drain = thread::Builder::new().spawn(move || peer.drain());
                if drain.is_err() {
                    return false;
                }
                queue.push(Arc::clone(bytes), sent, output);
            }
            return true;
        }
        let size = queue.size + bytes.len();
        match output {
            Some(cell) if size > QUEUED => {
                let (version, id) = watch(bytes);
                let watch = (cell, version, id);
                match queue.lost.iter_mut().find(|(w, _)| *w == watch) {
                    Some((_, n)) => *n += payload(bytes),
                    None => queue.lost.push((watch, payload(bytes))),
                }
                return true;
            }
            _ if size > 2 * QUEUED => return false,
            _ => {}
        }
        queue.tell_lost();
        queue.push(Arc::clone(bytes), 0, output);
        true
    }

    /// Sends the bytes the socket takes at once, and says how many.
    fn send_now(&self, bytes: &[u8]) -> std::io::Result<usize> {
        // SAFETY: `bytes` is readable for its length, and the descriptor is
        // open while `self.stream` is.
        let n = unsafe {
            libc::send(
                self.stream.as_raw_fd(),
                bytes.as_ptr().cast(),
                bytes.len(),
                libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL,
            )
        };
        usize::try_from(n).map_err(|_| std::io::Error::last_os_error())
    }

    /// Writes the queue as the client reads, until it is empty. The last
    /// frame goes and the thread's end is decided under one lock: a frame
    /// that comes after finds the queue empty, and no other thread at it.
    fn drain(&self) {
        let mut queue = self.queue();
        while let Some(first) = queue.frames.front() {
            let (bytes, at) = (Arc::clone(&first.bytes), first.at);
            drop(queue);
            if (&self.stream).write_all(&bytes[at..]).is_err() {
                // Whoever reads its requests finds it gone.
                let _ = self.stream.shutdown(Shutdown::Both);
                return;
            }
            queue = self.queue();
            if queue.frames.pop_front().is_some() {
                queue.size -= bytes.len();
            }
            if queue.frames.is_empty() {
                queue.tell_lost();
            }
        }
    }

    /// Ends the connection. Returns the cells' output it never wrote, as
    /// frames in order.
    pub fn end(&self) -> Vec<(u32, Arc<Vec<u8>>)> {
        let mut queue = self.queue();
        queue.gone = true;
        queue.size = 0;
        let _ = self.stream.shutdown(Shutdown::Both);
        let frames = std::mem::take(&mut queue.frames).into_iter();
        frames.filter_map(|f| Some((f.output?, f.bytes))).collect()
    }
}

/// The version and the identifier in the header of the frame `bytes`.
fn watch(bytes: &[u8]) -> (u8, u32) {
    let header = &bytes[MAGIC.len()..];
    let id = header[2..6].try_into().expect("four bytes");
    (header[0], u32::from_le_bytes(id))
}

/// How much output the frame `bytes` of a cell's output carries.
fn payload(bytes: &[u8]) -> usize {
    bytes.len() - HEADER_LEN - (MAX_PAYLOAD - MAX_OUTPUT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::time::Duration;

    /// More comes at the very moment the queue empties, again and again: the
    /// client still reads every byte once, in order.
    #[test]
    fn a_queue_emptied_as_more_comes_keeps_the_order() {
        const FRAMES: usize = 1_000;
        const SIZE: usize = 16 << 10;
        let (mut client, ours) = UnixStream::pair().unwrap();
        let wait = Some(Duration::from_secs(20));
        client.set_read_timeout(wait).unwrap();
        // The socket holds less than a frame, so that each needs the queue.
        let holds: libc::c_int = 4 << 10;
        // SAFETY: `holds` is a readable `int` of the length given, and the
        // descriptor is open while `ours` is.
        let set = unsafe {
            libc::setsockopt(
                ours.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_SNDBUF,
                (&raw const holds).cast(),
                size_of_val(&holds) as libc::socklen_t,
            )
        };
        assert_eq!(set, 0);
        let peer = Peer::new(ours);
        let frame = |i: usize| vec![i as u8; SIZE];
        let reader = thread::spawn(move || {
            let mut got = vec![0; SIZE];
            (0..FRAMES).position(|i| client.read_exact(&mut got).is_err() || got != frame(i))
        });
        for i in 0..FRAMES {
            while !peer.queue().frames.is_empty() && !reader.is_finished() {
                std::hint::spin_loop();
            }
            peer.send(&Arc::new(frame(i)), None);
        }
        assert_eq!(reader.join().unwrap(), None, "the first frame read wrong");
    }
}

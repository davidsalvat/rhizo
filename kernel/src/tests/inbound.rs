//! Connections from the host to servers in cells (change `publish-ports`,
//! spec `networking`), as the control kernel makes them.

use super::*;
use crate::cell::{Inbound, Refusal, frame_waits, now_ns, read_frames};
use rhizo_cap::{HOST, Spec};
use rhizo_cell::quota::Quota;
use rhizo_control::{Decoder, End, Item, MAX_PIECE, Piece, Request};
use rhizo_sched::{PASS_NS, Pace, Turn};

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(connections_reach_their_cells_port_only),
    ktest_case!(a_connections_number_is_its_own_until_it_ends),
    ktest_case!(pieces_out_of_bounds_reset_their_connection),
    ktest_case!(a_client_that_reads_nothing_holds_one_window),
    ktest_case!(connections_survive_suspend_and_resume),
    ktest_case!(a_fork_does_not_take_the_connections),
    ktest_case!(what_a_cell_sent_arrives_after_its_end),
    ktest_case!(a_killed_cells_connections_are_reset),
    ktest_case!(a_connection_needs_room_in_the_cell),
    ktest_case!(a_full_queue_is_not_nobody),
    ktest_case!(a_cell_has_64_connections_at_most),
    ktest_case!(a_cell_that_closes_first_has_64_at_most),
    ktest_case!(a_piece_without_memory_lets_the_cells_run),
    ktest_case!(a_connection_wakes_a_parked_cell),
    ktest_case!(a_lost_host_resets_the_cells_side),
    ktest_case!(cells_run_five_times_as_long_as_their_bytes_move),
    ktest_case!(bytes_wait_only_while_a_cell_is_ready),
    ktest_case!(a_cell_with_a_cpu_of_its_own_does_not_hold_bytes),
    ktest_case!(a_cell_woken_by_a_pass_has_its_time),
    ktest_case!(a_cell_whose_sleep_ended_has_its_time),
    ktest_case!(cells_run_five_times_as_long_as_bytes_arrive),
    ktest_case!(a_pass_that_ends_inside_a_frame_says_its_time),
    ktest_case!(only_bytes_wait_for_the_cells),
    ktest_case!(moving_its_bytes_is_a_cells_cpu_time),
    ktest_case!(a_cell_that_sends_pays_from_its_cap, 30),
];

/// Bytes the host takes unread, and the cell's queue.
const WINDOW: usize = 256 << 10;

/// The host's side of one connection.
#[derive(Default)]
struct Client {
    number: u32,
    got: Vec<u8>,
    end: Option<End>,
    /// Bytes the kernel said the cell read.
    read: u32,
}

impl Client {
    /// Connection `number` to `port` of `cell`, once the cell listens.
    fn new(host: &mut Host, inbound: &mut Inbound, number: u32, cell: u32, port: u16) -> Self {
        let mut refused = Ok(());
        step_until(host, "a listening server", |h| {
            refused = inbound.connect(h, number, cell, port);
            !matches!(
                refused,
                Err(Refusal::Full | Refusal::Net(rhizo_net::Error::ConnRefused))
            )
        });
        assert_eq!(refused, Ok(()));
        Self {
            number,
            ..Self::default()
        }
    }

    /// A piece that says everything got so far was taken.
    fn piece(&self, data: &[u8], end: End) -> Piece {
        Piece {
            taken: self.got.len() as u32,
            end,
            data: data.to_vec(),
        }
    }

    /// Sends `data`; whether the kernel answers with a reset.
    fn send(&self, host: &mut Host, inbound: &mut Inbound, data: &[u8], end: End) -> bool {
        inbound.receive(host, self.number, &self.piece(data, end))
    }

    fn take(&mut self, piece: &Piece) {
        assert_eq!(self.end, None, "nothing comes after the end");
        assert!(piece.data.len() <= MAX_PIECE);
        self.got.extend_from_slice(&piece.data);
        self.read = piece.taken;
        self.end = (piece.end != End::Open).then_some(piece.end);
    }
}

/// Gives `clients` what `cell` has for them.
fn deliver(host: &mut Host, inbound: &mut Inbound, cell: u32, clients: &mut [&mut Client]) {
    while let Some((number, piece)) = inbound.next(host, cell, MAX_PIECE) {
        let c = clients.iter_mut().find(|c| c.number == number);
        c.expect("a client of this cell").take(&piece);
    }
}

/// Runs the cells, `client` taking all it gets, until `done`.
fn run_client(
    host: &mut Host,
    inbound: &mut Inbound,
    cell: u32,
    client: &mut Client,
    done: impl Fn(&Client) -> bool,
) {
    step_until(host, "a client", |h| {
        let before = client.got.len();
        deliver(h, inbound, cell, &mut [client]);
        if client.got.len() > before && client.end.is_none() {
            assert!(!client.send(h, inbound, b"", End::Open));
        }
        done(client)
    });
}

fn is_pattern(bytes: &[u8]) -> bool {
    bytes.iter().enumerate().all(|(i, &b)| b == (i % 251) as u8)
}

fn pattern(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i % 251) as u8).collect()
}

/// Ends the test: every socket went, the cells' included.
fn finish(mut host: Host, mut inbound: Inbound) {
    inbound.cut_all(&mut host);
    drop(host);
    assert_eq!(crate::cell::open_sockets(), 0);
}

/// Two cells that listen on the same port: each connection's bytes go to
/// its cell and come back from it, the end of the stream too, and the cell's
/// memory counts the kernel's end only meanwhile. The cell may hold a secret
/// afterwards.
fn connections_reach_their_cells_port_only() {
    let (mut host, mut inbound) = (Host::new(), Inbound::new());
    let a = spawn(&mut host, "server", &[b"7320", b"echo"]);
    let b = spawn(&mut host, "server", &[b"7320", b"echo"]);
    let mut to_a = Client::new(&mut host, &mut inbound, 1, a, 7320);
    let mut to_b = Client::new(&mut host, &mut inbound, 2, b, 7320);
    assert_eq!(
        inbound.connect(&mut host, 3, a, 7321),
        Err(Refusal::Net(rhizo_net::Error::ConnRefused)),
        "nobody listens there"
    );
    assert!(!to_a.send(&mut host, &mut inbound, b"for a", End::Open));
    assert!(!to_b.send(&mut host, &mut inbound, b"for b, longer", End::Shut));
    run_client(&mut host, &mut inbound, b, &mut to_b, |c| c.end.is_some());
    assert_eq!(
        (&to_b.got[..], to_b.end),
        (&b"for b, longer"[..], Some(End::Shut))
    );
    run_client(&mut host, &mut inbound, a, &mut to_a, |c| c.got.len() >= 5);
    assert_eq!((&to_a.got[..], to_a.end), (&b"for a"[..], None));
    let with = host.charged_heap(a).expect("live");
    assert!(!to_a.send(&mut host, &mut inbound, b"", End::Shut));
    run_client(&mut host, &mut inbound, a, &mut to_a, |c| c.end.is_some());
    assert_eq!(to_a.end, Some(End::Shut));
    let without = host.charged_heap(a).expect("live");
    assert!(
        with - without >= 2 * rhizo_net::SOCKET_BYTES,
        "both ends were counted: {with}, then {without}"
    );
    let snapshot = host.suspend(a).expect("live");
    assert!(snapshot.tree().exposed);
    host.drop_snapshot(&snapshot);
    crate::cell::close_parked(&snapshot);
    finish(host, inbound);
}

/// The host's request identifiers number the connections: a second one under
/// a number in use is refused and the first goes on, and frames that arrive
/// after a connection's end do nothing and get no answer.
fn a_connections_number_is_its_own_until_it_ends() {
    let (mut host, mut inbound) = (Host::new(), Inbound::new());
    let a = spawn(&mut host, "server", &[b"7320", b"echo"]);
    let b = spawn(&mut host, "server", &[b"7320", b"echo"]);
    let mut first = Client::new(&mut host, &mut inbound, 9, a, 7320);
    for cell in [a, b] {
        assert_eq!(
            inbound.connect(&mut host, 9, cell, 7320),
            Err(Refusal::NumberInUse)
        );
    }
    assert!(!first.send(&mut host, &mut inbound, b"first", End::Shut));
    run_client(&mut host, &mut inbound, a, &mut first, |c| c.end.is_some());
    assert_eq!(
        (&first.got[..], first.end),
        (&b"first"[..], Some(End::Shut))
    );
    let sockets = crate::cell::open_sockets();
    for end in [End::Open, End::Shut, End::Reset] {
        assert!(!first.send(&mut host, &mut inbound, b"late", end));
    }
    assert_eq!(inbound.next(&mut host, a, MAX_PIECE), None);
    assert_eq!(crate::cell::open_sockets(), sockets);
    // The number is free again, and what was late went nowhere.
    let mut second = Client::new(&mut host, &mut inbound, 9, b, 7320);
    assert!(!second.send(&mut host, &mut inbound, b"second", End::Shut));
    run_client(&mut host, &mut inbound, b, &mut second, |c| c.end.is_some());
    assert_eq!(second.got, b"second");
    finish(host, inbound);
}

/// More than the cell has room for, bytes after the end, and bytes taken
/// that were never sent reset the connection, which is said once; the cell
/// serves others.
fn pieces_out_of_bounds_reset_their_connection() {
    let (mut host, mut inbound) = (Host::new(), Inbound::new());
    let cell = spawn(&mut host, "server", &[b"7320", b"flood"]);
    let full = Client::new(&mut host, &mut inbound, 1, cell, 7320);
    let piece = [7; MAX_PIECE];
    for _ in 0..WINDOW / MAX_PIECE {
        assert!(!full.send(&mut host, &mut inbound, &piece, End::Open));
    }
    assert!(full.send(&mut host, &mut inbound, b"1", End::Open));
    assert!(!full.send(&mut host, &mut inbound, b"1", End::Open), "once");

    let ended = Client::new(&mut host, &mut inbound, 2, cell, 7320);
    assert!(!ended.send(&mut host, &mut inbound, b"", End::Shut));
    assert!(!ended.send(&mut host, &mut inbound, b"", End::Shut));
    assert!(ended.send(&mut host, &mut inbound, b"1", End::Open));

    let ahead = Client::new(&mut host, &mut inbound, 3, cell, 7320);
    let ahead = Piece {
        taken: 1,
        ..ahead.piece(b"", End::Open)
    };
    assert!(inbound.receive(&mut host, 3, &ahead));

    let mut last = Client::new(&mut host, &mut inbound, 4, cell, 7320);
    run_client(&mut host, &mut inbound, cell, &mut last, |c| {
        c.got.len() > 2 * WINDOW
    });
    assert!(is_pattern(&last.got));
    assert_eq!(inbound.cells(), [cell]);
    finish(host, inbound);
}

/// A client that takes nothing is sent 256 KiB, and no more until it says it
/// took some; another of the same cell goes on meanwhile. Nothing is lost or
/// out of order.
fn a_client_that_reads_nothing_holds_one_window() {
    let (mut host, mut inbound) = (Host::new(), Inbound::new());
    let cell = spawn(&mut host, "server", &[b"7320", b"flood"]);
    let mut stuck = Client::new(&mut host, &mut inbound, 1, cell, 7320);
    let mut other = Client::new(&mut host, &mut inbound, 2, cell, 7320);
    step_until(&mut host, "the other client", |h| {
        deliver(h, &mut inbound, cell, &mut [&mut stuck, &mut other]);
        assert!(!other.send(h, &mut inbound, b"", End::Open));
        other.got.len() >= 8 * WINDOW
    });
    assert_eq!(stuck.got.len(), WINDOW);
    assert!(is_pattern(&other.got));
    assert!(!stuck.send(&mut host, &mut inbound, b"", End::Open));
    step_until(&mut host, "the client that took some", |h| {
        deliver(h, &mut inbound, cell, &mut [&mut stuck, &mut other]);
        stuck.got.len() == 2 * WINDOW
    });
    assert!(is_pattern(&stuck.got));
    finish(host, inbound);
}

/// A connection with bytes on the way both ways goes on over a suspend and a
/// resume, what the host sends meanwhile included, and no byte is lost. A
/// suspended cell takes no new one, and its memory counts the kernel's end
/// until the connection ends, once.
fn connections_survive_suspend_and_resume() {
    let (mut host, mut inbound) = (Host::new(), Inbound::new());
    let old = spawn(&mut host, "server", &[b"7320", b"echo"]);
    let mut client = Client::new(&mut host, &mut inbound, 1, old, 7320);
    let data = pattern(200_000);
    let (first, second) = data.split_at(100_000);
    for piece in first.chunks(MAX_PIECE) {
        assert!(!client.send(&mut host, &mut inbound, piece, End::Open));
    }
    step_until(&mut host, "some bytes back", |_| inbound.is_ready(old));
    let snapshot = host.suspend(old).expect("live");
    assert_eq!(
        inbound.connect(&mut host, 2, old, 7320),
        Err(Refusal::NotRunning)
    );
    deliver(&mut host, &mut inbound, old, &mut [&mut client]);
    for piece in second.chunks(MAX_PIECE) {
        assert!(!client.send(&mut host, &mut inbound, piece, End::Open));
    }
    let cell = host
        .resume(snapshot, Resume::Lazy, true, true)
        .expect("resume");
    inbound.resumed(old, cell);
    assert_eq!((inbound.cell(1), inbound.cell(2)), (Some(cell), None));
    run_client(&mut host, &mut inbound, cell, &mut client, |c| {
        c.got.len() == data.len()
    });
    assert!(client.got == data, "every byte, in order");
    let with = host.charged_heap(cell).expect("live");
    assert!(!client.send(&mut host, &mut inbound, b"", End::Shut));
    run_client(&mut host, &mut inbound, cell, &mut client, |c| {
        c.end.is_some()
    });
    assert_eq!(client.end, Some(End::Shut));
    let without = host.charged_heap(cell).expect("live");
    assert_eq!(with - without, 2 * rhizo_net::SOCKET_BYTES);
    finish(host, inbound);
}

/// A connection stays with the cell that has it: a fork of the cell reads
/// its copy as reset, serves connections of its own, and what the two send
/// does not mix.
fn a_fork_does_not_take_the_connections() {
    let (mut host, mut inbound) = (Host::new(), Inbound::new());
    let cell = spawn(&mut host, "server", &[b"7320", b"echo"]);
    let mut client = Client::new(&mut host, &mut inbound, 1, cell, 7320);
    assert!(!client.send(&mut host, &mut inbound, b"before", End::Open));
    run_client(&mut host, &mut inbound, cell, &mut client, |c| {
        c.got.len() == 6
    });
    let child = host.fork(cell, 1).expect("fork")[0];
    let mut own = Client::new(&mut host, &mut inbound, 2, child, 7320);
    assert!(!own.send(&mut host, &mut inbound, b"the child's", End::Open));
    assert!(!client.send(&mut host, &mut inbound, b", after", End::Open));
    run_client(&mut host, &mut inbound, child, &mut own, |c| {
        c.got.len() == 11
    });
    run_client(&mut host, &mut inbound, cell, &mut client, |c| {
        c.got.len() == 13
    });
    assert_eq!(own.got, b"the child's");
    assert_eq!(client.got, b"before, after");
    assert!(host.kill(child));
    let ended = inbound.ended(&mut host, child, false);
    assert_eq!(ended.len(), 1);
    assert_eq!((ended[0].0, ended[0].1.end), (2, End::Reset));
    assert!(!client.send(&mut host, &mut inbound, b"", End::Shut));
    run_client(&mut host, &mut inbound, cell, &mut client, |c| {
        c.end.is_some()
    });
    assert_eq!((client.got.len(), client.end), (13, Some(End::Shut)));
    finish(host, inbound);
}

/// A cell that exits leaves what it sent to arrive, with the end of the
/// stream after it; what the client sends then is answered with a reset.
fn what_a_cell_sent_arrives_after_its_end() {
    let (mut host, mut inbound) = (Host::new(), Inbound::new());
    let cell = spawn(&mut host, "server", &[b"7320", b"send", b"200000"]);
    let mut client = Client::new(&mut host, &mut inbound, 1, cell, 7320);
    step_until(&mut host, "the cell's end", |h| h.finished(cell).is_some());
    assert_eq!(ended(&host, cell).0, Ending::Exit(0));
    assert_eq!(inbound.ended(&mut host, cell, true), []);
    assert_eq!(inbound.cells(), [cell]);
    deliver(&mut host, &mut inbound, cell, &mut [&mut client]);
    assert_eq!(client.end, Some(End::Shut));
    assert!(client.got == pattern(200_000), "all it sent");
    assert_eq!(crate::cell::open_sockets(), 0);
    assert!(!client.send(&mut host, &mut inbound, b"", End::Open));
    assert!(client.send(&mut host, &mut inbound, b"more", End::Open));
    assert!(!client.send(&mut host, &mut inbound, b"more", End::Open));
    finish(host, inbound);
}

/// The connections of a cell that is killed, running or suspended, are
/// reset: what came of them never passes for all of it.
fn a_killed_cells_connections_are_reset() {
    let (mut host, mut inbound) = (Host::new(), Inbound::new());
    for suspended in [false, true] {
        let cell = spawn(&mut host, "server", &[b"7320", b"flood"]);
        let client = Client::new(&mut host, &mut inbound, 1, cell, 7320);
        step_until(&mut host, "some bytes", |_| inbound.ready() == [cell]);
        if suspended {
            let snapshot = host.suspend(cell).expect("live");
            crate::cell::close_parked(&snapshot);
            host.drop_snapshot(&snapshot);
        } else {
            assert!(host.kill(cell));
        }
        let ended = inbound.ended(&mut host, cell, false);
        assert_eq!(ended.len(), 1);
        assert_eq!((ended[0].0, ended[0].1.end), (1, End::Reset));
        assert_eq!(inbound.cells(), []);
        assert!(!client.send(&mut host, &mut inbound, b"late", End::Open));
        assert_eq!(crate::cell::open_sockets(), 0);
    }
    finish(host, inbound);
}

/// A cell whose memory limit leaves no room for the kernel's end refuses the
/// connection and keeps nothing of it; with room it serves.
fn a_connection_needs_room_in_the_cell() {
    let (mut host, mut inbound) = (Host::new(), Inbound::new());
    let cell = spawn(&mut host, "server", &[b"7320", b"echo"]);
    let mut client = Client::new(&mut host, &mut inbound, 1, cell, 7320);
    let before = (
        host.charged_heap(cell).expect("live"),
        crate::cell::open_sockets(),
    );
    let limit = |memory| Quota {
        memory,
        ..Quota::NONE
    };
    // Less than it has already: it keeps that and takes nothing more.
    assert!(host.set_quota(cell, limit(64 << 10)));
    assert_eq!(
        inbound.connect(&mut host, 2, cell, 7320),
        Err(Refusal::NoRoom)
    );
    let after = (
        host.charged_heap(cell).expect("live"),
        crate::cell::open_sockets(),
    );
    assert_eq!(after, before);
    assert!(host.set_quota(cell, limit(8 << 20)));
    assert!(!client.send(&mut host, &mut inbound, b"old", End::Open));
    let mut new = Client::new(&mut host, &mut inbound, 2, cell, 7320);
    assert!(!new.send(&mut host, &mut inbound, b"new", End::Open));
    step_until(&mut host, "both", |h| {
        deliver(h, &mut inbound, cell, &mut [&mut client, &mut new]);
        (&client.got[..], &new.got[..]) == (b"old", b"new")
    });
    finish(host, inbound);
}

/// A connection its listener has no room for is told from one nobody listens
/// for, leaves nothing behind, and is taken once the cell accepted others.
fn a_full_queue_is_not_nobody() {
    let (mut host, mut inbound) = (Host::new(), Inbound::new());
    let cell = spawn(&mut host, "server", &[b"7320", b"echo", b"few"]);
    Client::new(&mut host, &mut inbound, 1, cell, 7320);
    let nobody = Refusal::Net(rhizo_net::Error::ConnRefused);
    assert_eq!(inbound.connect(&mut host, 2, cell, 7321), Err(nobody));
    // No cell runs meanwhile: its queue of five takes one more, as Linux's.
    let mut number = 1;
    let refused = loop {
        let before = (host.charged_heap(cell), crate::cell::open_sockets());
        number += 1;
        assert!(number < 10, "its queue has no end");
        if let Err(e) = inbound.connect(&mut host, number, cell, 7320) {
            let after = (host.charged_heap(cell), crate::cell::open_sockets());
            assert_eq!(after, before);
            break e;
        }
    };
    assert_eq!(refused, Refusal::Full);
    let mut late = Client::new(&mut host, &mut inbound, number, cell, 7320);
    assert!(!late.send(&mut host, &mut inbound, b"late", End::Open));
    run_client(&mut host, &mut inbound, cell, &mut late, |c| {
        c.got == b"late"
    });
    finish(host, inbound);
}

/// The 65th connection of a cell is refused, another cell's is not, and one
/// that ends makes room.
fn a_cell_has_64_connections_at_most() {
    let (mut host, mut inbound) = (Host::new(), Inbound::new());
    let cell = spawn(&mut host, "server", &[b"7320", b"echo"]);
    let other = spawn(&mut host, "server", &[b"7320", b"echo"]);
    let mut clients: Vec<Client> = Vec::new();
    for number in 1..=64 {
        let mut c = Client::new(&mut host, &mut inbound, number, cell, 7320);
        assert!(!c.send(&mut host, &mut inbound, b"hi", End::Open));
        run_client(&mut host, &mut inbound, cell, &mut c, |c| c.got.len() == 2);
        clients.push(c);
    }
    assert_eq!(
        inbound.connect(&mut host, 65, cell, 7320),
        Err(Refusal::TooMany)
    );
    Client::new(&mut host, &mut inbound, 66, other, 7320);
    let mut first = clients.remove(0);
    assert!(!first.send(&mut host, &mut inbound, b"", End::Shut));
    run_client(&mut host, &mut inbound, cell, &mut first, |c| {
        c.end.is_some()
    });
    Client::new(&mut host, &mut inbound, 65, cell, 7320);
    finish(host, inbound);
}

/// Connections their cell closed and their clients did not count for it
/// still: it cannot fill the places of every other cell with them.
fn a_cell_that_closes_first_has_64_at_most() {
    let (mut host, mut inbound) = (Host::new(), Inbound::new());
    let cell = spawn(&mut host, "server", &[b"7320", b"shut"]);
    let other = spawn(&mut host, "server", &[b"7320", b"echo"]);
    let mut clients: Vec<Client> = Vec::new();
    for number in 1..=64 {
        let mut c = Client::new(&mut host, &mut inbound, number, cell, 7320);
        run_client(&mut host, &mut inbound, cell, &mut c, |c| c.end.is_some());
        assert_eq!(c.end, Some(End::Shut));
        clients.push(c);
    }
    assert_eq!(
        inbound.connect(&mut host, 65, cell, 7320),
        Err(Refusal::TooMany)
    );
    Client::new(&mut host, &mut inbound, 66, other, 7320);
    assert!(!clients[0].send(&mut host, &mut inbound, b"", End::Shut));
    Client::new(&mut host, &mut inbound, 65, cell, 7320);
    finish(host, inbound);
}

/// Bytes the kernel has no memory to send wait, and do not stop the host
/// from running cells, which may give some back; then they arrive.
fn a_piece_without_memory_lets_the_cells_run() {
    let (mut host, mut inbound) = (Host::new(), Inbound::new());
    let cell = spawn(&mut host, "server", &[b"7320", b"flood"]);
    let mut client = Client::new(&mut host, &mut inbound, 1, cell, 7320);
    step_until(&mut host, "a whole piece", |_| inbound.is_ready(cell));
    // Every frame, then every free block of the heap a piece fits in; the
    // list's own room is taken before.
    let mut blocks: Vec<Vec<u8>> = Vec::with_capacity(4096);
    super::fork::short_of_frames(0, || {
        while blocks.len() < blocks.capacity() {
            let mut block = Vec::new();
            if block.try_reserve_exact(MAX_PIECE).is_err() {
                break;
            }
            blocks.push(block);
        }
        assert!(inbound.next(&mut host, cell, MAX_PIECE).is_none());
        assert!(!inbound.is_ready(cell), "nothing to stop the cells for");
        blocks.clear();
    });
    assert_eq!(inbound.ready(), [cell], "asked again at the next turn");
    deliver(&mut host, &mut inbound, cell, &mut [&mut client]);
    assert!(!client.got.is_empty() && is_pattern(&client.got));
    finish(host, inbound);
}

/// A server parked while it waits for a connection wakes for the host's, as
/// for one from its own cell.
fn a_connection_wakes_a_parked_cell() {
    let (mut host, mut inbound) = (Host::new(), Inbound::new());
    let cell = spawn(&mut host, "server", &[b"7320", b"echo"]);
    super::density::park_when_waiting(&mut host, cell);
    let mut client = Client::new(&mut host, &mut inbound, 1, cell, 7320);
    assert!(!client.send(&mut host, &mut inbound, b"up?", End::Open));
    run_client(&mut host, &mut inbound, cell, &mut client, |c| {
        c.got.len() == 3
    });
    super::density::park_when_waiting(&mut host, cell);
    assert!(!client.send(&mut host, &mut inbound, b"yes", End::Open));
    run_client(&mut host, &mut inbound, cell, &mut client, |c| {
        c.got.len() == 6
    });
    assert_eq!(client.got, b"up?yes");
    finish(host, inbound);
}

/// When the host's link is lost, the cells' ends read as reset, not as
/// ended: what they got may be a part. The cell serves on.
fn a_lost_host_resets_the_cells_side() {
    let (mut host, mut inbound) = (Host::new(), Inbound::new());
    let cell = spawn(&mut host, "server", &[b"7320", b"echo", b"tell"]);
    let client = Client::new(&mut host, &mut inbound, 1, cell, 7320);
    assert!(!client.send(&mut host, &mut inbound, b"half a requ", End::Open));
    inbound.cut_all(&mut host);
    assert!(!client.send(&mut host, &mut inbound, b"est", End::Open));
    step_until(&mut host, "the cell's side", |h| {
        h.output(cell) == Some(b"listening\nreset\n")
    });
    let mut next = Client::new(&mut host, &mut inbound, 1, cell, 7320);
    assert!(!next.send(&mut host, &mut inbound, b"whole", End::Shut));
    run_client(&mut host, &mut inbound, cell, &mut next, |c| {
        c.end.is_some()
    });
    assert_eq!(next.got, b"whole");
    finish(host, inbound);
}

/// Starts a cell that computes for each CPU, so that one is always ready for
/// the boot CPU while it runs none itself.
fn spin_everywhere(host: &mut Host) -> Vec<u32> {
    (0..crate::smp::count())
        .map(|_| spawn(host, "spin", &[]))
        .collect()
}

/// A cell sends without end to a client that takes everything at once, and
/// others compute. However soon the first has more, the cells had the CPU
/// five times as long as its bytes took before they move again. Certain on
/// a slow machine too: it shows as longer passes, and those count.
fn cells_run_five_times_as_long_as_their_bytes_move() {
    let (mut host, mut inbound) = (Host::new(), Inbound::new());
    let cell = spawn(&mut host, "server", &[b"7320", b"flood"]);
    let mut client = Client::new(&mut host, &mut inbound, 1, cell, 7320);
    spin_everywhere(&mut host);
    let mut pace = Pace::new();
    let mut passes = 0;
    while passes < 20 {
        let before = client.got.len();
        let start = now_ns();
        let end = start + PASS_NS;
        while let Some((_, piece)) = inbound.next(&mut host, cell, MAX_PIECE) {
            client.take(&piece);
            assert!(!client.send(&mut host, &mut inbound, b"", End::Open));
            if now_ns() >= end {
                break;
            }
        }
        let took = now_ns() - start;
        passes += u32::from(client.got.len() > before);
        pace.moved(took);
        let from = now_ns();
        host.run_paced(&mut pace, &mut Turn::new(), |h, moves, _| {
            assert!(h.wants_cpu(), "a cell that computes is ready");
            moves && inbound.is_ready(cell)
        });
        assert!(now_ns() - from >= 5 * took, "the cells had their time");
    }
    finish(host, inbound);
}

/// While no cell is ready, bytes move whatever the cells are owed; asked
/// anew at each look, so one that becomes ready has its time.
fn bytes_wait_only_while_a_cell_is_ready() {
    let mut host = Host::new();
    // As the control kernel does: with nothing to run it looks again soon.
    host.look_every(Some(1_000_000));
    spawn(&mut host, "idle", &[]);
    step_until(&mut host, "a cell that sleeps", |h| !h.wants_cpu());
    let mut pace = Pace::new();
    pace.moved(3_600_000_000_000);
    host.run_paced(&mut pace, &mut Turn::new(), |_, moves, _| {
        assert!(moves, "no cell is ready");
        true
    });
    let spins = spin_everywhere(&mut host);
    let mut looks = 0;
    host.run_paced(&mut pace, &mut Turn::new(), |h, moves, _| {
        looks += 1;
        if looks == 4 {
            assert!(spins.iter().all(|&id| h.kill(id)));
            return false;
        }
        assert_eq!(moves, looks > 4, "look {looks}");
        moves
    });
}

/// While every ready cell has a CPU of its own, bytes move whatever the
/// cells are owed: the boot CPU moves them, and no exclusive set holds it.
fn a_cell_with_a_cpu_of_its_own_does_not_hold_bytes() {
    if crate::smp::count() < 4 {
        return;
    }
    let mut host = Host::new();
    let spin = spawn(&mut host, "spin", &[b"ms", b"3600000"]);
    let spec = Spec {
        cpus: 0b1100,
        ..Spec::default()
    };
    host.place(spin, HOST, spec, 0).expect("its set");
    host.look_every(Some(1_000_000));
    let mut pace = Pace::new();
    pace.moved(3_600_000_000_000);
    // Queued for its CPU at first, then computing on it.
    host.run_paced(&mut pace, &mut Turn::new(), |h, moves, _| {
        assert!(moves, "the boot CPU has nothing to run");
        h.take_output(spin).is_some_and(|o| !o.bytes.is_empty())
    });
    assert!(host.kill(spin));
}

/// A cell waits until its connection takes more. The pass that takes its
/// bytes makes it ready: no more bytes of anyone move until it had its time,
/// or a cell with more to send than a pass takes keeps it from running.
fn a_cell_woken_by_a_pass_has_its_time() {
    let (mut host, mut inbound) = (Host::new(), Inbound::new());
    let cell = spawn(&mut host, "server", &[b"7320", b"flood"]);
    let mut client = Client::new(&mut host, &mut inbound, 1, cell, 7320);
    step_until(&mut host, "a cell with all its bytes waiting", |h| {
        deliver(h, &mut inbound, cell, &mut [&mut client]);
        client.got.len() == WINDOW && !h.wants_cpu()
    });
    let mut pace = Pace::new();
    pace.moved(3_600_000_000_000);
    assert!(!client.send(&mut host, &mut inbound, b"", End::Open));
    deliver(&mut host, &mut inbound, cell, &mut [&mut client]);
    assert_eq!(client.got.len(), 2 * WINDOW);
    host.run_paced(&mut pace, &mut Turn::new(), |_, moves, _| {
        assert!(!moves, "the cell can send again");
        true
    });
    finish(host, inbound);
}

/// The only cell sleeps, and its sleep ends while bytes move and no CPU
/// takes a cell: they wait until it had its time.
fn a_cell_whose_sleep_ended_has_its_time() {
    let mut host = Host::new();
    let cell = spawn(&mut host, "sleeper", &[b"500"]);
    step_until(&mut host, "a cell that sleeps", |h| !h.wants_cpu());
    let mut pace = Pace::new();
    pace.moved(3_600_000_000_000);
    host.run_paced(&mut pace, &mut Turn::new(), |_, moves, _| {
        assert!(moves, "no cell is ready");
        true
    });
    let end = now_ns() + 500_000_000;
    while now_ns() < end {
        core::hint::spin_loop();
    }
    // Later another CPU may run it, and none is ready for this one.
    let mut first = true;
    host.run_paced(&mut pace, &mut Turn::new(), |h, moves, _| {
        assert!(!(first && moves), "its sleep ended");
        first = false;
        h.has_finished()
    });
    assert_eq!(ended(&host, cell).1, "slept ok\n");
}

/// A frame of the host with `len` bytes for a connection.
fn bytes_frame(len: usize) -> Vec<u8> {
    let piece = Piece {
        taken: 0,
        end: End::Open,
        data: pattern(len),
    };
    let connection = 1;
    Request::Bytes { connection, piece }.encode(connection)
}

/// The host sends bytes without end, and cells compute: they have the CPU
/// five times as long as the bytes took, and a pass of them ends. Now and
/// then this CPU stops after a frame's head, as one of a busy machine does:
/// that pass ends with no frame, and the next goes on with it.
fn cells_run_five_times_as_long_as_bytes_arrive() {
    let mut host = Host::new();
    spin_everywhere(&mut host);
    let frame = bytes_frame(MAX_PIECE);
    let (mut at, mut frames) = (0, 0);
    let mut link = |take: &mut dyn FnMut(u8) -> bool| {
        let head = at == 0;
        while take(frame[at]) {
            at = (at + 1) % frame.len();
        }
        at = (at + 1) % frame.len();
        frames += usize::from(head);
        if head && frames % 8 == 0 {
            let from = now_ns();
            while now_ns() - from < PASS_NS / 2 {
                core::hint::spin_loop();
            }
        }
    };
    let (mut decoder, mut items, mut pace) = (Decoder::new(), Vec::new(), Pace::new());
    let mut passes = 0;
    while passes < 20 {
        assert!(pace.is_due() && host.wants_cpu());
        let took = read_frames(&mut decoder, &mut items, &mut link, PASS_NS / 2, true);
        assert!(items.iter().all(Item::is_bytes));
        passes += usize::from(!items.is_empty());
        items.clear();
        pace.moved(took);
        let from = now_ns();
        host.run_paced(&mut pace, &mut Turn::new(), |_, moves, _| {
            frame_waits(&mut decoder, &mut items, &mut link, moves, true)
        });
        assert!(now_ns() - from >= 5 * took, "the cells had their time");
    }
}

/// A pass that ends inside a frame, whether after its head or in the middle
/// of its bytes, says how long it took, as the cells' time is counted by it.
fn a_pass_that_ends_inside_a_frame_says_its_time() {
    const SLOW_NS: u64 = PASS_NS / 5;
    let frame = bytes_frame(MAX_PIECE);
    // How many bytes come at a time, each time slowly.
    for piece in [1, 1000] {
        let (mut decoder, mut items) = (Decoder::new(), Vec::new());
        let mut left = frame.iter();
        let mut link = |take: &mut dyn FnMut(u8) -> bool| {
            let from = now_ns();
            while now_ns() - from < SLOW_NS {
                core::hint::spin_loop();
            }
            for &byte in left.by_ref().take(piece) {
                if !take(byte) {
                    break;
                }
            }
        };
        let from = now_ns();
        let took = read_frames(&mut decoder, &mut items, &mut link, PASS_NS / 2, true);
        let passed = now_ns() - from;
        assert!(items.is_empty() && decoder.in_bytes());
        assert!(
            took <= passed && took >= PASS_NS / 2,
            "{took} ns said of {passed}, {piece} bytes at a time"
        );
    }
}

/// While bytes wait for the cells to have their time, requests before them
/// are read at once, and stop the cells; those behind come after, whole.
fn only_bytes_wait_for_the_cells() {
    let mut host = Host::new();
    host.look_every(Some(1_000_000));
    spin_everywhere(&mut host);
    let sent = [
        Request::List.encode(1),
        bytes_frame(100),
        Request::List.encode(2),
    ]
    .concat();
    let mut left = sent.into_iter();
    let mut link = |take: &mut dyn FnMut(u8) -> bool| while left.next().is_some_and(&mut *take) {};
    let (mut decoder, mut items, mut pace) = (Decoder::new(), Vec::new(), Pace::new());
    pace.moved(3_600_000_000_000);
    let ids = |items: &[Item]| -> Vec<(u32, bool)> {
        let id = |i: &Item| match i {
            Item::Frame(f) => (f.id, i.is_bytes()),
            other => panic!("{other:?}"),
        };
        items.iter().map(id).collect()
    };
    host.run_paced(&mut pace, &mut Turn::new(), |_, moves, _| {
        assert!(!moves);
        frame_waits(&mut decoder, &mut items, &mut link, moves, true)
    });
    assert_eq!(ids(&items), [(1, false)]);
    items.clear();
    assert_eq!(
        read_frames(&mut decoder, &mut items, &mut link, 0, true),
        0,
        "nothing moved"
    );
    let mut looks = 0;
    host.run_paced(&mut pace, &mut Turn::new(), |_, moves, _| {
        looks += 1;
        assert!(!frame_waits(
            &mut decoder,
            &mut items,
            &mut link,
            moves,
            true
        ));
        looks == 3
    });
    assert!(items.is_empty());
    read_frames(&mut decoder, &mut items, &mut link, PASS_NS / 2, true);
    assert_eq!(ids(&items), [(1, true), (2, false)]);
}

/// What moving its bytes took counts in the time of a cell asked about, and
/// against its limit: past it, its next slice ends it. That of another is
/// as it was.
fn moving_its_bytes_is_a_cells_cpu_time() {
    const WORK: u64 = 3_600_000_000_000;
    let mut host = Host::new();
    let limited = spawn(&mut host, "spin", &[]);
    let quota = Quota {
        cpu_ns: WORK,
        ..Quota::DEFAULT
    };
    assert!(host.set_quota(limited, quota));
    let other = spawn(&mut host, "spin", &[]);
    assert_eq!(host.count_cpu(limited), None, "the first question");
    assert_eq!(host.count_cpu(other), None, "the first question");
    host.charge_moved(limited, WORK / 2);
    step_until(&mut host, "a slice of each", |h| {
        [limited, other].map(|id| h.count_cpu(id).is_some_and(|c| c.ns % (WORK / 2) > 0))
            == [true; 2]
    });
    assert!(host.finished(limited).is_none(), "half of its limit");
    assert!(host.count_cpu(limited).expect("counted").ns > WORK / 2);
    host.charge_moved(limited, WORK / 2);
    step_until(&mut host, "the end of its time", |h| {
        h.finished(limited).is_some()
    });
    assert_eq!(
        host.finished(limited).expect("ended").ending,
        Ending::OutOfCpu
    );
    assert!(host.count_cpu(other).expect("counted").ns < WORK / 2);
    assert!(host.kill(other));
}

/// Spec `published-ports`, "A capped cell that sends without end": a cell
/// with a CPU cap of three slices a period sends without end, and another
/// computes. A pass takes two slices, as if the way to the host were slow. The
/// passes are part of the first cell's time and so of its cap, which leaves it
/// that much less to send in, and the other gets as much time as the first
/// with its passes. By what the scheduler charged, and the cap by the clock
/// too, which a slow host only makes easier to keep.
fn a_cell_that_sends_pays_from_its_cap() {
    const PASSES: usize = 40;
    let (mut host, mut inbound) = (Host::new(), Inbound::new());
    let spin = spawn(&mut host, "spin", &[]);
    let cell = spawn(&mut host, "server", &[b"7320", b"flood"]);
    let capped = Spec {
        cpu_max: 300, // thousandths of a CPU
        ..Spec::default()
    };
    host.place(cell, HOST, capped, 0).expect("a cap");
    let client = Client::new(&mut host, &mut inbound, 1, cell, 7320);
    let charged = |host: &mut Host| [cell, spin].map(|id| host.charged_ns(id).expect("by weight"));
    let (before, start) = (charged(&mut host), now_ns());
    let (mut sent, mut moving) = (0, 0);
    for _ in 0..PASSES {
        let from = now_ns();
        while let Some((_, piece)) = inbound.next(&mut host, cell, MAX_PIECE) {
            sent += piece.data.len();
        }
        while now_ns() - from < 2 * rhizo_sched::SLICE_NS {
            core::hint::spin_loop();
        }
        let took = now_ns() - from;
        host.charge_moved(cell, took);
        moving += took;
        let taken = Piece {
            taken: sent as u32,
            end: End::Open,
            data: Vec::new(),
        };
        assert!(!inbound.receive(&mut host, client.number, &taken));
        host.run(|_| inbound.is_ready(cell));
    }
    let time = now_ns() - start;
    let after = charged(&mut host);
    let (paid, beside) = (after[0] - before[0], after[1] - before[1]);
    // A pass and the slice after it may end past a budget or a turn.
    let over = 2 * host.longest_slice_ns().expect("by weight");
    assert!(sent > 0, "it sent");
    assert!(paid > moving, "{paid} ns charged, {moving} ns moving");
    let most = super::shares::budgets(start, time, 300) + over;
    assert!(paid <= most, "{paid} ns charged in {time} ns, over {most}");
    assert!(beside + over >= paid, "{beside} ns beside {paid}");
    assert!(host.kill(spin));
    assert!(host.kill(cell));
    finish(host, inbound);
}

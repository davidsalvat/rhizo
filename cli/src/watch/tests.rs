use super::*;
use rhizo_control::{End, Piece, State};

fn frame(bytes: &[u8]) -> Frame {
    let mut d = Decoder::any_version();
    bytes
        .iter()
        .find_map(|&b| match d.push(b) {
            Some(Item::Frame(f)) => Some(f),
            _ => None,
        })
        .expect("one frame")
}

/// The relay's identifier of a client request it sent on.
fn sent(bytes: &[u8]) -> u32 {
    frame(bytes).id
}

const CELL: u32 = 5;

/// A relay to the kernel, clients 1 to 9
/// connected.
fn relay() -> Watches {
    let mut w = Watches::new();
    (1..10).for_each(|c| w.client(c));
    w
}

/// `client` asks for `request`; the relay's identifier for it.
fn ask(w: &mut Watches, client: Client, request: &Request) -> u32 {
    sent(
        &w.request(client, &frame(&request.encode(7)))
            .expect("relayed")
            .1,
    )
}

fn done(w: &mut Watches, id: u32) -> Vec<Out> {
    w.kernel(&frame(
        &Message::Done {
            ns: 1,
            body: Body::None,
        }
        .encode(id),
    ))
}

fn output(w: &mut Watches, id: u32, data: &[u8]) -> Vec<Out> {
    w.kernel(&frame(
        &Message::Output {
            cell: CELL,
            data: data.to_vec(),
        }
        .encode(id),
    ))
}

/// An accepted `output` of `CELL` by `client`.
fn attach(w: &mut Watches, client: Client) -> u32 {
    let id = ask(w, client, &Request::Output(CELL));
    done(w, id);
    id
}

/// The `unwatch`es among `out`: their identifier, the watch and cells.
fn unwatches(out: &[Out]) -> Vec<(u32, u32, Vec<u32>)> {
    out.iter()
        .filter_map(|o| match o {
            Out::Kernel(bytes) => {
                let f = frame(bytes);
                match Request::decode(&f) {
                    Ok(Request::Unwatch { id, cells }) => Some((f.id, id, cells)),
                    other => panic!("{other:?}"),
                }
            }
            Out::Client(..) | Out::Watch(..) => None,
        })
        .collect()
}

/// The output `out` writes to `client`, as the client reads it.
fn shown(out: &[Out], client: Client) -> Vec<Vec<u8>> {
    out.iter()
        .filter_map(|o| match o {
            Out::Client(c, bytes) | Out::Watch(c, _, bytes) if *c == client => {
                match Message::decode(&frame(bytes)) {
                    Ok(Message::Output { data, .. }) => Some(data),
                    _ => None,
                }
            }
            _ => None,
        })
        .collect()
}

/// A client that goes, and the kernel's `Done` for its `unwatch`.
fn leave(w: &mut Watches, client: Client) -> Vec<u32> {
    unwatches(&w.gone(client))
        .into_iter()
        .map(|(id, _, _)| id)
        .collect()
}

#[test]
fn a_gone_client_ends_its_watches_by_their_cells() {
    let mut w = relay();
    let watch = attach(&mut w, 1);
    let start = ask(
        &mut w,
        1,
        &Request::Fork {
            cell: 3,
            n: 2,
            placement: Default::default(),
            watch: true,
        },
    );
    w.kernel(&frame(
        &Message::Done {
            ns: 1,
            body: Body::Cells(vec![8, 9]),
        }
        .encode(start),
    ));
    let other = attach(&mut w, 2);
    let mut ended: Vec<_> = unwatches(&w.gone(1))
        .into_iter()
        .map(|(_, id, cells)| (id, cells))
        .collect();
    ended.sort();
    assert_eq!(ended, [(watch, vec![CELL]), (start, vec![8, 9])]);
    assert!(other != watch);
    // Gone once.
    assert!(w.gone(1).is_empty());
}

#[test]
fn a_watch_accepted_after_its_client_went_is_ended_then() {
    let mut w = relay();
    let id = ask(&mut w, 1, &Request::Output(CELL));
    assert!(w.gone(1).is_empty());
    let out = done(&mut w, id);
    assert_eq!(unwatches(&out).len(), 1);
    assert!(shown(&out, 1).is_empty());
    // A refused one makes no watch, and needs no unwatch.
    let id = ask(&mut w, 2, &Request::Output(CELL));
    w.gone(2);
    let failed = Message::Failed {
        ns: 1,
        error: Error::Invalid,
        message: Vec::new(),
    };
    assert!(w.kernel(&frame(&failed.encode(id))).is_empty());
}

/// The relay's own request: unscoped, so that it still ends the watch
/// once the scope's root ended or the cell moved out of the subtree.
#[test]
fn a_scoped_watch_is_ended_unscoped() {
    let mut w = relay();
    let scoped = Request::Scoped {
        root: 3,
        save: true,
        request: Box::new(Request::Output(CELL)),
    };
    let id = ask(&mut w, 1, &scoped);
    done(&mut w, id);
    let out = w.gone(1);
    let Out::Kernel(bytes) = &out[0] else {
        panic!("{out:?}")
    };
    assert_eq!(
        Request::decode(&frame(bytes)),
        Ok(Request::Unwatch {
            id,
            cells: vec![CELL]
        })
    );
}

/// A request read after its client went (the relay saw a failed write
/// first) is ended once the kernel accepts it.
#[test]
fn a_watch_asked_after_its_client_went_is_ended() {
    let mut w = relay();
    attach(&mut w, 1);
    assert_eq!(leave(&mut w, 1).len(), 1);
    let late = ask(&mut w, 1, &Request::Output(CELL));
    let out = done(&mut w, late);
    assert_eq!(
        unwatches(&out)
            .into_iter()
            .map(|(_, id, _)| id)
            .collect::<Vec<_>>(),
        [late]
    );
}

/// Rule 1: output a live watcher saw is not held; once the last live one
/// went, it is.
#[test]
fn output_is_held_only_when_no_live_watcher_saw_it() {
    let mut w = relay();
    let (gone, live) = (attach(&mut w, 1), attach(&mut w, 2));
    leave(&mut w, 1);
    assert!(output(&mut w, gone, b"seen").is_empty());
    assert_eq!(shown(&output(&mut w, live, b"seen"), 2), [b"seen"]);
    leave(&mut w, 2);
    output(&mut w, gone, b"after");
    output(&mut w, live, b"after");
    let next = ask(&mut w, 3, &Request::Output(CELL));
    assert_eq!(shown(&done(&mut w, next), 3), [b"after"]);
}

/// Rule 2: two gone watches hold each chunk once, also when the first
/// one's `unwatch` is done before the other's.
#[test]
fn two_gone_watches_hold_once() {
    let mut w = relay();
    let (first, second) = (attach(&mut w, 1), attach(&mut w, 2));
    let first_end = leave(&mut w, 1)[0];
    leave(&mut w, 2);
    output(&mut w, first, b"a");
    output(&mut w, second, b"a");
    done(&mut w, first_end);
    // The kernel listed only the second from here.
    output(&mut w, second, b"b");
    let next = ask(&mut w, 3, &Request::Output(CELL));
    // Held as one byte queue, it comes in one frame.
    assert_eq!(shown(&done(&mut w, next), 3), [b"ab"]);
}

/// Rule 3: held output goes right after the next accepted `output`'s
/// `Done`, once; a refused one gets nothing; a chunk after that `Done` is
/// the new watch's.
#[test]
fn held_output_goes_once_to_the_next_accepted_watch() {
    let mut w = relay();
    let gone = attach(&mut w, 1);
    leave(&mut w, 1);
    output(&mut w, gone, b"wrote");
    let refused = ask(&mut w, 2, &Request::Output(CELL));
    let failed = Message::Failed {
        ns: 1,
        error: Error::Invalid,
        message: Vec::new(),
    };
    let out = w.kernel(&frame(&failed.encode(refused)));
    assert!(shown(&out, 2).is_empty());
    let next = ask(&mut w, 3, &Request::Output(CELL));
    let out = done(&mut w, next);
    let Out::Client(3, bytes) = &out[0] else {
        panic!("{out:?}")
    };
    assert!(matches!(
        Message::decode(&frame(bytes)),
        Ok(Message::Done { .. })
    ));
    assert_eq!(frame(&out[1].bytes()).id, 7, "the client's identifier");
    assert_eq!(shown(&out, 3), [b"wrote"]);
    // Read after the new watch's `Done`: the kernel sent it there too.
    assert!(output(&mut w, gone, b"later").is_empty());
    let again = ask(&mut w, 4, &Request::Output(CELL));
    assert!(shown(&done(&mut w, again), 4).is_empty());
}

/// Output the relay could not write, its client gone, is held like
/// output on a gone route.
#[test]
fn output_a_gone_client_missed_is_held() {
    let mut w = relay();
    let watch = attach(&mut w, 1);
    let out = output(&mut w, watch, b"wrote");
    let [Out::Watch(1, chunk, bytes)] = &out[..] else {
        panic!("{out:?}")
    };
    assert_eq!(*chunk, Chunk::Copy(CELL));
    w.gone(1);
    w.missed(*chunk, bytes);
    let next = ask(&mut w, 2, &Request::Output(CELL));
    assert_eq!(shown(&done(&mut w, next), 2), [b"wrote"]);
}

/// A watch gone with its `unwatch` pending, then one that went but is
/// not seen gone yet: the first one's copy is not held, as the other
/// is live; the other's copy, not written, is.
#[test]
fn a_missed_copy_is_held_whichever_watch_went_first() {
    let mut w = relay();
    let (first, second) = (attach(&mut w, 1), attach(&mut w, 2));
    leave(&mut w, 1);
    assert!(output(&mut w, first, b"a").is_empty());
    let out = output(&mut w, second, b"a");
    let [Out::Watch(2, chunk, bytes)] = &out[..] else {
        panic!("{out:?}")
    };
    w.gone(2);
    w.missed(*chunk, bytes);
    let next = ask(&mut w, 3, &Request::Output(CELL));
    assert_eq!(shown(&done(&mut w, next), 3), [b"a"]);
}

/// Two live watches whose writes both fail, in turn: the chunk is held
/// once, when the last copy finds nobody live.
#[test]
fn copies_missed_in_turn_are_held_once() {
    let mut w = relay();
    let (first, second) = (attach(&mut w, 1), attach(&mut w, 2));
    for (client, watch) in [(1, first), (2, second)] {
        let out = output(&mut w, watch, b"a");
        let [Out::Watch(c, chunk, bytes)] = &out[..] else {
            panic!("{out:?}")
        };
        assert_eq!(*c, client);
        w.gone(client);
        w.missed(*chunk, bytes);
    }
    let next = ask(&mut w, 3, &Request::Output(CELL));
    assert_eq!(shown(&done(&mut w, next), 3), [b"a"]);
}

/// Held output given to a watch whose write fails was that watch's
/// alone: it is held again, for the next one.
#[test]
fn held_output_a_new_watch_missed_is_held_again() {
    let mut w = relay();
    let gone = attach(&mut w, 1);
    leave(&mut w, 1);
    output(&mut w, gone, b"wrote");
    let next = ask(&mut w, 2, &Request::Output(CELL));
    let out = done(&mut w, next);
    let Out::Watch(2, chunk, bytes) = &out[1] else {
        panic!("{out:?}")
    };
    assert_eq!(*chunk, Chunk::Held(CELL));
    w.gone(2);
    w.missed(*chunk, bytes);
    let last = ask(&mut w, 3, &Request::Output(CELL));
    assert_eq!(shown(&done(&mut w, last), 3), [b"wrote"]);
}

#[test]
fn an_end_on_a_gone_watch_is_not_held_and_ends_it() {
    let mut w = relay();
    let gone = attach(&mut w, 1);
    let end = leave(&mut w, 1)[0];
    output(&mut w, gone, b"last");
    let ended = Message::Ended {
        cell: CELL,
        signal: None,
        state: State::Exited(0),
    };
    assert!(w.kernel(&frame(&ended.encode(gone))).is_empty());
    assert!(done(&mut w, end).is_empty());
    let next = ask(&mut w, 2, &Request::Output(CELL));
    assert_eq!(shown(&done(&mut w, next), 2), [b"last"]);
}

#[test]
fn held_output_is_bounded_per_cell_and_in_all() {
    let mut w = relay();
    let gone = attach(&mut w, 1);
    leave(&mut w, 1);
    let chunk = vec![1u8; 300 << 10];
    for _ in 0..4 {
        output(&mut w, gone, &chunk);
    }
    assert_eq!(w.total, HELD_PER_CELL);
    // 17 more cells of 1 MiB each: the oldest go whole.
    for cell in 100..117 {
        let client = Client::from(cell);
        w.client(client);
        let id = ask(&mut w, client, &Request::Output(cell));
        done(&mut w, id);
        let end = w.gone(client);
        assert_eq!(end.len(), 1);
        for _ in 0..4 {
            w.kernel(&frame(
                &Message::Output {
                    cell,
                    data: chunk.clone(),
                }
                .encode(id),
            ));
        }
    }
    assert!(w.total <= HELD, "{}", w.total);
    assert!(!w.held.contains_key(&CELL), "the oldest cell's went");
    assert!(w.held.contains_key(&116));
}

#[test]
fn a_forgotten_cell_drops_its_held_output() {
    let mut w = relay();
    let gone = attach(&mut w, 1);
    leave(&mut w, 1);
    output(&mut w, gone, b"x");
    // A kill after the cell ended forgets it.
    let ended = Message::Ended {
        cell: CELL,
        signal: None,
        state: State::Exited(0),
    };
    w.kernel(&frame(&ended.encode(gone)));
    let kill = ask(&mut w, 2, &Request::Kill(CELL));
    done(&mut w, kill);
    assert_eq!(w.total, 0);
    // And so does a `NoCell`.
    let mut w = relay();
    let gone = attach(&mut w, 1);
    leave(&mut w, 1);
    output(&mut w, gone, b"x");
    let next = ask(&mut w, 2, &Request::Output(CELL));
    let failed = Message::Failed {
        ns: 1,
        error: Error::NoCell,
        message: Vec::new(),
    };
    w.kernel(&frame(&failed.encode(next)));
    assert_eq!(w.total, 0);
}

#[test]
fn a_client_cannot_send_what_is_the_servers() {
    let mut w = relay();
    let scoped = |request| Request::Scoped {
        root: 1,
        save: true,
        request: Box::new(request),
    };
    let unwatch = Request::Unwatch {
        id: 1,
        cells: vec![CELL],
    };
    let connect = Request::Connect {
        cell: CELL,
        port: 80,
    };
    let bytes = Request::Bytes {
        connection: 1,
        piece: Piece {
            taken: 0,
            end: End::Open,
            data: b"x".to_vec(),
        },
    };
    for request in [
        unwatch.clone(),
        scoped(unwatch),
        connect.clone(),
        scoped(connect),
        bytes.clone(),
        scoped(bytes),
    ] {
        let refusal = w.request(1, &frame(&request.encode(7))).unwrap_err();
        let f = frame(&refusal);
        assert_eq!(f.id, 7);
        assert!(matches!(
            Message::decode(&f),
            Ok(Message::Failed {
                error: Error::Invalid,
                ..
            })
        ));
    }
}

/// The connection to the kernel ends (change `reconnect-the-server`): every
/// request in flight gets one error, and no late reply after it. A watch
/// ends with one too. Once connected again the kernel is told that they
/// ended, also of one whose acceptance was lost, and output for them goes to
/// the next watch.
#[test]
fn a_lost_connection_answers_every_request_once() {
    let mut w = relay();
    let list = ask(&mut w, 1, &Request::List);
    let watch = attach(&mut w, 2);
    let asked = ask(&mut w, 3, &Request::Output(CELL));
    let run = ask(
        &mut w,
        4,
        &Request::Run(rhizo_control::Run {
            watch: true,
            ..Default::default()
        }),
    );
    let told: Vec<Client> = w
        .lost()
        .into_iter()
        .map(|out| match out {
            Out::Client(c, bytes) => {
                let f = frame(&bytes);
                assert_eq!(f.id, 7);
                let message = Message::decode(&f).unwrap();
                assert!(matches!(message, Message::Failed { .. }), "{message:?}");
                c
            }
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(told, [1, 2, 3, 4]);
    assert_eq!(w.lost(), []);
    assert_eq!(done(&mut w, list), []);

    let ended = |out: Vec<Out>| -> Vec<Request> {
        out.iter()
            .map(|out| match out {
                Out::Kernel(bytes) => Request::decode(&frame(bytes)).unwrap(),
                other => panic!("{other:?}"),
            })
            .collect()
    };
    let unwatch = |id| Request::Unwatch {
        id,
        cells: vec![CELL],
    };
    let mut both = [watch, asked];
    both.sort_unstable();
    assert_eq!(ended(w.back()), both.map(unwatch));
    // Nothing is kept of `run`, which the kernel may never have seen. It had
    // accepted it, which its output shows.
    assert!(!w.routes.contains_key(&run));
    assert_eq!(ended(output(&mut w, run, b"kept")), [unwatch(run)]);
}

/// Output the kernel sent to a watch that ended with the connection goes to
/// the next one.
#[test]
fn output_after_a_lost_connection_is_kept() {
    let mut w = relay();
    let watch = attach(&mut w, 1);
    w.lost();
    output(&mut w, watch, b"kept");
    let ended: Vec<u32> = w
        .back()
        .iter()
        .map(|out| match out {
            Out::Kernel(bytes) => frame(bytes).id,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(done(&mut w, ended[0]), []);
    let next = ask(&mut w, 2, &Request::Output(CELL));
    let got = done(&mut w, next);
    let Out::Watch(2, Chunk::Held(CELL), bytes) = &got[1] else {
        panic!("{got:?}");
    };
    assert_eq!(
        Message::decode(&frame(bytes)),
        Ok(Message::Output {
            cell: CELL,
            data: b"kept".to_vec()
        })
    );
}

/// One byte queue a cell: a million one-byte chunks are held as 1 MiB.
#[test]
fn held_output_is_held_as_bytes() {
    let mut w = relay();
    let gone = attach(&mut w, 1);
    leave(&mut w, 1);
    for _ in 0..(HELD_PER_CELL + 10) {
        output(&mut w, gone, b"x");
    }
    assert_eq!(w.total, HELD_PER_CELL);
    assert!(w.held[&CELL].bytes.capacity() < 2 * HELD_PER_CELL + 64);
}

impl Out {
    fn bytes(&self) -> Vec<u8> {
        match self {
            Out::Client(_, b) | Out::Watch(_, _, b) | Out::Kernel(b) => b.clone(),
        }
    }
}

/// Scenario "The numbers wrap" of `published-ports`: after 4,294,967,295
/// requests, neither a connection's number nor an open watch's identifier is
/// given again.
#[test]
fn identifiers_in_use_are_skipped_when_the_count_wraps() {
    let mut w = relay();
    let number = w.number();
    let watch = attach(&mut w, 1);
    assert_eq!((number, watch), (1, 2));
    w.next = u32::MAX;
    assert_eq!(ask(&mut w, 1, &Request::List), u32::MAX);
    assert_eq!(ask(&mut w, 1, &Request::List), 3);
    w.free(number);
    w.next = u32::MAX;
    assert_eq!(w.number(), 1, "free again, and the list is not over");
}

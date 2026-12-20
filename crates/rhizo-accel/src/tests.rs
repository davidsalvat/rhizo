use crate::frame::{self, Failure, Header, Params, Reply, Request};
use crate::session::{self, SESSIONS_MAX, Sessions};
use crate::{Budget, Dtype, Layout, Rights, preimage};
use proptest::prelude::*;

const H: Header = Header { id: 7, domain: 3 };

fn rights() -> impl Strategy<Value = Rights> {
    (0..8u8).prop_map(|b| Rights::from_bits(b).unwrap())
}

fn budget() -> impl Strategy<Value = Budget> {
    (any::<u64>(), any::<u64>(), any::<u32>(), any::<u32>()).prop_map(
        |(mem, kv_host, time, sessions)| Budget {
            mem,
            kv_host,
            time,
            sessions,
        },
    )
}

fn request() -> impl Strategy<Value = Request> {
    prop_oneof![
        (any::<[u8; 32]>(), rights(), budget()).prop_map(|(model, rights, budget)| Request::Open {
            model,
            rights,
            budget
        }),
        (any::<u32>(), proptest::collection::vec(any::<u32>(), 0..40))
            .prop_map(|(session, tokens)| Request::Append { session, tokens }),
        (any::<u32>(), any::<u32>(), any::<u32>(), any::<u64>()).prop_map(
            |(session, max, temperature, seed)| {
                Request::Generate {
                    session,
                    params: Params {
                        max,
                        temperature,
                        seed,
                    },
                }
            }
        ),
        any::<u32>().prop_map(|session| Request::Close { session }),
    ]
}

fn failure() -> impl Strategy<Value = Failure> {
    prop_oneof![
        Just(Failure::NoModel),
        Just(Failure::OverBudget),
        Just(Failure::NoSession),
        Just(Failure::DeviceLost),
        Just(Failure::OutOfMemory),
        Just(Failure::Refused),
    ]
}

fn reply() -> impl Strategy<Value = Reply> {
    prop_oneof![
        any::<u32>().prop_map(|session| Reply::Opened { session }),
        (
            any::<u32>(),
            any::<bool>(),
            proptest::collection::vec(any::<u32>(), 0..40)
        )
            .prop_map(|(session, done, tokens)| Reply::Tokens {
                session,
                done,
                tokens
            }),
        (any::<u32>(), any::<u64>(), any::<u64>()).prop_map(|(session, mem, time_us)| {
            Reply::Charge {
                session,
                mem,
                time_us,
            }
        }),
        any::<u32>().prop_map(|session| Reply::Closed { session }),
        (any::<u32>(), failure()).prop_map(|(session, failure)| Reply::Failed { session, failure }),
    ]
}

proptest! {
    #[test]
    fn requests_round_trip(r in request(), id in any::<u32>(), domain in any::<u32>()) {
        let mut out = Vec::new();
        r.encode(Header { id, domain }, &mut out);
        prop_assert_eq!(Request::decode(&out), Ok((Header { id, domain }, r, out.len())));
    }

    #[test]
    fn replies_round_trip(r in reply(), id in any::<u32>(), domain in any::<u32>()) {
        let mut out = Vec::new();
        r.encode(Header { id, domain }, &mut out);
        prop_assert_eq!(Reply::decode(&out), Ok((Header { id, domain }, r, out.len())));
    }

    /// Decoding never panics on any bytes, and what it accepts it reads
    /// back the same.
    #[test]
    fn decoding_any_bytes_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..200)) {
        if let Ok((h, r, used)) = Request::decode(&bytes) {
            let mut again = Vec::new();
            r.encode(h, &mut again);
            prop_assert_eq!(&again[..], &bytes[..used]);
        }
        if let Ok((h, r, used)) = Reply::decode(&bytes) {
            let mut again = Vec::new();
            r.encode(h, &mut again);
            prop_assert_eq!(&again[..], &bytes[..used]);
        }
    }

    /// The same for valid frames with one byte changed or their end cut:
    /// bytes a decoder of random input rarely reaches.
    #[test]
    fn decoding_damaged_frames_never_panics(
        q in request(),
        p in reply(),
        at in any::<prop::sample::Index>(),
        byte in any::<u8>(),
        cut in any::<prop::sample::Index>(),
    ) {
        for mut bytes in [
            { let mut b = Vec::new(); q.encode(H, &mut b); b },
            { let mut b = Vec::new(); p.encode(H, &mut b); b },
        ] {
            let i = at.index(bytes.len());
            bytes[i] = byte;
            let _ = Request::decode(&bytes);
            let _ = Reply::decode(&bytes);
            let short = &bytes[..cut.index(bytes.len())];
            prop_assert!(Request::decode(short).is_err());
            prop_assert!(Reply::decode(short).is_err());
        }
    }
}

#[test]
fn frames_follow_one_another_on_a_stream() {
    let mut stream = Vec::new();
    Reply::Opened { session: 1 }.encode(H, &mut stream);
    Reply::Tokens {
        session: 1,
        done: true,
        tokens: vec![5, 6],
    }
    .encode(H, &mut stream);
    let (_, first, used) = Reply::decode(&stream).unwrap();
    assert_eq!(first, Reply::Opened { session: 1 });
    let (_, second, rest) = Reply::decode(&stream[used..]).unwrap();
    assert_eq!(used + rest, stream.len());
    assert!(matches!(second, Reply::Tokens { done: true, .. }));
}

#[test]
fn foreign_long_and_lying_frames_are_refused() {
    let mut ok = Vec::new();
    Request::Close { session: 2 }.encode(H, &mut ok);
    assert_eq!(
        Request::decode(&ok[..frame::HEADER_LEN - 1]),
        Err(frame::Error::Short)
    );
    let mut other = ok.clone();
    other[2] = frame::VERSION + 1;
    assert_eq!(Request::decode(&other), Err(frame::Error::Foreign));
    other = ok.clone();
    other[0] = b'Z';
    assert_eq!(Request::decode(&other), Err(frame::Error::Foreign));
    let mut long = ok.clone();
    long[12..16].copy_from_slice(&(frame::MAX_PAYLOAD as u32 + 1).to_le_bytes());
    assert_eq!(Request::decode(&long), Err(frame::Error::TooLong));
    // A request decoded as a reply, and a reply's kind as a request.
    assert_eq!(Reply::decode(&ok), Err(frame::Error::Malformed));
    // A count of four billion tokens in a frame of a few bytes: refused
    // before anything is allocated for them.
    let mut lying = Vec::new();
    Request::Append {
        session: 1,
        tokens: vec![9],
    }
    .encode(H, &mut lying);
    lying[20..24].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(Request::decode(&lying), Err(frame::Error::Malformed));
    // Bytes after the last field.
    let mut trailing = ok.clone();
    trailing.push(0);
    trailing[12..16].copy_from_slice(&5u32.to_le_bytes());
    assert_eq!(Request::decode(&trailing), Err(frame::Error::Malformed));
    // Rights no right has.
    let mut open = Vec::new();
    Request::Open {
        model: [1; 32],
        rights: Rights::INFER,
        budget: Budget::ZERO,
    }
    .encode(H, &mut open);
    open[frame::HEADER_LEN + 32] = 0x80;
    assert_eq!(Request::decode(&open), Err(frame::Error::Malformed));
}

/// The bytes hashed into a fingerprint are fixed (every broker must hash
/// the same), and every field of the layout changes them.
#[test]
fn fingerprint_preimage_is_fixed_and_covers_the_layout() {
    let layout = Layout {
        layers: 32,
        kv_heads: 8,
        head_dim: 128,
        dtype: Dtype::F16,
        rope_theta: 10_000f32.to_bits(),
    };
    let base = preimage(&[1; 32], &[2; 32], &layout);
    assert_eq!(&base[..16], b"rhizo-model/v1\0\0");
    assert_eq!(&base[16..48], &[1; 32]);
    assert_eq!(&base[48..80], &[2; 32]);
    assert_eq!(
        &base[80..],
        &[32, 0, 8, 0, 128, 0, 2, 0x00, 0x40, 0x1c, 0x46]
    );
    let variants = [
        preimage(&[3; 32], &[2; 32], &layout),
        preimage(&[1; 32], &[3; 32], &layout),
        preimage(
            &[1; 32],
            &[2; 32],
            &Layout {
                layers: 33,
                ..layout
            },
        ),
        preimage(
            &[1; 32],
            &[2; 32],
            &Layout {
                kv_heads: 4,
                ..layout
            },
        ),
        preimage(
            &[1; 32],
            &[2; 32],
            &Layout {
                head_dim: 64,
                ..layout
            },
        ),
        preimage(
            &[1; 32],
            &[2; 32],
            &Layout {
                dtype: Dtype::Q8_0,
                ..layout
            },
        ),
        preimage(
            &[1; 32],
            &[2; 32],
            &Layout {
                rope_theta: 500_000f32.to_bits(),
                ..layout
            },
        ),
    ];
    for v in variants {
        assert_ne!(v, base);
    }
}

#[test]
fn rights_only_from_known_bits() {
    assert_eq!(Rights::from_bits(0b111), Some(Rights::ALL));
    assert_eq!(Rights::from_bits(0b1000), None);
    assert!(Rights::ALL.contains(Rights::INFER.union(Rights::STATS)));
    assert!(!Rights::INFER.contains(Rights::STATS));
}

const GIB: u64 = 1 << 30;

fn handle() -> Sessions {
    Sessions::new(
        Rights::INFER.union(Rights::STATS),
        Budget {
            mem: 2 * GIB,
            kv_host: GIB,
            time: 1000,
            sessions: 3,
        },
    )
}

#[test]
fn a_session_over_its_handle_changes_nothing() {
    let mut s = handle();
    let big = Budget {
        mem: 3 * GIB,
        ..Budget::ZERO
    };
    let before = s.clone();
    assert_eq!(
        s.open(1, Rights::INFER, big),
        Err(session::Error::OverBudget)
    );
    assert_eq!(
        s.open(1, Rights::COMPUTE, Budget::ZERO),
        Err(session::Error::Rights)
    );
    assert_eq!(
        s.open(1, Rights::NONE, Budget::ZERO),
        Err(session::Error::Rights)
    );
    assert_eq!(s, before);
    let one = s
        .open(
            1,
            Rights::INFER,
            Budget {
                mem: GIB,
                ..Budget::ZERO
            },
        )
        .unwrap();
    assert_eq!(s.left().mem, GIB);
    assert_eq!(s.left().sessions, 2);
    // Its fork takes as much again; a second fork finds no memory left.
    let two = s.fork(one, 2, Rights::INFER).unwrap();
    assert_eq!(
        s.fork(two, 2, Rights::INFER),
        Err(session::Error::OverBudget)
    );
    assert_eq!(
        s.fork(one, 2, Rights::STATS),
        Err(session::Error::Rights),
        "rights never grow"
    );
    assert_eq!(s.charge(two, GIB + 1), Err(session::Error::OverBudget));
    s.charge(two, GIB).unwrap();
    s.opened(two, 40).unwrap();
    assert_eq!(s.get(two).unwrap().broker, Some(40));
    s.close(one).unwrap();
    s.close(two).unwrap();
    assert_eq!(s.left(), handle().left(), "everything given back");
    assert_eq!(s.close(two), Err(session::Error::NoSession));
}

#[test]
fn a_handle_holds_at_most_sessions_max() {
    let mut s = Sessions::new(
        Rights::INFER,
        Budget {
            sessions: u32::MAX,
            ..Budget::ZERO
        },
    );
    for _ in 0..SESSIONS_MAX {
        s.open(1, Rights::INFER, Budget::ZERO).unwrap();
    }
    assert_eq!(
        s.open(1, Rights::INFER, Budget::ZERO),
        Err(session::Error::Full)
    );
    s.close(5).unwrap();
    assert_eq!(
        s.open(1, Rights::INFER, Budget::ZERO),
        Ok(5),
        "a free slot is reused"
    );
}

#[derive(Debug, Clone)]
enum Op {
    Open(Rights, Budget),
    Fork(u32, Rights),
    Close(u32),
    Charge(u32, u64),
}

fn small_budget() -> impl Strategy<Value = Budget> {
    (0..3 * GIB, 0..2 * GIB, 0..1500u32).prop_map(|(mem, kv_host, time)| Budget {
        mem,
        kv_host,
        time,
        sessions: 0,
    })
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        (rights(), small_budget()).prop_map(|(r, b)| Op::Open(r, b)),
        (0..6u32, rights()).prop_map(|(i, r)| Op::Fork(i, r)),
        (0..6u32).prop_map(Op::Close),
        (0..6u32, 0..3 * GIB).prop_map(|(i, m)| Op::Charge(i, m)),
    ]
}

proptest! {
    /// Whatever cells ask: the sessions' budgets and what the handle has
    /// left always add up to the handle's budget (so they never exceed
    /// it), every session's rights are the handle's or fewer, a fork's are
    /// its source's or fewer, a session's device memory stays within its
    /// budget, and a refused operation changes nothing.
    #[test]
    fn budgets_never_exceed_the_handle_and_rights_never_grow(ops in proptest::collection::vec(op(), 1..60)) {
        let mut s = handle();
        let total = s.left();
        let handle_rights = Rights::INFER.union(Rights::STATS);
        for op in ops {
            let before = s.clone();
            let done = match op {
                Op::Open(r, b) => s.open(9, r, b).map(drop),
                Op::Fork(i, r) => {
                    let source = s.get(i).map(|x| x.rights);
                    s.fork(i, 9, r).map(|id| {
                        let source = source.expect("forked an open session");
                        assert!(source.contains(s.get(id).unwrap().rights), "{op:?}");
                    })
                }
                Op::Close(i) => s.close(i).map(drop),
                Op::Charge(i, m) => s.charge(i, m),
            };
            if done.is_err() {
                prop_assert_eq!(&s, &before, "{:?} refused yet changed", op);
            }
            let mut sum = s.left();
            for (_, x) in s.iter() {
                prop_assert!(handle_rights.contains(x.rights));
                prop_assert!(x.rights != Rights::NONE);
                prop_assert!(x.mem <= x.budget.mem);
                sum = sum.plus(x.budget).expect("within the handle's range");
            }
            prop_assert_eq!(sum, total);
        }
    }
}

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
        (
            (any::<u32>(), proptest::collection::vec(any::<u32>(), 0..40)),
            (any::<u32>(), any::<u32>(), any::<u64>())
        )
            .prop_map(|((session, tokens), (max, temperature, seed))| {
                Request::Generate {
                    session,
                    tokens,
                    params: Params {
                        max,
                        temperature,
                        seed,
                    },
                }
            }),
        any::<u32>().prop_map(|session| Request::Close { session }),
        any::<u32>().prop_map(|session| Request::Fork { session }),
        any::<u32>().prop_map(|session| Request::Export { session }),
        (any::<u32>(), proptest::collection::vec(any::<u8>(), 0..80))
            .prop_map(|(session, block)| Request::Import { session, block }),
        any::<([u8; 16], [u8; 16])>().prop_map(|(boot, nonce)| Request::Hello { boot, nonce }),
        any::<[u8; 32]>().prop_map(|proof| Request::Prove { proof }),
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
        Just(Failure::Unavailable),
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
        any::<([u8; 16], [u8; 32])>().prop_map(|(nonce, proof)| Reply::Challenge { nonce, proof }),
        (any::<u32>(), any::<u64>())
            .prop_map(|(session, prefilled)| Reply::Forked { session, prefilled }),
        (any::<u32>(), failure()).prop_map(|(session, failure)| Reply::Failed { session, failure }),
        (
            any::<u32>(),
            any::<bool>(),
            proptest::collection::vec(any::<u8>(), 0..80)
        )
            .prop_map(|(session, done, block)| Reply::Exported {
                session,
                done,
                block
            }),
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

/// The fork of version 2 and its reply, byte for byte, in a frame of
/// version 5; a fork in an older frame is another protocol's.
#[test]
fn a_fork_and_its_reply_are_fixed() {
    let h = Header { id: 7, domain: 3 };
    let mut fork = Vec::new();
    Request::Fork { session: 9 }.encode(h, &mut fork);
    assert_eq!(
        fork,
        [
            b"RA".as_slice(),
            &[5, 5, 7, 0, 0, 0, 3, 0, 0, 0, 4, 0, 0, 0, 9, 0, 0, 0]
        ]
        .concat()
    );
    let mut forked = Vec::new();
    Reply::Forked {
        session: 10,
        prefilled: 0,
    }
    .encode(h, &mut forked);
    assert_eq!(forked[3], 0x86);
    assert_eq!(
        &forked[frame::HEADER_LEN..],
        &[10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
    );
    for older in [1, 2, 3, 4] {
        fork[2] = older;
        assert_eq!(Request::decode(&fork), Err(frame::Error::Foreign));
    }
    // A fork's payload is its session alone.
    let mut short = Vec::new();
    Request::Close { session: 9 }.encode(h, &mut short);
    short[3] = 0x05;
    short[12..16].copy_from_slice(&3u32.to_le_bytes());
    short.pop();
    assert_eq!(Request::decode(&short), Err(frame::Error::Malformed));
}

/// A turn of version 4 and the failure it adds, byte for byte.
#[test]
fn a_turn_and_its_failure_are_fixed() {
    let h = Header { id: 7, domain: 3 };
    let mut turn = Vec::new();
    Request::Generate {
        session: 9,
        tokens: vec![5, 6],
        params: Params {
            max: 8,
            temperature: 1,
            seed: 2,
        },
    }
    .encode(h, &mut turn);
    assert_eq!(turn[2..4], [5, 3]);
    let words: Vec<u32> = turn[frame::HEADER_LEN..]
        .chunks(4)
        .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
        .collect();
    assert_eq!(words, [9, 8, 1, 2, 0, 2, 5, 6]);
    let mut failed = Vec::new();
    let failure = Failure::Unavailable;
    Reply::Failed {
        session: 9,
        failure,
    }
    .encode(h, &mut failed);
    assert_eq!(failed[frame::HEADER_LEN..], [9, 0, 0, 0, 7, 0]);
}

proptest! {
    /// The most tokens [`frame::block_tokens`] gives make a frame that
    /// fits, and one more would not, unless a block holds no more.
    #[test]
    fn block_frames_fit(
        layers in 1u16..128,
        kv_heads in 1u16..64,
        head_dim in 1u16..512,
        dtype in prop_oneof![
            Just(Dtype::F32), Just(Dtype::F16), Just(Dtype::Bf16), Just(Dtype::Q8_0)
        ],
    ) {
        let layout = Layout { layers, kv_heads, head_dim, dtype, rope_theta: 0 };
        let size = |n: usize| {
            9 + crate::kv::HEADER_LEN + n * (4 + crate::kv::data_bytes(&layout, 1).unwrap())
        };
        match frame::block_tokens(&layout) {
            Some(n) => {
                prop_assert!(size(n) <= frame::MAX_PAYLOAD);
                prop_assert!(n == crate::kv::MAX_TOKENS || size(n + 1) > frame::MAX_PAYLOAD);
            }
            None => prop_assert!(
                crate::kv::row_bytes(&layout).is_none() || size(1) > frame::MAX_PAYLOAD
            ),
        }
    }
}

/// A session's KV state too large for one frame leaves in blocks that
/// each fit one, follow one another and join back into it; one token's
/// state too large for a frame cannot leave (its session re-prefills).
#[test]
fn exported_blocks_fit_their_frames() {
    // 320 KiB per token: three tokens to a frame.
    let layout = Layout {
        layers: 80,
        kv_heads: 8,
        head_dim: 128,
        dtype: Dtype::F16,
        rope_theta: 0,
    };
    assert_eq!(frame::block_tokens(&layout), Some(3));
    let tokens: Vec<u32> = (0..7).collect();
    let len = crate::kv::data_bytes(&layout, tokens.len()).unwrap();
    let session = crate::kv::KvBlock {
        model: [9; 32],
        layout,
        first: 0,
        data: (0..len).map(|i| i as u8).collect(),
        tokens,
    };
    let blocks = frame::export_blocks(&session).unwrap();
    assert_eq!(
        blocks.iter().map(|b| b.tokens.len()).collect::<Vec<_>>(),
        [3, 3, 1]
    );
    for b in &blocks {
        let mut bytes = Vec::new();
        b.encode(&mut bytes);
        let mut out = Vec::new();
        Reply::Exported {
            session: 1,
            done: false,
            block: bytes.clone(),
        }
        .encode(H, &mut out);
        assert!(out.len() <= frame::HEADER_LEN + frame::MAX_PAYLOAD);
        let mut out = Vec::new();
        Request::Import {
            session: 1,
            block: bytes,
        }
        .encode(H, &mut out);
        assert!(out.len() <= frame::HEADER_LEN + frame::MAX_PAYLOAD);
    }
    assert_eq!(crate::kv::KvBlock::join(&blocks).unwrap(), session);
    let empty = crate::kv::KvBlock {
        tokens: Vec::new(),
        data: Vec::new(),
        ..session
    };
    assert_eq!(frame::export_blocks(&empty), Some(vec![empty]));
    let huge = Layout {
        layers: 400,
        ..layout
    };
    assert_eq!(frame::block_tokens(&huge), None);
    let one = crate::kv::KvBlock {
        layout: huge,
        tokens: vec![1],
        data: vec![0; crate::kv::data_bytes(&huge, 1).unwrap()],
        ..session
    };
    assert_eq!(frame::export_blocks(&one), None);
}

/// Change `authenticate-broker-link` (design D1): a proof is right for its
/// key, its side and all that both ends said on that connection, and wrong
/// for anything else. The key prints no bytes.
#[test]
fn a_proof_is_of_one_side_of_one_connection() {
    use crate::greet::{Greeting, Key, Side};
    let key = Key([7; 32]);
    let said = Greeting {
        boot: [1; 16],
        kernel: [2; 16],
        broker: [3; 16],
        port: 7070,
    };
    let proof = said.proof(&key, Side::Kernel);
    assert!(said.proves(&key, Side::Kernel, &proof));
    assert!(!said.proves(&key, Side::Broker, &proof), "the other side's");
    let mut other = key;
    other.0[31] ^= 1;
    assert!(!said.proves(&other, Side::Kernel, &proof), "another key");
    for i in 0..32 {
        let mut damaged = proof;
        damaged[i] ^= 0x80;
        assert!(!said.proves(&key, Side::Kernel, &damaged), "byte {i}");
    }
    for i in 0..50 {
        let mut s = said;
        match i {
            0..16 => s.boot[i] ^= 1,
            16..32 => s.kernel[i - 16] ^= 1,
            32..48 => s.broker[i - 32] ^= 1,
            48 => s.port ^= 1,
            _ => s.port ^= 1 << 8,
        }
        assert!(!s.proves(&key, Side::Kernel, &proof), "{s:?}");
    }
    assert_eq!(std::format!("{key:?}"), "Key");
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

mod kv {
    use crate::kv::{self, BlockId, KvBlock, KvIndex, MAX_TOKENS};
    use crate::{Dtype, Layout};
    use proptest::prelude::*;

    fn layout(layers: u16, kv_heads: u16, head_dim: u16, dtype: Dtype) -> Layout {
        Layout {
            layers,
            kv_heads,
            head_dim,
            dtype,
            rope_theta: 10_000f32.to_bits(),
        }
    }

    fn block() -> impl Strategy<Value = KvBlock> {
        (
            0u16..4,
            1u16..3,
            1u16..5,
            prop_oneof![Just(Dtype::F32), Just(Dtype::F16), Just(Dtype::Bf16)],
            any::<[u8; 32]>(),
            0u32..1 << 30,
            proptest::collection::vec(any::<u32>(), 0..40),
        )
            .prop_flat_map(|(layers, heads, dim, dtype, model, first, tokens)| {
                let layout = layout(layers, heads, dim, dtype);
                let len = kv::data_bytes(&layout, tokens.len()).unwrap();
                proptest::collection::vec(any::<u8>(), len).prop_map(move |data| KvBlock {
                    model,
                    layout,
                    first,
                    tokens: tokens.clone(),
                    data,
                })
            })
    }

    /// A snapshot's block is sent back in one `Import`: one that no frame
    /// carries is not taken for a block.
    #[test]
    fn a_kv_block_past_one_frame_is_refused() {
        let layout = layout(1, 1, 64, Dtype::F32);
        let bytes = |tokens: usize| {
            let block = KvBlock {
                model: [0; 32],
                layout,
                first: 0,
                tokens: vec![0; tokens],
                data: vec![0; kv::data_bytes(&layout, tokens).unwrap()],
            };
            let mut out = Vec::new();
            block.encode(&mut out);
            out
        };
        let most = crate::frame::block_tokens(&layout).unwrap();
        let block = bytes(most);
        assert_eq!(KvBlock::encoded_len(&block), Ok(block.len()));
        let import = crate::frame::Request::Import { session: 1, block };
        import.encode(super::H, &mut Vec::new());
        assert!(KvBlock::encoded_len(&bytes(most + 1)).is_err());
    }

    proptest! {
        /// Blocks laid end to end, then padding, as a snapshot's pages
        /// hold them: each found again by its length.
        #[test]
        fn kv_blocks_end_to_end_are_found_by_their_length(
            session in block(),
            n in 1usize..10,
            pad in 0usize..64,
        ) {
            let blocks = session.split(n).unwrap();
            let mut bytes = Vec::new();
            for b in &blocks {
                b.encode(&mut bytes);
            }
            bytes.resize(bytes.len() + pad, 0);
            let mut at = 0;
            for b in &blocks {
                let len = KvBlock::encoded_len(&bytes[at..]).unwrap();
                prop_assert_eq!(&KvBlock::decode(&bytes[at..at + len]).unwrap(), b);
                prop_assert!(KvBlock::encoded_len(&bytes[at..at + len - 1]).is_err());
                at += len;
            }
            prop_assert!(KvBlock::encoded_len(&bytes[at..]).is_err(), "padding is no block");
        }

        #[test]
        fn kv_export_then_import_gives_the_same_tokens(session in block(), n in 1usize..10) {
            let blocks = session.split(n).unwrap();
            prop_assert_eq!(blocks.len(), session.tokens.len().div_ceil(n));
            let files: Vec<Vec<u8>> = blocks
                .iter()
                .map(|b| {
                    let mut out = Vec::new();
                    b.encode(&mut out);
                    out
                })
                .collect();
            let back: Vec<KvBlock> = files.iter().map(|f| KvBlock::decode(f).unwrap()).collect();
            prop_assert_eq!(&back, &blocks);
            if session.tokens.is_empty() {
                prop_assert!(KvBlock::join(&back).is_err());
            } else {
                prop_assert_eq!(KvBlock::join(&back).unwrap(), session);
            }
        }

        #[test]
        fn kv_decoding_any_bytes_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..200)) {
            let mut framed = b"KV\x01".to_vec();
            framed.extend_from_slice(&bytes);
            for input in [&bytes, &framed] {
                if let Ok(len) = KvBlock::encoded_len(input) {
                    prop_assert!(len <= input.len());
                }
                if let Ok(b) = KvBlock::decode(input) {
                    let mut out = Vec::new();
                    b.encode(&mut out);
                    prop_assert_eq!(&out, input);
                }
            }
        }
    }

    #[test]
    fn kv_blocks_refuse_bad_lengths_and_gaps() {
        let l = layout(2, 1, 2, Dtype::F16);
        let whole = KvBlock {
            model: [7; 32],
            layout: l,
            first: 10,
            tokens: vec![1, 2, 3],
            data: (0..kv::data_bytes(&l, 3).unwrap() as u8).collect(),
        };
        assert_eq!(whole.data.len(), 2 * 2 * 3 * 2 * 2);
        let mut bytes = Vec::new();
        whole.encode(&mut bytes);
        assert_eq!(bytes.len(), kv::HEADER_LEN + 3 * 4 + whole.data.len());
        assert_eq!(KvBlock::decode(&bytes), Ok(whole.clone()));
        for cut in 0..bytes.len() {
            assert!(KvBlock::decode(&bytes[..cut]).is_err(), "cut at {cut}");
        }
        let mut longer = bytes.clone();
        longer.push(0);
        assert_eq!(KvBlock::decode(&longer), Err(kv::Error::Malformed));
        let mut foreign = bytes.clone();
        foreign[2] = 2;
        assert_eq!(KvBlock::decode(&foreign), Err(kv::Error::Foreign));
        let mut dtype = bytes.clone();
        dtype[41] = 9;
        assert_eq!(KvBlock::decode(&dtype), Err(kv::Error::Malformed));
        let mut lying = bytes.clone();
        lying[50..54].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(KvBlock::decode(&lying), Err(kv::Error::Malformed));
        let mut many = bytes.clone();
        many[50..54].copy_from_slice(&(MAX_TOKENS as u32 + 1).to_le_bytes());
        assert_eq!(KvBlock::decode(&many), Err(kv::Error::Malformed));
        // Positions past the last a session can have.
        let mut late = bytes.clone();
        late[46..50].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(KvBlock::decode(&late), Err(kv::Error::Malformed));

        let parts = whole.split(2).unwrap();
        assert_eq!(parts[1].first, 12);
        assert_eq!(
            KvBlock::join(&[parts[1].clone(), parts[0].clone()]),
            Err(kv::Error::Malformed)
        );
        let mut other = parts[1].clone();
        other.model = [8; 32];
        assert_eq!(
            KvBlock::join(&[parts[0].clone(), other]),
            Err(kv::Error::Malformed)
        );
        let mut short = whole.clone();
        short.data.pop();
        assert_eq!(short.split(2), None);
        assert_eq!(whole.split(0), None);
    }

    #[test]
    fn kv_q8_0_rows_are_whole_blocks_of_32() {
        assert_eq!(kv::row_bytes(&layout(1, 2, 32, Dtype::Q8_0)), Some(68));
        assert_eq!(kv::row_bytes(&layout(1, 1, 16, Dtype::Q8_0)), None);
        assert_eq!(
            kv::data_bytes(&layout(3, 2, 32, Dtype::Q8_0), 5),
            Some(68 * 5 * 2 * 3)
        );
    }

    #[test]
    fn kv_index_shares_a_prefix_within_a_domain_only() {
        let model = [1; 32];
        let mut index = KvIndex::default();
        let a = index.insert(1, &model, None, &[1, 2], || "a").unwrap();
        let b = index.insert(1, &model, Some(a), &[3, 4], || "b").unwrap();
        assert_eq!(index.insert(1, &model, None, &[1, 2], || "dup"), Some(a));
        let other = index.insert(2, &model, None, &[1, 2], || "other").unwrap();
        assert_ne!(other, a, "another domain gets its own block");
        assert_eq!(index.prefix(1, &model, &[1, 2, 3, 4, 5], 2), vec![a, b]);
        assert_eq!(index.prefix(2, &model, &[1, 2, 3, 4], 2), vec![other]);
        assert_eq!(index.prefix(1, &[9; 32], &[1, 2], 2), Vec::<BlockId>::new());
        assert_eq!(index.prefix(1, &model, &[1, 2], 0), Vec::<BlockId>::new());
        assert_eq!(index.get(2, a), None);
        assert_eq!(index.release(2, a), Vec::<&str>::new(), "not domain 2's");
        assert_eq!(index.insert(2, &model, Some(a), &[3, 4], || "x"), None);
        assert_eq!(index.insert(1, &[9; 32], Some(a), &[3, 4], || "x"), None);

        // `a` is held twice and by `b`; releasing `b` frees it, then `a`
        // once all its references go.
        assert_eq!(index.release(1, b), vec!["b"]);
        assert_eq!(index.release(1, a), Vec::<&str>::new());
        assert_eq!(index.release(1, a), vec!["a"]);
        assert_eq!(index.release(2, other), vec!["other"]);
        assert!(index.is_empty());
    }

    #[derive(Debug, Clone)]
    enum Op {
        Insert { domain: u32, seq: usize },
        Release(usize),
    }

    fn op() -> impl Strategy<Value = Op> {
        prop_oneof![
            (0u32..3, 0usize..4).prop_map(|(domain, seq)| Op::Insert { domain, seq }),
            any::<usize>().prop_map(Op::Release),
        ]
    }

    /// Prompts that share prefixes with one another.
    const SEQS: [&[u32]; 4] = [&[1, 2, 3, 4], &[1, 2, 3, 5], &[1, 2], &[7, 8, 1, 2]];

    proptest! {
        #[test]
        fn kv_index_lookups_never_cross_domains(ops in proptest::collection::vec(op(), 1..60)) {
            let model = [3; 32];
            let mut index = KvIndex::default();
            let (mut made, mut freed) = (0u32, 0usize);
            let mut held: Vec<(u32, usize, Vec<BlockId>)> = Vec::new();
            for op in ops {
                match op {
                    Op::Insert { domain, seq } => {
                        let mut ids = Vec::new();
                        for chunk in SEQS[seq].chunks(2) {
                            let id = index
                                .insert(domain, &model, ids.last().copied(), chunk, || {
                                    made += 1;
                                    (domain, made)
                                })
                                .unwrap();
                            ids.push(id);
                        }
                        held.push((domain, seq, ids));
                    }
                    Op::Release(i) if !held.is_empty() => {
                        let (domain, _, ids) = held.remove(i % held.len());
                        for id in ids.into_iter().rev() {
                            let values = index.release(domain, id);
                            prop_assert!(values.iter().all(|v| v.0 == domain));
                            freed += values.len();
                        }
                    }
                    Op::Release(_) => {}
                }
                for (domain, seq, ids) in &held {
                    for &id in ids {
                        prop_assert_eq!(index.get(*domain, id).map(|v| v.0), Some(*domain));
                        for other in (0..3).filter(|d| d != domain) {
                            prop_assert_eq!(index.get(other, id), None);
                        }
                    }
                    prop_assert_eq!(&index.prefix(*domain, &model, SEQS[*seq], 2), ids);
                }
                for d in 0..3u32 {
                    for seq in SEQS {
                        for id in index.prefix(d, &model, seq, 2) {
                            prop_assert_eq!(index.get(d, id).map(|v| v.0), Some(d));
                        }
                    }
                }
            }
            for (domain, _, ids) in held {
                for id in ids.into_iter().rev() {
                    freed += index.release(domain, id).len();
                }
            }
            prop_assert!(index.is_empty());
            prop_assert_eq!(freed, made as usize, "every block freed once");
        }
    }
}

mod routing {
    use crate::routing::{self, BREAKPOINTS_MAX, Lifetime, Route, Routing};
    use proptest::prelude::*;
    use std::collections::BTreeMap;

    #[test]
    fn routing_ten_forks_share_one_route() {
        let mut r = Routing::new(3);
        let root = r.open(1, 10).unwrap();
        let forks: Vec<Route> = (11..21).map(|s| r.fork(1, 10, s, 4096).unwrap()).collect();
        assert!(forks.iter().all(|&f| f == root), "one provider and key");
        assert_eq!(
            r.breakpoints(1, 15),
            vec![4096],
            "one breakpoint at the fork"
        );
        // Another family goes to the next provider route in turn.
        let other = r.open(1, 30).unwrap();
        assert_ne!(other.family, root.family);
        assert_ne!(other.provider, root.provider);
        // A family outlives its first session.
        assert!(r.close(1, 10));
        assert_eq!(r.fork(1, 11, 22, 5000), Some(root));
        assert_eq!(r.breakpoints(1, 22), vec![4096, 5000]);
    }

    #[test]
    fn routing_keeps_the_latest_breakpoints() {
        let mut r = Routing::new(1);
        r.open(1, 0).unwrap();
        for (s, at) in (1..=6).zip([100, 50, 300, 50, 400, 500]) {
            r.fork(1, 0, s, at).unwrap();
        }
        let points = r.breakpoints(1, 0);
        assert_eq!(points.len(), BREAKPOINTS_MAX);
        assert_eq!(points, vec![50, 300, 400, 500], "the oldest one went");
    }

    #[test]
    fn routing_lifetime_follows_the_expected_idle_time() {
        let (short, long) = (300, 3600);
        assert_eq!(
            routing::lifetime(None, short, long),
            Lifetime::Short,
            "a fork that ends"
        );
        assert_eq!(routing::lifetime(Some(10), short, long), Lifetime::Short);
        assert_eq!(routing::lifetime(Some(300), short, long), Lifetime::Long);
        assert_eq!(
            routing::lifetime(Some(1800), short, long),
            Lifetime::Long,
            "resumed within the hour"
        );
        assert_eq!(
            routing::lifetime(Some(7200), short, long),
            Lifetime::Short,
            "nothing would last"
        );
    }

    #[test]
    fn routing_key_input_names_domain_and_family() {
        let route = Route {
            provider: 0,
            domain: 0x0102_0304,
            family: 7,
        };
        assert_eq!(route.key_input(), [4, 3, 2, 1, 7, 0, 0, 0]);
    }

    #[derive(Debug, Clone)]
    enum Op {
        Open {
            domain: u32,
            session: u32,
        },
        Fork {
            domain: u32,
            from: u32,
            to: u32,
            at: u32,
        },
        Close {
            domain: u32,
            session: u32,
        },
    }

    fn op() -> impl Strategy<Value = Op> {
        prop_oneof![
            (0u32..3, 0u32..8).prop_map(|(domain, session)| Op::Open { domain, session }),
            (0u32..3, 0u32..8, 0u32..8, 0u32..2000).prop_map(|(domain, from, to, at)| Op::Fork {
                domain,
                from,
                to,
                at
            }),
            (0u32..3, 0u32..8).prop_map(|(domain, session)| Op::Close { domain, session }),
        ]
    }

    proptest! {
        #[test]
        fn routing_forks_share_routes_and_never_cross_domains(
            ops in proptest::collection::vec(op(), 1..80),
        ) {
            let mut r = Routing::new(2);
            // (domain, session) to its family's number in this model.
            let mut family: BTreeMap<(u32, u32), u32> = BTreeMap::new();
            let mut families = 0;
            for op in ops {
                let before = r.clone();
                let done = match op {
                    Op::Open { domain, session } => {
                        let fresh = !family.contains_key(&(domain, session));
                        let got = r.open(domain, session);
                        prop_assert_eq!(got.is_some(), fresh);
                        if fresh {
                            families += 1;
                            family.insert((domain, session), families);
                        }
                        fresh
                    }
                    Op::Fork { domain, from, to, at } => {
                        let ok = family.contains_key(&(domain, from))
                            && !family.contains_key(&(domain, to));
                        let got = r.fork(domain, from, to, at);
                        prop_assert_eq!(got.is_some(), ok);
                        if ok {
                            let root = family[&(domain, from)];
                            family.insert((domain, to), root);
                            prop_assert_eq!(got, r.route(domain, from));
                            prop_assert!(r.breakpoints(domain, to).contains(&at));
                        }
                        ok
                    }
                    Op::Close { domain, session } => {
                        let ok = family.remove(&(domain, session)).is_some();
                        prop_assert_eq!(r.close(domain, session), ok);
                        ok
                    }
                };
                if !done {
                    prop_assert_eq!(&r, &before, "a refused operation changes nothing");
                }
                let routes: Vec<((u32, u32), Route)> = family
                    .keys()
                    .map(|&(d, s)| ((d, s), r.route(d, s).unwrap()))
                    .collect();
                for &((d, s), route) in &routes {
                    prop_assert_eq!(route.domain, d, "a route stays in its domain");
                    let bps = r.breakpoints(d, s);
                    prop_assert!(bps.len() <= BREAKPOINTS_MAX && bps.windows(2).all(|w| w[0] < w[1]));
                    for &((d2, s2), other) in &routes {
                        let same_family = family[&(d, s)] == family[&(d2, s2)];
                        prop_assert_eq!(route == other, same_family);
                        if d != d2 {
                            prop_assert_ne!(route.key_input(), other.key_input());
                        }
                    }
                }
                // Sessions with no route have none, in every domain.
                for d in 0..3 {
                    for s in 0..8 {
                        prop_assert_eq!(r.route(d, s).is_some(), family.contains_key(&(d, s)));
                    }
                }
            }
        }
    }
}

mod turn {
    use crate::turn::{Answer, Turn};
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn turns_and_answers_round_trip(max in any::<u32>(), tokens in proptest::collection::vec(any::<u32>(), 0..40), errno in 1..4096u32) {
            let turn = Turn { max, tokens: tokens.clone() };
            prop_assert_eq!(Turn::decode(&turn.encode()), Some(turn));
            let answer = Answer::Tokens(tokens);
            prop_assert_eq!(Answer::decode(&answer.encode()), Some(answer));
            let failed = Answer::Failed(errno);
            prop_assert_eq!(Answer::decode(&failed.encode()), Some(failed));
        }

        #[test]
        fn decoding_any_message_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
            let turn = Turn::decode(&bytes);
            prop_assert_eq!(turn.is_some(), bytes.len() >= 4 && bytes.len() % 4 == 0);
            let _ = Answer::decode(&bytes);
        }
    }

    #[test]
    fn a_turn_is_its_maximum_then_its_tokens() {
        let turn = Turn::decode(&[8, 0, 0, 0, 1, 0, 0, 0, 2, 1, 0, 0]).unwrap();
        assert_eq!(
            turn,
            Turn {
                max: 8,
                tokens: vec![1, 258]
            }
        );
        assert_eq!(Turn::decode(&[]), None);
        assert_eq!(Turn::decode(&[1, 0, 0, 0, 1]), None);
        // An error number comes alone.
        assert_eq!(Answer::decode(&[5, 0, 0, 0, 1, 0, 0, 0]), None);
        assert_eq!(Answer::decode(&[5, 0, 0, 0]), Some(Answer::Failed(5)));
    }
}

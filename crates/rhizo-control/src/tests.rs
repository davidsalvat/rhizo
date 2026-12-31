use super::*;
use proptest::prelude::*;

/// Everything a decoder finds in `bytes`.
fn items(bytes: &[u8]) -> Vec<Item> {
    let mut d = Decoder::new();
    bytes.iter().filter_map(|&b| d.push(b)).collect()
}

fn frames(bytes: &[u8]) -> Vec<Frame> {
    items(bytes)
        .into_iter()
        .filter_map(|i| match i {
            Item::Frame(f) => Some(f),
            _ => None,
        })
        .collect()
}

fn text(bytes: &[u8]) -> Vec<u8> {
    items(bytes)
        .into_iter()
        .filter_map(|i| match i {
            Item::Text(b) => Some(b),
            _ => None,
        })
        .collect()
}

fn run_request() -> Run {
    match run() {
        Request::Run(r) => r,
        _ => unreachable!(),
    }
}

fn run() -> Request {
    Request::Run(Run {
        image: b"cpython".to_vec(),
        files_from: b"cpython-files".to_vec(),
        argv: vec![
            b"/usr/bin/python3".to_vec(),
            b"-c".to_vec(),
            b"print(1)".to_vec(),
        ],
        envp: vec![b"HOME=/".to_vec()],
        files: vec![(b"/branch".to_vec(), b"1".to_vec())],
        input: true,
        ..Run::default()
    })
}

/// A placement with every field away from its default.
fn placed() -> Placement {
    Placement {
        parent: 3,
        label: b"tools".to_vec(),
        limits: Limits {
            memory: 256 << 20,
            cpu_ns: 10_000_000_000,
            sockets: 16,
            cells: 4,
        },
        egress: Egress::Rules(vec![
            Rule {
                proto: Proto::Tcp,
                addr: [140, 82, 112, 0],
                prefix: 20,
                lo: 443,
                hi: 443,
                opens: false,
            },
            Rule {
                proto: Proto::Any,
                addr: [10, 0, 2, 2],
                prefix: 32,
                lo: 1,
                hi: u16::MAX,
                opens: false,
            },
        ]),
        ceiling: Some(Egress::Full),
        on_parent_end: OnParentEnd::Promote,
        cpus: 0b1100,
        cpu_weight: 250,
        cpu_max: 1500,
    }
}

/// Everything the host's decoder finds in `bytes`.
fn host_frames(bytes: &[u8]) -> Vec<Frame> {
    let mut d = Decoder::any_version();
    bytes
        .iter()
        .filter_map(|&b| match d.push(b) {
            Some(Item::Frame(f)) => Some(f),
            _ => None,
        })
        .collect()
}

#[test]
fn a_frame_has_its_header_then_its_payload() {
    let bytes = Request::Suspend(7).encode(0x0102_0304);
    assert_eq!(
        bytes,
        [
            // The cell, then its `tree` flag (version 4).
            0x01, b'Z', VERSION, 0x03, 0x04, 0x03, 0x02, 0x01, 5, 0, 0, 0, 7, 0, 0, 0, 0
        ]
    );
}

#[test]
fn text_and_frames_come_apart() {
    let mut stream = b"Rhizo 0.1.0\r\nmemory: 128 MiB\r\n".to_vec();
    stream.extend(Message::Hello { version: VERSION }.encode(0));
    stream.extend(b"net: address 10.0.2.15\r\n");
    stream.extend(Request::List.encode(9));
    assert_eq!(
        text(&stream),
        b"Rhizo 0.1.0\r\nmemory: 128 MiB\r\nnet: address 10.0.2.15\r\n"
    );
    let found = frames(&stream);
    assert_eq!(found.len(), 2);
    assert_eq!(
        Message::decode(&found[0]),
        Ok(Message::Hello { version: VERSION })
    );
    assert_eq!(found[1].id, 9);
    assert_eq!(Request::decode(&found[1]), Ok(Request::List));
}

#[test]
fn every_request_round_trips() {
    let requests = [
        run(),
        Request::Run(Run::default()),
        Request::List,
        Request::Suspend(1),
        Request::Resume(2),
        Request::fork(3, 4),
        Request::Fork {
            cell: 3,
            n: 2,
            placement: placed(),
            watch: true,
        },
        Request::Run(Run {
            placement: placed(),
            watch: true,
            ..Run::default()
        }),
        Request::Kill(5),
        Request::KillTree(5),
        Request::SuspendTree(1),
        Request::ResumeTree(2),
        Request::Reparent {
            cell: 7,
            to: 3,
            cpus: 0,
        },
        Request::Reparent {
            cell: 7,
            to: 0,
            cpus: 0b1100,
        },
        Request::Approvals,
        Request::Answer {
            id: 9,
            approve: true,
            shown: None,
        },
        Request::Policy {
            cell: 7,
            egress: Egress::Full,
            ceiling: None,
        },
        Request::Policy {
            cell: 7,
            egress: placed().egress,
            ceiling: Some(Egress::None),
        },
        Request::Limits {
            cell: 7,
            limits: placed().limits,
            budgets: Budgets::NONE,
        },
        Request::Floor {
            deny: Vec::new(),
            carved: Vec::new(),
            index: Vec::new(),
        },
        Request::Floor {
            deny: vec![Rule {
                proto: Proto::Any,
                addr: [192, 168, 0, 0],
                prefix: 16,
                lo: 0,
                hi: u16::MAX,
                opens: false,
            }],
            carved: vec![Rule {
                proto: Proto::Tcp,
                addr: [10, 0, 2, 2],
                prefix: 32,
                lo: 11434,
                hi: 11434,
                opens: false,
            }],
            index: Vec::new(),
        },
        Request::Publish {
            cell: 7,
            attest: false,
        },
        Request::Publish {
            cell: 8,
            attest: true,
        },
        Request::Withdraw(7),
        Request::Scoped {
            root: 3,
            save: true,
            request: Box::new(Request::KillTree(9)),
        },
        Request::Scoped {
            root: 3,
            save: true,
            request: Box::new(Request::Run(Run {
                placement: placed(),
                ..run_request()
            })),
        },
        Request::Output(6),
        Request::WriteFile {
            cell: 7,
            path: b"/branch".to_vec(),
            data: vec![0, 1, 2, 0xff],
        },
        Request::Stats,
        Request::Shutdown,
        Request::Input {
            cell: 8,
            data: b"hello\n".to_vec(),
        },
        Request::Input {
            cell: 9,
            data: vec![0x01; MAX_INPUT],
        },
        Request::CloseInput(10),
        Request::Freeze(11),
        Request::Save {
            cell: 12,
            host: Host {
                ip: [10, 0, 2, 2],
                port: 40123,
                token: 0x0123_4567_89ab_cdef,
            },
            track: false,
            since: None,
        },
        Request::SaveTree {
            cell: 12,
            host: Host {
                ip: [10, 0, 2, 2],
                port: 40124,
                token: 7,
            },
        },
        Request::SaveViews {
            cell: 12,
            host: Host {
                ip: [10, 0, 2, 2],
                port: 40125,
                token: 8,
            },
        },
        Request::Load {
            size: 40 << 20,
            template: true,
            host: Host {
                ip: [172, 16, 0, 1],
                port: 1,
                token: u64::MAX,
            },
            placement: placed(),
            bind: Vec::new(),
            bind_accel: Vec::new(),
            bind_volume: Vec::new(),
        },
        Request::Load {
            size: 1,
            template: false,
            host: Host::default(),
            placement: Placement::root(),
            bind: vec![
                bound(b"tools", 12, rights::MESSAGE | rights::OBSERVE),
                bound(b"model", 3, 0),
            ],
            bind_accel: Vec::new(),
            bind_volume: Vec::new(),
        },
        Request::Grant {
            to: 7,
            object: Grantable::Cell(3),
            rights: rights::OBSERVE | rights::MESSAGE,
            label: b"agent".to_vec(),
        },
        Request::Grant {
            to: 7,
            object: Grantable::Channel(8),
            rights: rights::CHANNEL,
            label: b"link".to_vec(),
        },
        Request::Revoke(0),
        Request::Revoke(u32::MAX),
        Request::Grants(0),
        Request::Grants(7),
    ];
    for (id, request) in requests.iter().enumerate() {
        let found = frames(&request.encode(id as u32));
        assert_eq!(found.len(), 1, "{request:?}");
        assert_eq!(found[0].id, id as u32);
        assert_eq!(Request::decode(&found[0]).as_ref(), Ok(request));
    }
}

#[test]
fn every_message_round_trips() {
    let messages = [
        Message::Hello { version: 1 },
        Message::Done {
            ns: 12_345,
            body: Body::None,
        },
        Message::Done {
            ns: 1,
            body: Body::Cell(4),
        },
        Message::Done {
            ns: 2,
            body: Body::Cells(vec![5, 6, 7]),
        },
        Message::Done {
            ns: 3,
            body: Body::Bytes(15 << 20),
        },
        Message::Done {
            ns: 4,
            body: Body::List(vec![
                CellInfo {
                    id: 1,
                    image: b"cpython".to_vec(),
                    state: State::Running,
                    tree: None,
                },
                CellInfo {
                    id: 2,
                    image: b"idle".to_vec(),
                    state: State::Suspended { bytes: 4096 },
                    tree: None,
                },
                CellInfo {
                    id: 3,
                    image: b"exit3".to_vec(),
                    state: State::Exited(-3),
                    tree: None,
                },
                CellInfo {
                    id: 4,
                    image: Vec::new(),
                    state: State::Fault,
                    tree: None,
                },
                CellInfo {
                    id: 5,
                    image: b"hog".to_vec(),
                    state: State::Killed,
                    tree: None,
                },
                CellInfo {
                    id: 6,
                    image: b"cpython".to_vec(),
                    state: State::Template,
                    tree: None,
                },
                CellInfo {
                    id: 7,
                    image: b"python".to_vec(),
                    state: State::Running,
                    tree: Some(TreeInfo {
                        parent: 6,
                        root: 1,
                        label: b"tools".to_vec(),
                        limits: placed().limits,
                        egress: placed().egress,
                        module: false,
                        modules: None,
                    }),
                },
            ]),
        },
        Message::Done {
            ns: 5,
            body: Body::Stats(Stats {
                running: 1,
                suspended: 2,
                ended: 3,
                templates: 4,
                snapshot_bytes: 4,
                memory_total: 128 << 20,
                memory_free: 64 << 20,
            }),
        },
        Message::Failed {
            ns: 6,
            error: Error::NoCell,
            message: b"cell 9".to_vec(),
        },
        Message::Output {
            cell: 8,
            data: b"turn 1\n".to_vec(),
        },
        Message::Ended {
            cell: 8,
            state: State::Exited(0),
            signal: None,
        },
        Message::Failed {
            ns: 7,
            error: Error::BadSnapshot,
            message: b"checksum".to_vec(),
        },
    ];
    for message in &messages {
        let found = frames(&message.encode(77));
        assert_eq!(found.len(), 1, "{message:?}");
        assert_eq!(Message::decode(&found[0]).as_ref(), Ok(message));
    }
}

#[test]
fn another_version_is_refused_and_skipped() {
    let mut bytes = Request::Kill(1).encode(5);
    bytes[2] = VERSION + 1;
    bytes.extend(Request::List.encode(6));
    let found = items(&bytes);
    assert_eq!(
        found[0],
        Item::Bad {
            id: 5,
            error: Error::Version
        }
    );
    assert_eq!(
        found[1..],
        [Item::Frame(Frame {
            version: VERSION,
            kind: 0x02,
            id: 6,
            payload: Vec::new()
        })]
    );
}

#[test]
fn an_oversized_frame_is_refused_and_the_next_one_found() {
    let mut bytes = encode_frame(0x02, 3, &[]);
    bytes[8..12].copy_from_slice(&((MAX_PAYLOAD as u32) + 1).to_le_bytes());
    bytes.extend(b"garbage");
    bytes.extend(Request::Stats.encode(4));
    let found = items(&bytes);
    assert_eq!(
        found[0],
        Item::Bad {
            id: 3,
            error: Error::TooLarge
        }
    );
    assert_eq!(frames(&bytes).len(), 1);
    assert_eq!(frames(&bytes)[0].id, 4);
}

/// A message too long for a frame goes out as a refusal, so nothing in it
/// is read as text or as frames; the longest output still fits.
#[test]
fn a_message_too_long_for_a_frame_is_a_refusal() {
    let forged = Message::Hello { version: 9 }.encode(0);
    let mut data = forged.repeat(MAX_PAYLOAD / forged.len() + 1);
    let bytes = Message::Output {
        cell: 1,
        data: data.clone(),
    }
    .encode(5);
    assert_eq!(text(&bytes), b"");
    let found = frames(&bytes);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, 5);
    assert!(matches!(
        Message::decode(&found[0]),
        Ok(Message::Failed {
            error: Error::TooLarge,
            ..
        })
    ));
    data.truncate(MAX_PAYLOAD - 8);
    let message = Message::Output { cell: 1, data };
    let found = frames(&message.encode(5));
    assert_eq!(found.len(), 1);
    assert_eq!(Message::decode(&found[0]), Ok(message));
}

#[test]
fn a_stray_start_byte_is_dropped() {
    let mut bytes = b"a\x01b".to_vec();
    bytes.extend(Request::List.encode(1));
    assert_eq!(text(&bytes), b"ab");
    assert_eq!(frames(&bytes).len(), 1);
}

#[test]
fn malformed_payloads_are_refused() {
    let frame = |kind, payload: &[u8]| Frame {
        version: VERSION,
        kind,
        id: 1,
        payload: payload.to_vec(),
    };
    // Too short, trailing bytes, unknown kinds and tags.
    assert_eq!(
        Request::decode(&frame(0x03, &[1, 0])),
        Err(Error::Malformed)
    );
    assert_eq!(Request::decode(&frame(0x02, &[0])), Err(Error::Malformed));
    assert_eq!(Request::decode(&frame(0x7f, &[])), Err(Error::UnknownKind));
    assert_eq!(Message::decode(&frame(0x01, &[])), Err(Error::UnknownKind));
    let mut done = 0u64.to_le_bytes().to_vec();
    done.push(9);
    assert_eq!(Message::decode(&frame(0x81, &done)), Err(Error::Malformed));
    // A list whose count is larger than its bytes allocates nothing.
    let mut cells = 0u64.to_le_bytes().to_vec();
    cells.push(2);
    cells.extend(u32::MAX.to_le_bytes());
    assert_eq!(Message::decode(&frame(0x81, &cells)), Err(Error::Malformed));
    // A byte string longer than what is left.
    let mut write = 1u32.to_le_bytes().to_vec();
    write.extend(1000u32.to_le_bytes());
    write.extend(b"short");
    assert_eq!(Request::decode(&frame(0x08, &write)), Err(Error::Malformed));
}

#[test]
fn input_is_bounded_and_its_flag_checked() {
    let frame = |kind, payload: Vec<u8>| Frame {
        version: VERSION,
        kind,
        id: 1,
        payload,
    };
    // One byte more than an `input` request may carry: refused as too
    // large, while the frame itself is valid.
    let big = Request::Input {
        cell: 1,
        data: vec![b'a'; MAX_INPUT + 1],
    }
    .encode(3);
    let found = frames(&big);
    assert_eq!(found.len(), 1);
    assert_eq!(Request::decode(&found[0]), Err(Error::TooLarge));
    // A length that claims more than the payload holds.
    let mut short = 1u32.to_le_bytes().to_vec();
    short.extend(((MAX_INPUT as u32) + 7).to_le_bytes());
    short.extend(b"abc");
    assert_eq!(Request::decode(&frame(0x0b, short)), Err(Error::Malformed));
    assert_eq!(
        Request::decode(&frame(0x0c, vec![1, 0, 0])),
        Err(Error::Malformed)
    );
    // `run`'s input and watch flags are 0 or 1 (the input flag comes
    // before the placement, one byte by default).
    let run = Request::Run(Run::default()).encode(1);
    for back in [1, 1 + PLACEMENT_BYTES + 1] {
        let mut bad = run.clone();
        let at = bad.len() - back;
        bad[at] = 2;
        assert_eq!(Request::decode(&frames(&bad)[0]), Err(Error::Malformed));
    }
    // `load`'s template flag is 0 or 1.
    let mut load = Request::Load {
        size: 1,
        template: false,
        host: Host::default(),
        placement: Placement::root(),
        bind: Vec::new(),
        bind_accel: Vec::new(),
        bind_volume: Vec::new(),
    }
    .encode(5);
    let flag = load.len() - 15 - PLACEMENT_BYTES;
    load[flag] = 2;
    assert_eq!(Request::decode(&frames(&load)[0]), Err(Error::Malformed));
}

/// A binding with any rights of a cell handle.
fn bind() -> impl Strategy<Value = Bind> {
    (bytes(), any::<u32>(), any::<u16>())
        .prop_map(|(label, cell, bits)| bound(&label, cell, bits & rights::CELL))
}

fn bound(label: &[u8], cell: u32, rights: u16) -> Bind {
    Bind {
        label: label.to_vec(),
        cell,
        rights,
    }
}

/// A scope says whether its client may save (design D5 of
/// `record-saves-in-the-kernel`): one byte after its root, whose other
/// bits are refused.
#[test]
fn a_scope_says_whether_it_may_save() {
    let scoped = |save| Request::Scoped {
        root: 3,
        save,
        request: Box::new(Request::List),
    };
    for save in [false, true] {
        let bytes = scoped(save).encode(1);
        assert_eq!(bytes[HEADER_LEN + 4], u8::from(save));
        assert_eq!(Request::decode(&frames(&bytes)[0]), Ok(scoped(save)));
        for unknown in [2, 3, 0x80] {
            let mut bad = bytes.clone();
            bad[HEADER_LEN + 4] = unknown;
            assert_eq!(Request::decode(&frames(&bad)[0]), Err(Error::Malformed));
        }
    }
    in_both_versions(&scoped(false));
    in_both_versions(&scoped(true));
}

/// Each binding of a load has its rights (design D3 of
/// `bind-states-the-rights`), those of a cell handle only.
#[test]
fn a_binding_says_its_rights() {
    let load = bound_load(vec![bound(b"tools", 2, rights::MESSAGE)]);
    let bytes = load.encode(1);
    assert_eq!(Request::decode(&frames(&bytes)[0]).as_ref(), Ok(&load));
    in_both_versions(&load);
    let at = bytes
        .windows(5)
        .position(|w| w == b"tools")
        .expect("its label")
        + 5
        + 4;
    assert_eq!(bytes[at..at + 2], rights::MESSAGE.to_le_bytes());
    for unknown in [rights::SEND, rights::INFER, 1 << 15] {
        let mut bad = bytes.clone();
        bad[at..at + 2].copy_from_slice(&unknown.to_le_bytes());
        assert_eq!(Request::decode(&frames(&bad)[0]), Err(Error::Malformed));
    }
}

/// The cells that write frames without this crate write its version.
#[test]
fn cells_write_the_current_version() {
    let cells = concat!(env!("CARGO_MANIFEST_DIR"), "/../../cells/");
    for (file, lines) in [
        (
            "src/bin/asker.rs",
            vec![format!("const VERSION: u8 = {VERSION};")],
        ),
        (
            "python/rhizo_module.py",
            vec![format!("VERSION = {VERSION}")],
        ),
        (
            "c/rhizo_mod.h",
            vec![
                format!("memcpy(frame, \"\\x01Z\\x{VERSION:02x}\\x27\", 4);"),
                format!("memcmp(reply, \"\\x01Z\\x{VERSION:02x}\", 3)"),
            ],
        ),
    ] {
        let text = std::fs::read_to_string(format!("{cells}{file}")).unwrap();
        for line in lines {
            assert!(text.contains(&line), "{file} lacks `{line}`");
        }
    }
}

/// Bytes from hexadecimal.
fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

/// Frames the version-19 code (`5c2c936`) wrote: a placed and watched
/// `run` with an accelerator handle, a `fork`, a subtree `kill`, a placed
/// `load` with a cell and an accelerator binding, a `reparent` with a CPU
/// set, an `answer` naming what was shown, the host's grant of an
/// accelerator handle, a `save`, its reply, a tracked diff `save`, its
/// reply, a `list` reply with a place in the tree, a `list` from a number
/// on, a part of a listing, an `unwatch`, a signal from the host, an
/// accelerator with its key, the adds waiting for the operator, a `policy`
/// that opens the deny floor, a scoped `kill`, an image that stays loaded and
/// a `run` of one with budgets.
const V19_RUN: &str = "015a130107000000b50000000500000068656c6c6f00000000010000000500000068656c6c6f0100000003000000413d3101000000020000002f66010000007801010300000005000000746f6f6c7300000000100000000000e40b540200000010000000040000000102000000008c52700014bb01bb01020a000202200100ffff0102010c00000000000000fa00dc05000001010000000400000066616b658000040000006368617400000040000000000000000000000000f401000004000000";
const V19_POLICY: &str = "015a1311160000001500000003000000010100000080c0a8010520901f901f0100";
const V19_SCOPED: &str = "015a1313170000000f000000090000000106050000000400000000";
const V19_FORK: &str = "015a1305080000000a00000003000000020000000000";
const V19_KILL_TREE: &str = "015a130609000000050000000400000001";
const V19_LOAD: &str = "015a130f0a000000a90000000010000000000000010202000a88138877665544332211010300000005000000746f6f6c7300000000100000000000e40b540200000010000000040000000102000000008c52700014bb01bb01020a000202200100ffff0102010c00000000000000fa00dc0500000100000005000000746f6f6c73020000000100010000000400000066616b658000040000006368617400000040000000000000000000000000f401000004000000";
const V19_REPARENT: &str = "015a13100c0000001000000005000000000000000c00000000000000";
const V19_ANSWER: &str = "015a131b0d00000085000000020000000107000000030000006e6574040000006874747003000000312e32020505050505050505050505050505050505050505050505050505050505050505050505050505050505050505050505050505050505050505050505050505050501ffffffffffffffffffffffffffffffffffffffffffffffff0106000000707974686f6e00";
const V19_GRANT: &str = "015a13170e0000002b00000007000000020100000000000040000000000000000000000000f40100000400000080020400000063686174";
const V19_SAVE: &str = "015a130e0f00000012000000050000000202000a89130900000000000000";
const V19_SAVED: &str = "015a13810f000000110000000700000000000000030000100000000000";
const V19_SAVE_DIFF: &str =
    "015a130e100000001c000000050000000202000a8913090000000000000000030300000000000000";
const V19_SAVED_DIFF: &str =
    "015a138110000000190000000700000000000000030000100000000000edfe000000000000";
const V19_LIST: &str = "015a13810b00000058000000dc050000000000000402000000010000000500000068656c6c6f000100000000010000000100000061ffffffffffffffffffffffffffffffffffffffffffffffff00020000000400000069646c6501002000000000000000";

const V19_FROM: &str = "015a13221100000009000000030000000200000000";
const V19_UNWATCH: &str = "015a1323120000001000000078563412020000000300000009000000";
const V19_SIGNAL: &str = "015a1306130000000600000007000000000f";
const V19_ACCEL: &str = "015a131c14000000640000000400000066616b65010000000303030303030303030303030303030303030303030303030303030303030303000000000000000000000000000000000000000000000000abababababababababababababababababababababababababababababababab";
const V19_APPROVALS: &str = "015a13811500000091000000090000000000000007010000000300000007000000030000006e6574040000006874747003000000312e32020505050505050505050505050505050505050505050505050505050505050505050505050505050505050505050505050505050505050505050505050505050501ffffffffffffffffffffffffffffffffffffffffffffffff0106000000707974686f6e00";
const V19_PART: &str = "015a1381110000002800000009000000000000000c0500000009000000010000000401000000040000000400000069646c650000";

const V19_CONNECT: &str = "015a13241800000006000000030000005000";
const V19_BYTES: &str = "015a1325180000000f000000090000000700000001020000006869";
const V19_VOLUMES: &str = "015a132b1a00000000000000";
const V19_VOLUME_CREATE: &str = "015a132c1b000000140000000400000064617461000200004000000000010000";
const V19_VOLUME_CREATE_MOST: &str =
    "015a132c1b00000018000000040000006461746100020000400000000001000000100000";
const V19_VOLUME_GROW: &str = "015a132f220000001000000004000000646174610004000000000000";
const V19_VOLUME_ROOM: &str = "015a13811a000000380000000900000000000000110100000004000000646174610002000040000000000100000103000000010010000000800000010500000002000000";
const V19_VOLUME_REMOVE: &str = "015a132d1c000000080000000400000064617461";
const V19_LOAD_VOLUME: &str = "015a130f1d0000005f00000009000000000000000000000000000000000000000000000000000000010000000400000066616b658000040000006368617400000040000000000000000000000000f401000004000000010000000400000064617461040000006461746100";
const V19_RUN_VOLUME: &str = "015a13011e000000850000000700000063707974686f6e0d00000063707974686f6e2d66696c657303000000100000002f7573722f62696e2f707974686f6e33020000002d63080000007072696e742831290100000006000000484f4d453d2f01000000070000002f6272616e63680100000031010002010000000400000064617461050000002f646174610100000000";
const V19_GRANT_VOLUME: &str =
    "015a13171f0000002000000003000000030400000064617461050000002f6461746100040400000064617461";
const V19_VOLUMES_HELD: &str = "015a13811a0000002600000009000000000000000e0100000004000000646174610002000040000000000100000103000000";
const V19_NEWER: &str =
    "015a13811d0000001d00000009000000000000000f0100000001000000010000000400000064617461";
const V19_VOLUME_GRANTS: &str = "015a138120000000290000000900000000000000060100000001000000020000000303000000000404000000646174610000000000";
const V19_USAGE: &str = "015a132e21000000080000000500000000000000";
const V19_USAGE_ROW: &str = "015a1381210000005800000009000000000000001001000000010000000102000000000000000300000000000000001000000000000000000010000000000105000000000000000300000000040000010000004000000001000000010600000000000000";
const V19_LOAD_IMAGE: &str = "015a1330220000003600000000100000000000000202000a881307000000000000000707070707070707070707070707070707070707070707070707070707070707";
const V19_RUN_IMAGE: &str = "015a13012300000053000000000000000000000000000000000000000000000000000c070707070707070707070707070707070707070707070707070707070707070703020000040000000000100000000000001a71180200000000000000";
const V19_BYTES_BACK: &str = "015a1386180000000b000000070000000002000000796f";

/// The host speaks version 19 as the version-19 code did (design D20 of
/// `add-cell-hierarchy`): its requests are the same bytes, and it reads
/// that code's frames. Version 20 writes them alike.
#[test]
fn the_host_speaks_version_19() {
    let load = Request::Load {
        size: 4096,
        template: true,
        host: Host {
            ip: [10, 0, 2, 2],
            port: 5000,
            token: 0x1122_3344_5566_7788,
        },
        placement: placed(),
        bind: vec![bound(b"tools", 2, rights::OBSERVE)],
        bind_accel: vec![accel_grant()],
        bind_volume: Vec::new(),
    };
    let scoped = Request::Scoped {
        root: 9,
        save: true,
        request: Box::new(Request::Kill(4)),
    };
    let requests = [
        (V19_LOAD, 10, load),
        (V19_SCOPED, 23, scoped),
        (
            V19_RUN,
            7,
            Request::Run(Run {
                image: b"hello".to_vec(),
                argv: vec![b"hello".to_vec()],
                envp: vec![b"A=1".to_vec()],
                files: vec![(b"/f".to_vec(), b"x".to_vec())],
                input: true,
                placement: placed(),
                watch: true,
                accel: vec![accel_grant()],
                ..Run::default()
            }),
        ),
        (V19_FORK, 8, Request::fork(3, 2)),
        (V19_KILL_TREE, 9, Request::KillTree(4)),
        (
            V19_POLICY,
            22,
            Request::Policy {
                cell: 3,
                egress: Egress::Rules(vec![Rule {
                    proto: Proto::Tcp,
                    addr: [192, 168, 1, 5],
                    prefix: 32,
                    lo: 8080,
                    hi: 8080,
                    opens: true,
                }]),
                ceiling: Some(Egress::None),
            },
        ),
        (
            V19_REPARENT,
            12,
            Request::Reparent {
                cell: 5,
                to: 0,
                cpus: 0b1100,
            },
        ),
        (
            V19_ANSWER,
            13,
            Request::Answer {
                id: 2,
                approve: true,
                shown: Some(Box::new(net_add())),
            },
        ),
        (V19_ACCEL, 20, fake_accel()),
        (V19_GRANT, 14, accel_handle()),
        (V19_SAVE, 15, save(false, None)),
        (V19_SAVE_DIFF, 16, save(true, Some(3))),
        (
            V19_FROM,
            17,
            Request::From {
                from: 3,
                request: Box::new(Request::List),
            },
        ),
        (
            V19_UNWATCH,
            18,
            Request::Unwatch {
                id: 0x1234_5678,
                cells: vec![3, 9],
            },
        ),
        (
            V19_SIGNAL,
            19,
            Request::Signal {
                cell: 7,
                sig: 15,
                group: false,
                tree: false,
            },
        ),
        (V19_USAGE, 33, Request::Usage { from: 5, cell: 0 }),
        (V19_LOAD_IMAGE, 34, load_image()),
        (
            V19_RUN_IMAGE,
            35,
            Request::Run(Run {
                digest: Some([7; 32]),
                budgets: BUDGETS,
                ..Run::default()
            }),
        ),
        (V19_CONNECT, 24, Request::Connect { cell: 3, port: 80 }),
        (
            V19_BYTES,
            24,
            Request::Bytes {
                connection: 9,
                piece: Piece {
                    taken: 7,
                    end: End::Shut,
                    data: b"hi".to_vec(),
                },
            },
        ),
    ];
    for (hex, id, request) in requests.iter().chain(&volume_requests()) {
        assert_eq!(
            request.encode_as(PREVIOUS, *id),
            Ok(unhex(hex)),
            "{request:?}"
        );
        // Version 20: the same frame.
        let mut same = unhex(hex);
        same[2] = VERSION;
        assert_eq!(request.encode(*id), same, "{request:?}");
        let found = host_frames(&unhex(hex));
        assert_eq!(found[0].version, PREVIOUS);
        assert_eq!(Request::decode(&found[0]).as_ref(), Ok(request));
        // The kernel takes only its own version.
        assert_eq!(
            items(&unhex(hex))[0],
            Item::Bad {
                id: *id,
                error: Error::Version
            }
        );
    }
    for (hex, id, reply) in volume_replies() {
        let found = host_frames(&unhex(hex));
        assert_eq!(Message::decode(&found[0]).as_ref(), Ok(&reply));
        assert_eq!(reply.encode_as(PREVIOUS, id), unhex(hex));
    }
    let usage = Message::Done {
        ns: 9,
        body: Body::Usage(vec![usage_row()]),
    };
    let found = host_frames(&unhex(V19_USAGE_ROW));
    assert_eq!(Message::decode(&found[0]).as_ref(), Ok(&usage));
    assert_eq!(usage.encode_as(PREVIOUS, 33), unhex(V19_USAGE_ROW));
    let back = Message::Bytes(Piece {
        taken: 7,
        end: End::Open,
        data: b"yo".to_vec(),
    });
    let found = host_frames(&unhex(V19_BYTES_BACK));
    assert_eq!(Message::decode(&found[0]), Ok(back.clone()));
    assert_eq!(back.encode_as(PREVIOUS, 24), unhex(V19_BYTES_BACK));
    let ended = Message::Ended {
        cell: 4,
        state: State::Killed,
        signal: Some(15),
    };
    assert_eq!(
        Message::decode(&host_frames(&ended.encode_as(PREVIOUS, 2))[0]),
        Ok(ended)
    );
    let saved = Message::Done {
        ns: 7,
        body: Body::Saved {
            bytes: 1 << 20,
            export_id: 0xfeed,
        },
    };
    assert_eq!(
        Message::decode(&host_frames(&unhex(V19_SAVED_DIFF))[0]),
        Ok(saved.clone())
    );
    assert_eq!(saved.encode_as(PREVIOUS, 16), unhex(V19_SAVED_DIFF));
    let saved = Message::Done {
        ns: 7,
        body: Body::Bytes(1 << 20),
    };
    assert_eq!(
        Message::decode(&host_frames(&unhex(V19_SAVED))[0]),
        Ok(saved.clone())
    );
    assert_eq!(saved.encode_as(PREVIOUS, 15), unhex(V19_SAVED));
    let list = Message::Done {
        ns: 1500,
        body: Body::List(vec![
            CellInfo {
                id: 1,
                image: b"hello".to_vec(),
                state: State::Running,
                tree: Some(TreeInfo {
                    parent: 0,
                    root: 1,
                    label: b"a".to_vec(),
                    limits: Limits::NONE,
                    egress: Egress::None,
                    module: false,
                    modules: None,
                }),
            },
            CellInfo {
                id: 2,
                image: b"idle".to_vec(),
                state: State::Suspended { bytes: 8192 },
                tree: None,
            },
        ]),
    };
    let found = host_frames(&unhex(V19_LIST));
    assert_eq!(Message::decode(&found[0]), Ok(list.clone()));
    assert_eq!(list.encode_as(PREVIOUS, 11), unhex(V19_LIST));
    let part = Message::Done {
        ns: 9,
        body: Body::Part {
            next: 5,
            end: 9,
            left_out: 1,
            body: Box::new(Body::List(vec![CellInfo {
                id: 4,
                image: b"idle".to_vec(),
                state: State::Running,
                tree: None,
            }])),
        },
    };
    let found = host_frames(&unhex(V19_PART));
    assert_eq!(Message::decode(&found[0]), Ok(part.clone()));
    assert_eq!(part.encode_as(PREVIOUS, 17), unhex(V19_PART));
    let waiting = Message::Done {
        ns: 9,
        body: Body::Approvals(vec![(3, net_add())]),
    };
    let found = host_frames(&unhex(V19_APPROVALS));
    assert_eq!(Message::decode(&found[0]), Ok(waiting.clone()));
    assert_eq!(waiting.encode_as(PREVIOUS, 21), unhex(V19_APPROVALS));
}

/// Design D6 of `floor-openings-per-cell`: a rule that opens the deny
/// floor is read where a cell's egress policy is, the host's to say or the
/// kernel's to show, and malformed anywhere else. The version before knows
/// it too.
#[test]
fn only_a_cells_policy_opens_the_floor() {
    use crate::cell::{Approval, CellRequest};
    let rule = |opens| Rule {
        proto: Proto::Tcp,
        addr: [192, 168, 1, 5],
        prefix: 32,
        lo: 8080,
        hi: 8080,
        opens,
    };
    let policy = |opens| Egress::Rules(vec![rule(false), rule(opens)]);
    let placed = |egress, ceiling| Placement {
        egress,
        ceiling,
        ..placed()
    };
    let run = |placement| {
        Request::Run(Run {
            placement,
            ..Run::default()
        })
    };
    let set = |egress, ceiling| Request::Policy {
        cell: 3,
        egress,
        ceiling,
    };
    let approve = |egress| Request::Answer {
        id: 2,
        approve: true,
        shown: Some(Box::new(Approval {
            egress,
            ..net_add()
        })),
    };
    let relayed = |request| Request::Scoped {
        root: 9,
        save: true,
        request: Box::new(request),
    };
    let (open, shut) = (|| policy(true), || policy(false));
    for request in [
        run(placed(open(), None)),
        set(open(), Some(shut())),
        approve(open()),
        relayed(set(open(), None)),
    ] {
        for version in [PREVIOUS, VERSION] {
            let bytes = request.encode_as(version, 1).unwrap();
            let read = Request::decode(&host_frames(&bytes)[0]);
            assert_eq!(read.as_ref(), Ok(&request), "version {version}");
        }
    }
    let floor = |deny, carved, index| Request::Floor {
        deny: vec![rule(deny)],
        carved: vec![rule(carved)],
        index: vec![rule(index)],
    };
    for request in [
        run(placed(shut(), Some(open()))),
        set(shut(), Some(open())),
        floor(true, false, false),
        floor(false, true, false),
        floor(false, false, true),
        Request::LoadModule {
            template: 1,
            name: b"net".to_vec(),
            version: b"1".to_vec(),
            digest: [0; 64],
            unsigned: false,
            egress: open(),
            min: Limits::NONE,
        },
    ] {
        let frame = &frames(&request.encode(1))[0];
        assert_eq!(Request::decode(frame), Err(Error::Malformed), "{request:?}");
    }
    let narrow = |egress, ceiling| CellRequest::Narrow {
        cell: b"py".to_vec(),
        egress,
        ceiling,
    };
    for (request, right) in [
        (narrow(shut(), Some(shut())), true),
        (narrow(open(), None), false),
        (narrow(shut(), Some(open())), false),
    ] {
        let read = CellRequest::decode(&request.encode(1));
        assert_eq!(read.is_ok(), right, "{request:?}");
    }
    let list = Message::Done {
        ns: 1,
        body: Body::List(vec![CellInfo {
            id: 1,
            image: b"hello".to_vec(),
            state: State::Running,
            tree: Some(TreeInfo {
                parent: 0,
                root: 1,
                label: b"a".to_vec(),
                limits: Limits::NONE,
                egress: open(),
                module: false,
                modules: None,
            }),
        }]),
    };
    for version in [PREVIOUS, VERSION] {
        let read = Message::decode(&host_frames(&list.encode_as(version, 1))[0]);
        assert_eq!(read.as_ref(), Ok(&list), "version {version}");
    }
}

/// An add of `http` waiting.
fn net_add() -> crate::cell::Approval {
    crate::cell::Approval {
        cell: 7,
        label: b"net".to_vec(),
        module: b"http".to_vec(),
        version: b"1.2".to_vec(),
        egress: Egress::Full,
        grants: crate::cell::Grants {
            digest: [5; 64],
            unsigned: true,
            limits: Limits::NONE,
            files: Some(b"python".to_vec()),
            delegate: None,
        },
    }
}

/// An approval that says less than what was shown, or one byte more, is no
/// answer.
#[test]
fn an_answer_names_what_was_shown() {
    let named = Request::Answer {
        id: 2,
        approve: true,
        shown: Some(Box::new(net_add())),
    };
    let whole = named.encode(13);
    assert_eq!(Request::decode(&frames(&whole)[0]), Ok(named));
    let mut frame = frames(&whole).remove(0);
    frame.payload.push(0);
    assert_eq!(Request::decode(&frame), Err(Error::Malformed));
    // Five bytes alone are the answer that names nothing.
    let bytes = whole[HEADER_LEN..].to_vec();
    for len in 6..bytes.len() {
        frame.payload = bytes[..len].to_vec();
        assert_eq!(Request::decode(&frame), Err(Error::Malformed), "{len}");
    }
}

/// Frames the version-7 code (`ade5278`) wrote: a placed and watched
/// `run`, a `reparent` with a CPU set and an `answer`.
const V7_RUN: &str = "015a070107000000b50000000500000068656c6c6f00000000010000000500000068656c6c6f0100000003000000413d3101000000020000002f66010000007801010300000005000000746f6f6c7300000000100000000000e40b540200000010000000040000000102000000008c52700014bb01bb01020a000202200100ffff0102010c00000000000000fa00dc05000001010000000400000066616b658000040000006368617400000040000000000000000000000000f401000004000000";
const V7_REPARENT: &str = "015a07100c0000001000000005000000000000000c00000000000000";
const V7_ANSWER: &str = "015a071b0d000000050000000200000001";

/// Version 7 is refused as a whole (design D20 of `add-cell-hierarchy`:
/// the host speaks 19 and 20): nothing is written in it, and none of its
/// frames is read, the version-7 code's own nor one of any kind of a
/// later version, request or reply.
#[test]
fn version_7_is_refused_whole() {
    let mut old = vec![unhex(V7_RUN), unhex(V7_REPARENT), unhex(V7_ANSWER)];
    let later = [
        Request::Run(run_request()),
        Request::Accels,
        accel_handle(),
        bound_load(Vec::new()),
        Request::Modules,
        Request::ModuleRequests,
        Request::Kill(3),
        Request::List,
        save(false, None),
        save(true, Some(3)),
    ];
    for request in &later {
        assert_eq!(request.encode_as(7, 1), Err(Error::Version), "{request:?}");
        let mut f = request.encode(1);
        f[2] = 7;
        old.push(f);
    }
    for f in &old {
        let found = host_frames(f);
        assert_eq!(found[0].version, 7);
        assert_eq!(Request::decode(&found[0]), Err(Error::Version), "{f:x?}");
    }
    for reply in [
        Message::Done {
            ns: 1,
            body: Body::Bytes(8),
        },
        Message::Done {
            ns: 1,
            body: Body::Cell(4),
        },
        Message::Output {
            cell: 4,
            data: b"hi".to_vec(),
        },
    ] {
        let mut f = reply.encode(2);
        f[2] = 7;
        assert_eq!(
            Message::decode(&host_frames(&f)[0]),
            Err(Error::Version),
            "{reply:?}"
        );
    }
}

/// A `save` of cell 5 to the host at 10.0.2.2:5001, tracked or not, a
/// diff one since the export id `since`.
fn save(track: bool, since: Option<u64>) -> Request {
    Request::Save {
        cell: 5,
        host: Host {
            ip: [10, 0, 2, 2],
            port: 5001,
            token: 9,
        },
        track,
        since,
    }
}

/// An accelerator handle `run` gives its cell.
fn accel_grant() -> AccelGrant {
    AccelGrant {
        accel: b"fake".to_vec(),
        rights: rights::INFER,
        label: b"chat".to_vec(),
        budget: AccelBudget {
            mem: 1 << 30,
            kv_host: 0,
            time: 500,
            sessions: 4,
        },
    }
}

/// The host's grant of an accelerator handle (`rhizo grant accel`).
fn accel_handle() -> Request {
    Request::Grant {
        to: 7,
        object: Grantable::Accel {
            accel: 1,
            budget: accel_grant().budget,
        },
        rights: rights::INFER | rights::STATS,
        label: b"chat".to_vec(),
    }
}

/// A load whose cell takes an accelerator handle under its sessions'
/// label `chat` (`load --bind-accel`), and the cell handles `bind`.
fn bound_load(bind: Vec<Bind>) -> Request {
    Request::Load {
        size: 9,
        template: false,
        host: Host::default(),
        placement: Placement::root(),
        bind,
        bind_accel: vec![accel_grant()],
        bind_volume: Vec::new(),
    }
}

/// A request of each kind that names a volume, as version 19 wrote it.
fn volume_requests() -> [(&'static str, u32, Request); 8] {
    let mut load = bound_load(Vec::new());
    if let Request::Load { bind_volume, .. } = &mut load {
        bind_volume.push(volume_bind(b"data"));
    }
    let run = Request::Run(Run {
        volumes: vec![volume_grant(b"data")],
        ..run_request()
    });
    let grant = Request::Grant {
        to: 3,
        object: Grantable::Volume {
            name: b"data".to_vec(),
            at: b"/data".to_vec(),
        },
        rights: rights::READ,
        label: b"data".to_vec(),
    };
    let create = |most| Request::VolumeCreate {
        name: b"data".to_vec(),
        shape: volume().shape,
        most,
    };
    let grow = Request::VolumeGrow {
        name: b"data".to_vec(),
        blocks: 1024,
        files: 0,
    };
    let remove = Request::VolumeRemove(b"data".to_vec());
    [
        (V19_VOLUMES, 26, Request::Volumes),
        (V19_VOLUME_CREATE, 27, create(None)),
        (V19_VOLUME_CREATE_MOST, 27, create(Some(4096))),
        (V19_VOLUME_GROW, 34, grow),
        (V19_VOLUME_REMOVE, 28, remove),
        (V19_LOAD_VOLUME, 29, load),
        (V19_RUN_VOLUME, 30, run),
        (V19_GRANT_VOLUME, 31, grant),
    ]
}

fn volume() -> VolumeInfo {
    VolumeInfo {
        name: b"data".to_vec(),
        shape: VolumeShape {
            blocks: 512,
            files: 64,
            cache: 256,
        },
        held: Some(3),
        room: None,
    }
}

fn with_room() -> VolumeInfo {
    let room = VolumeRoom {
        blocks: 4096,
        files: 32768,
        used: Some((5, 2)),
    };
    VolumeInfo {
        room: Some(room),
        ..volume()
    }
}

/// A reply of each kind that names one, as version 19 wrote it.
fn volume_replies() -> [(&'static str, u32, Message); 4] {
    let held = GrantInfo {
        id: 1,
        holder: 2,
        object: Held::Volume(3),
        rights: rights::READ,
        label: b"data".to_vec(),
        grantor: 0,
        parent: None,
    };
    let newer = Body::Newer {
        cells: vec![1],
        volumes: vec![b"data".to_vec()],
    };
    let done = |body| Message::Done { ns: 9, body };
    [
        (V19_VOLUMES_HELD, 26, done(Body::Volumes(vec![volume()]))),
        (V19_VOLUME_ROOM, 26, done(Body::Volumes(vec![with_room()]))),
        (V19_NEWER, 29, done(newer)),
        (V19_VOLUME_GRANTS, 32, done(Body::Grants(vec![held]))),
    ]
}

fn usage_row() -> UsageInfo {
    UsageInfo {
        cell: 1,
        cpu: Some(CpuTime {
            ns: 2,
            counted_ns: 3,
        }),
        memory: 4096,
        memory_limit: 1 << 28,
        open: Some(OpenUse {
            files: 5,
            descriptors: 3,
            descriptor_limit: 1024,
            sockets: 1,
            socket_limit: 64,
            sessions: 1,
            tokens: Some(6),
        }),
    }
}

/// What a cell uses, cut short or with a flag that is no flag, is refused.
#[test]
fn malformed_usage_is_refused() {
    let body = Body::Usage(vec![usage_row()]);
    let reply = Message::Done { ns: 1, body }.encode(1);
    let good = frames(&reply)[0].clone();
    assert!(Message::decode(&good).is_ok());
    // After the time, the tag, the count and the cell; after 40 bytes more;
    // after 28 more.
    malformed(&good, &[17, 17 + 33, 17 + 33 + 29]);
}

/// Every cut of the body of reply `good`, and a 2 for each of its `flags`,
/// is refused.
fn malformed(good: &Frame, flags: &[usize]) {
    for len in 8..good.payload.len() {
        let mut cut = good.clone();
        cut.payload.truncate(len);
        assert_eq!(Message::decode(&cut), Err(Error::Malformed), "{len} bytes");
    }
    for &flag in flags {
        let mut bad = good.clone();
        assert_eq!(bad.payload[flag], 1);
        bad.payload[flag] = 2;
        assert_eq!(Message::decode(&bad), Err(Error::Malformed), "{flag}");
    }
}

/// A row of a volume with how far it can grow, cut short or with a flag
/// that is no flag, is refused.
#[test]
fn malformed_room_is_refused() {
    let body = Body::Volumes(vec![with_room()]);
    let reply = Message::Done { ns: 1, body }.encode(1);
    let good = frames(&reply)[0].clone();
    assert!(Message::decode(&good).is_ok());
    // After the time, the tag, the count, the name and the shape; after its
    // number; after the room.
    malformed(&good, &[33, 33 + 5, 33 + 5 + 9]);
}

/// Budgets that change something.
const BUDGETS: Budgets = Budgets {
    net: Some(Some(NetBudget {
        bps: 1 << 20,
        conns: 4,
    })),
    deadline: Some(Some((9_000_000_000, OnDeadline::Kill))),
};

fn load_image() -> Request {
    Request::LoadImage {
        size: 4096,
        host: Host {
            ip: [10, 0, 2, 2],
            port: 5000,
            token: 7,
        },
        digest: [7; 32],
    }
}

/// The files of a cell are version 20's (design D8 of `add-web-chat`): the
/// version before cannot ask for them, whole or wrapped by a scope, nor read
/// them. Cut short, that is refused.
#[test]
fn reading_files_needs_version_20() {
    let files = Request::Files {
        cell: 3,
        path: b"/work".to_vec(),
        after: b"a".to_vec(),
    };
    let read = Request::ReadFile {
        cell: 3,
        path: b"/work/a".to_vec(),
        at: 1 << 40,
        len: 9,
    };
    for request in [files, read] {
        let scoped = Request::Scoped {
            root: 9,
            save: true,
            request: Box::new(request.clone()),
        };
        for request in [request, scoped] {
            let mut old = request.encode(1);
            let good = frames(&old)[0].clone();
            assert_eq!(Request::decode(&good).as_ref(), Ok(&request));
            assert_eq!(request.encode_as(PREVIOUS, 1), Err(Error::Version));
            old[2] = PREVIOUS;
            let read = Request::decode(&host_frames(&old)[0]);
            assert_eq!(read, Err(Error::UnknownKind));
            let mut cut = good;
            cut.payload.pop();
            assert_eq!(Request::decode(&cut), Err(Error::Malformed));
        }
    }
}

/// Names of a directory and bytes of a file, cut short or with a kind or a
/// flag that is none, are refused.
#[test]
fn malformed_files_are_refused() {
    let rows = vec![FileInfo {
        name: b"a".to_vec(),
        kind: FileKind::Dir,
    }];
    let good = |body| frames(&Message::Done { ns: 1, body }.encode(1))[0].clone();
    // After the time and the tag; after the count and the name.
    malformed(&good(Body::Files { rows, more: true }), &[9]);
    let rows = vec![FileInfo {
        name: b"a".to_vec(),
        kind: FileKind::Mount,
    }];
    let mut bad = good(Body::Files { rows, more: false });
    *bad.payload.last_mut().unwrap() = 5;
    assert_eq!(Message::decode(&bad), Err(Error::Malformed));
    let data = b"hi".to_vec();
    malformed(&good(Body::File { size: 7, data }), &[]);
}

/// A run of an image that also takes files from elsewhere is refused.
#[test]
fn a_run_of_an_image_has_its_files_only() {
    let both = Request::Run(Run {
        digest: Some([7; 32]),
        files_from: b"cpython-files".to_vec(),
        ..Run::default()
    });
    let read = Request::decode(&frames(&both.encode(1))[0]);
    assert_eq!(read, Err(Error::Malformed));
}

fn volume_grant(name: &[u8]) -> VolumeGrant {
    VolumeGrant {
        name: name.to_vec(),
        at: b"/data".to_vec(),
        write: true,
    }
}

fn volume_bind(label: &[u8]) -> VolumeBind {
    VolumeBind {
        label: label.to_vec(),
        name: b"data".to_vec(),
        write: false,
    }
}

/// Lists of volumes are checked when read: a label bound twice (the second
/// volume would stay attached for no cell), a volume given twice to a cell,
/// a list that is said to follow and holds none, an unknown bit in `run`'s
/// `watch` byte, a right a volume has not.
#[test]
fn malformed_volume_lists_are_refused() {
    let refused = |bytes: Vec<u8>| {
        let read = Request::decode(&frames(&bytes)[0]);
        assert_eq!(read, Err(Error::Malformed), "{bytes:x?}");
    };
    let load = |labels: &[&[u8]]| {
        let mut load = bound_load(Vec::new());
        if let Request::Load { bind_volume, .. } = &mut load {
            *bind_volume = labels.iter().map(|l| volume_bind(l)).collect();
        }
        load
    };
    let good = load(&[b"data", b"cache"]);
    assert_eq!(Request::decode(&frames(&good.encode(1))[0]), Ok(good));
    refused(load(&[b"data", b"cache", b"data"]).encode(1));
    let mut none = load(&[]).encode(1);
    none.extend([0; 4]);
    none[8] += 4; // the length
    refused(none);

    let run = |names: &[&[u8]]| {
        Request::Run(Run {
            volumes: names.iter().map(|n| volume_grant(n)).collect(),
            ..Run::default()
        })
    };
    refused(run(&[b"data", b"data"]).encode(1));
    // `watch` is the byte before the (empty) list of accelerators.
    let plain = run(&[]).encode(1);
    let watch = plain.len() - 5;
    assert_eq!(plain[watch], 0);
    let mut unknown = plain.clone();
    unknown[watch] = 4;
    refused(unknown);
    let mut none = plain;
    none[watch] = 2;
    none.extend([0; 4]);
    none[8] += 4;
    refused(none);

    refused(
        Request::Grant {
            to: 3,
            object: Grantable::Volume {
                name: b"data".to_vec(),
                at: b"/data".to_vec(),
            },
            rights: rights::READ | rights::INFER,
            label: b"data".to_vec(),
        }
        .encode(1),
    );
}

/// A load's accelerator bindings are one list that holds some, after its
/// cell bindings, written then even if there are none; anything else is
/// refused.
#[test]
fn load_accel_bindings_have_one_encoding() {
    let frame = |payload: Vec<u8>| Frame {
        version: VERSION,
        kind: 0x0f,
        id: 1,
        payload,
    };
    let plain = Request::Load {
        size: 9,
        template: false,
        host: Host::default(),
        placement: Placement::root(),
        bind: Vec::new(),
        bind_accel: Vec::new(),
        bind_volume: Vec::new(),
    }
    .encode(1);
    let plain = plain[HEADER_LEN..].to_vec();
    let empty = 0u32.to_le_bytes().to_vec();
    let bound = bound_load(Vec::new()).encode(1)[HEADER_LEN..].to_vec();
    assert_eq!(bound[..plain.len()], plain[..]);
    assert_eq!(bound[plain.len()..plain.len() + 4], empty[..]);
    for refused in [
        // No cell bindings, then an empty list of accelerator ones.
        [plain.clone(), empty.clone(), empty].concat(),
        // Accelerator bindings cut short.
        bound[..bound.len() - 1].to_vec(),
        // Bytes past them.
        [bound.clone(), vec![0]].concat(),
        // Rights an accelerator has not.
        {
            let mut b = bound.clone();
            let at = plain.len() + 4 + 4 + 4 + 4;
            b[at..at + 2].copy_from_slice(&0x8000u16.to_le_bytes());
            b
        },
    ] {
        assert_eq!(Request::decode(&frame(refused)), Err(Error::Malformed));
    }
    assert_eq!(Request::decode(&frame(bound)), Ok(bound_load(Vec::new())));
}

/// A signal from the host (design D9 of `add-signals`) is a `kill` frame
/// with one more byte. Without it the frame is the kill it always was.
#[test]
fn kill_signal_is_a_kill_with_one_more_byte() {
    let signal = Request::Signal {
        cell: 7,
        sig: 15,
        group: false,
        tree: false,
    };
    let group = Request::Signal {
        cell: 7,
        sig: 2,
        group: true,
        tree: false,
    };
    let tree = Request::Signal {
        cell: 3,
        sig: 64,
        group: false,
        tree: true,
    };
    let f = signal.encode(1);
    assert_eq!(&f[HEADER_LEN..], [7, 0, 0, 0, 0, 15]);
    assert_eq!(&group.encode(1)[HEADER_LEN..], [7, 0, 0, 0, 0, 0x82]);
    assert_eq!(&tree.encode(1)[HEADER_LEN..], [3, 0, 0, 0, 1, 64]);
    // Without its byte, the frame of a kill.
    assert_eq!(
        Request::Kill(7).encode(1),
        [
            &f[..8],
            &5u32.to_le_bytes()[..],
            &f[HEADER_LEN..f.len() - 1]
        ]
        .concat()
    );
    let scoped = Request::Scoped {
        root: 3,
        save: true,
        request: Box::new(tree.clone()),
    };
    for request in [signal, group, tree, scoped] {
        in_both_versions(&request);
    }
}

/// The signal that ended a cell rides at the end of `ended`: absent when
/// none did.
#[test]
fn ended_carries_its_signal() {
    let ended = |signal| Message::Ended {
        cell: 4,
        state: State::Killed,
        signal,
    };
    let with = ended(Some(15)).encode(2);
    let without = ended(None).encode(2);
    assert_eq!(with.len(), without.len() + 1);
    assert_eq!(with[with.len() - 1], 15);
    for signal in [Some(15), None] {
        reply_in_both_versions(&ended(signal));
    }
}

/// `accel` carries the broker's key, last, in both versions the host
/// speaks. No text of the request shows the key.
#[test]
fn accel_carries_its_key() {
    let accel = fake_accel();
    let f = accel.encode(1);
    assert_eq!(f[f.len() - 32..], [0xab; 32]);
    assert_eq!(Request::decode(&frames(&f)[0]).as_ref(), Ok(&accel));
    let shown = std::format!("{accel:?}");
    assert!(
        shown.contains("key: AccelKey,") || shown.contains("key: AccelKey }"),
        "{shown}"
    );
    let scoped = Request::Scoped {
        root: 3,
        save: true,
        request: Box::new(accel.clone()),
    };
    for request in [accel, scoped] {
        in_both_versions(&request);
    }
}

fn fake_accel() -> Request {
    Request::Accel {
        name: b"fake".to_vec(),
        models: vec![[3; 32]],
        budget: AccelBudget::default(),
        key: AccelKey([0xab; 32]),
    }
}

/// A forged count in `unwatch` (design D1 of `end-watches`) allocates
/// nothing.
#[test]
fn unwatch_counts_are_checked() {
    let mut f = Request::Unwatch {
        id: 1,
        cells: vec![],
    }
    .encode(1);
    let n = f.len();
    f[n - 4..].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(Request::decode(&frames(&f)[0]), Err(Error::Malformed));
}

/// What a published connection sends is checked (design D4 of
/// `publish-ports`): its size, how it ends, no byte more.
#[test]
fn pieces_of_a_published_connection_are_checked() {
    let piece = |n| Piece {
        taken: u32::MAX,
        end: End::Shut,
        data: vec![7; n],
    };
    let bytes = |n| Request::Bytes {
        connection: 9,
        piece: piece(n),
    };
    let connect = Request::Connect { cell: 3, port: 80 };
    for request in [connect, bytes(0), bytes(MAX_PIECE)] {
        assert_eq!(
            Request::decode(&frames(&request.encode(1))[0]).as_ref(),
            Ok(&request)
        );
        in_both_versions(&request);
    }
    let back = Message::Bytes(piece(MAX_PIECE));
    assert_eq!(
        Message::decode(&frames(&back.encode(9))[0]).as_ref(),
        Ok(&back)
    );
    // One byte too many, whoever sends it.
    let refused = Err(Error::Malformed);
    let many = bytes(MAX_PIECE + 1).encode(1);
    assert_eq!(Request::decode(&frames(&many)[0]), refused);
    let many = Message::Bytes(piece(MAX_PIECE + 1)).encode(9);
    assert_eq!(Message::decode(&frames(&many)[0]), Err(Error::Malformed));
    // An end that is none, a length past the data, a byte after them.
    let good = bytes(0).encode(1);
    let end = HEADER_LEN + 8;
    let mut bad = good.clone();
    bad[end] = 3;
    assert_eq!(Request::decode(&frames(&bad)[0]), refused);
    let mut bad = good.clone();
    bad[end + 1] = 1;
    assert_eq!(Request::decode(&frames(&bad)[0]), refused);
    let mut long = frames(&good)[0].clone();
    long.payload.push(0);
    assert_eq!(Request::decode(&long), refused);
}

/// Frames of other versions than 19 and 20 are read only as far as naming
/// the kernel goes: version 7 is no longer spoken (spec `control-plane`,
/// protocol versions on both sides).
#[test]
fn version_7_kernels_are_only_named() {
    assert_eq!(Request::List.encode_as(7, 1), Err(Error::Version));
    // A version-7 kernel's hello and refusals name it; nothing else of it
    // is read.
    let mut hello = Message::Hello { version: 7 }.encode(0);
    hello[2] = 7;
    let mut failed = Message::Failed {
        ns: 0,
        error: Error::Version,
        message: Vec::new(),
    }
    .encode(4);
    failed[2] = 7;
    let mut done = Message::Done {
        ns: 0,
        body: Body::None,
    }
    .encode(5);
    done[2] = 7;
    let mut stream = hello;
    stream.extend(failed);
    stream.extend(done);
    let found = host_frames(&stream);
    assert_eq!(found.len(), 3);
    assert_eq!(
        Message::decode(&found[0]),
        Ok(Message::Hello { version: 7 })
    );
    assert!(matches!(
        Message::decode(&found[1]),
        Ok(Message::Failed {
            error: Error::Version,
            ..
        })
    ));
    assert_eq!(Message::decode(&found[2]), Err(Error::Version));
    assert_eq!(Request::decode(&found[2]), Err(Error::Version));
}

/// Malformed tree requests are refused when read (spec `control-plane`,
/// malformed tree request): an unknown reservation mode, protocol, egress
/// or parent policy, a nested scoped request, and a scoped one wrapping
/// what is not a request.
#[test]
fn malformed_tree_requests_are_refused() {
    let frame = |bytes: Vec<u8>| frames(&bytes).remove(0);
    let run = Request::Run(Run {
        placement: placed(),
        ..Run::default()
    })
    .encode(1);
    // Offsets from the payload's start of the placement's fields: a
    // default `Run` takes 4 + 4 + 4 + 4 + 4 + 1 bytes before it, and the
    // placement starts with its flag.
    let at = HEADER_LEN + 21 + 1;
    let label = 4 + 5; // `tools`
    let mode = at + 4 + label;
    let egress = mode + 1 + 24;
    let proto = egress + 1 + 4;
    let mut bad = run.clone();
    bad[at - 1] = 2;
    assert_eq!(
        Request::decode(&frame(bad)),
        Err(Error::Malformed),
        "placement flag"
    );
    let mut bad = run.clone();
    bad[mode] = 1;
    assert_eq!(Request::decode(&frame(bad)), Err(Error::Malformed), "mode");
    let mut bad = run.clone();
    bad[egress] = 3;
    assert_eq!(
        Request::decode(&frame(bad)),
        Err(Error::Malformed),
        "egress"
    );
    let mut bad = run.clone();
    bad[proto] = 3;
    assert_eq!(
        Request::decode(&frame(bad)),
        Err(Error::Malformed),
        "protocol"
    );
    // The parent policy, after the two rules and the ceiling.
    let ope = proto + 2 * 10 + 2;
    let mut bad = run;
    assert_eq!(bad[ope], 1, "on_parent_end is `promote`");
    bad[ope] = 2;
    assert_eq!(
        Request::decode(&frame(bad)),
        Err(Error::Malformed),
        "parent end"
    );
    let nested = Request::Scoped {
        root: 1,
        save: true,
        request: Box::new(Request::Scoped {
            root: 2,
            save: true,
            request: Box::new(Request::List),
        }),
    }
    .encode(1);
    assert_eq!(Request::decode(&frame(nested)), Err(Error::Malformed));
    let mut unknown = Request::Scoped {
        root: 1,
        save: true,
        request: Box::new(Request::List),
    }
    .encode(1);
    unknown[HEADER_LEN + 5] = 0x7f;
    assert_eq!(Request::decode(&frame(unknown)), Err(Error::UnknownKind));
    let mut reply = Request::Scoped {
        root: 1,
        save: true,
        request: Box::new(Request::List),
    }
    .encode(1);
    reply[HEADER_LEN + 5] = 0x81; // a message kind
    assert_eq!(Request::decode(&frame(reply)), Err(Error::UnknownKind));
}

/// Grants, revocations, listings and bindings are checked when read (task
/// 2.7 of `add-cell-hierarchy`): an unknown object, a right its object
/// cannot hold, a cut or padded payload, an empty list of bindings (it is
/// written only when there are some); version 4 reads them alike.
#[test]
fn malformed_grant_frames_are_refused() {
    let frame = |kind: u8, payload: Vec<u8>| Frame {
        version: VERSION,
        kind,
        id: 1,
        payload,
    };
    let grant = |object: u8, of: u32, bits: u16| {
        let mut p = 7u32.to_le_bytes().to_vec();
        p.push(object);
        p.extend(of.to_le_bytes());
        p.extend(bits.to_le_bytes());
        p.extend(1u32.to_le_bytes());
        p.push(b'x');
        p
    };
    assert_eq!(
        Request::decode(&frame(0x17, grant(0, 3, rights::MESSAGE))),
        Ok(Request::Grant {
            to: 7,
            object: Grantable::Cell(3),
            rights: rights::MESSAGE,
            label: b"x".to_vec(),
        })
    );
    // An accelerator's: its number and budget after the kind.
    let accel = |bits: u16| {
        let mut p = 7u32.to_le_bytes().to_vec();
        p.push(2);
        p.extend(1u32.to_le_bytes());
        p.extend([0; 24]);
        p.extend(bits.to_le_bytes());
        p.extend(1u32.to_le_bytes());
        p.push(b'x');
        p
    };
    assert_eq!(
        Request::decode(&frame(0x17, accel(rights::INFER))),
        Ok(Request::Grant {
            to: 7,
            object: Grantable::Accel {
                accel: 1,
                budget: AccelBudget::default(),
            },
            rights: rights::INFER,
            label: b"x".to_vec(),
        })
    );
    for (what, payload) in [
        ("object 3", grant(3, 3, rights::MESSAGE)),
        ("message on an accelerator", accel(rights::MESSAGE)),
        ("an accelerator cut", accel(rights::INFER)[..20].to_vec()),
        ("send on a cell", grant(0, 3, rights::SEND)),
        ("control on a channel", grant(1, 3, rights::CONTROL)),
        ("an unknown right", grant(0, 3, 1 << 7)),
        ("every bit", grant(1, 3, u16::MAX)),
        ("cut", grant(0, 3, 0)[..12].to_vec()),
        ("padded", [grant(0, 3, 0), vec![0]].concat()),
    ] {
        assert_eq!(
            Request::decode(&frame(0x17, payload)),
            Err(Error::Malformed),
            "{what}"
        );
    }
    for kind in [0x18, 0x19] {
        assert_eq!(
            Request::decode(&frame(kind, vec![1, 0, 0])),
            Err(Error::Malformed)
        );
        assert_eq!(
            Request::decode(&frame(kind, vec![1, 0, 0, 0, 0])),
            Err(Error::Malformed)
        );
    }
    // A load: no bindings, then an empty list of them, then a count
    // past the bytes.
    let load = Request::Load {
        size: 1,
        template: false,
        host: Host::default(),
        placement: Placement::root(),
        bind: Vec::new(),
        bind_accel: Vec::new(),
        bind_volume: Vec::new(),
    }
    .encode(1);
    let payload = load[HEADER_LEN..].to_vec();
    let empty = [payload.clone(), 0u32.to_le_bytes().to_vec()].concat();
    assert_eq!(Request::decode(&frame(0x0f, empty)), Err(Error::Malformed));
    let long = [payload, 9u32.to_le_bytes().to_vec(), vec![0; 8]].concat();
    assert_eq!(Request::decode(&frame(0x0f, long)), Err(Error::Malformed));
    let old = Frame {
        version: PREVIOUS,
        ..frame(0x17, grant(0, 3, rights::MESSAGE))
    };
    assert!(Request::decode(&old).is_ok());
    let row = |bits: u16| GrantInfo {
        id: 1,
        holder: 2,
        object: Held::Endpoint(6),
        rights: bits,
        label: b"link".to_vec(),
        grantor: 0,
        parent: None,
    };
    let reply = Message::Done {
        ns: 1,
        body: Body::Grants(vec![row(rights::SEND)]),
    };
    let found = frames(&reply.encode(3));
    assert_eq!(Message::decode(&found[0]), Ok(reply.clone()));
    let mut old = found[0].clone();
    old.version = PREVIOUS;
    assert_eq!(Message::decode(&old), Ok(reply));
    let wrong = Message::Done {
        ns: 1,
        body: Body::Grants(vec![row(rights::OBSERVE)]),
    };
    assert_eq!(
        Message::decode(&frames(&wrong.encode(3))[0]),
        Err(Error::Malformed),
        "a cell's right on an endpoint"
    );
}

/// `save`'s tree flag (task 2.7a of `add-cell-hierarchy`) is written only
/// when set: a `save` without it reads as before, and the flag reads only
/// as 1 or 2, in version 4 too.
#[test]
fn save_tree_flag_is_checked() {
    let save = Request::Save {
        cell: 3,
        host: Host::default(),
        track: false,
        since: None,
    }
    .encode(1);
    let payload = save[HEADER_LEN..].to_vec();
    assert_eq!(payload.len(), 4 + 14, "no flag written");
    let frame = |version: u8, tail: &[u8]| Frame {
        version,
        kind: 0x0e,
        id: 1,
        payload: [payload.clone(), tail.to_vec()].concat(),
    };
    assert_eq!(
        Request::decode(&frame(VERSION, &[1])),
        Ok(Request::SaveTree {
            cell: 3,
            host: Host::default(),
        })
    );
    assert_eq!(
        Request::decode(&frame(VERSION, &[2])),
        Ok(Request::SaveViews {
            cell: 3,
            host: Host::default(),
        })
    );
    for tail in [&[0][..], &[3], &[1, 0], &[1, 1], &[2, 0]] {
        assert_eq!(
            Request::decode(&frame(VERSION, tail)),
            Err(Error::Malformed),
            "{tail:?}"
        );
    }
    assert_eq!(
        Request::decode(&frame(PREVIOUS, &[1])),
        Ok(Request::SaveTree {
            cell: 3,
            host: Host::default(),
        })
    );
    assert_eq!(
        Request::decode(&frame(PREVIOUS, &[3])),
        Err(Error::Malformed)
    );
}

/// `save`'s flags (version 7, design D5 of `diff-save`) follow a tree flag
/// of 0, written only when set, the export id only with the diff flag:
/// one encoding each. No flag set, an unknown one, an export id missing
/// or one without the diff flag, are refused.
#[test]
fn save_flags_have_one_encoding() {
    let plain = save(false, None).encode(1)[HEADER_LEN..].to_vec();
    let id = 0x0102_0304_0506_0708u64.to_le_bytes();
    let frame = |version: u8, tail: &[u8]| Frame {
        version,
        kind: 0x0e,
        id: 1,
        payload: [plain.clone(), tail.to_vec()].concat(),
    };
    for (tail, request) in [
        (vec![0, 1], save(true, None)),
        (
            [&[0, 2][..], &id].concat(),
            save(false, Some(0x0102_0304_0506_0708)),
        ),
        (
            [&[0, 3][..], &id].concat(),
            save(true, Some(0x0102_0304_0506_0708)),
        ),
    ] {
        assert_eq!(
            request.encode(1)[HEADER_LEN..],
            frame(VERSION, &tail).payload
        );
        assert_eq!(Request::decode(&frame(VERSION, &tail)), Ok(request));
    }
    for tail in [
        vec![0, 0],
        vec![0, 4],
        vec![0, 0x81],
        vec![0, 2],
        [&[0, 2][..], &id[..7]].concat(),
        [&[0, 1][..], &id].concat(),
        [&[0, 2][..], &id, &[0]].concat(),
    ] {
        assert_eq!(
            Request::decode(&frame(VERSION, &tail)),
            Err(Error::Malformed),
            "{tail:?}"
        );
    }
}

/// A diff save whose base is not the cell's last tracked save, and a
/// `connect` to a listener whose queue is full, are refused with codes of
/// their own, which both sides name.
#[test]
fn refusals_the_host_acts_on_have_their_codes() {
    for error in [Error::NotTracked, Error::Full] {
        let refused = Message::Failed {
            ns: 1,
            error,
            message: b"cell 5".to_vec(),
        };
        let found = host_frames(&refused.encode(4));
        assert_eq!(Message::decode(&found[0]), Ok(refused));
    }
    // One this side does not know: the byte after the time.
    let mut unknown = Message::Failed {
        ns: 1,
        error: Error::Full,
        message: Vec::new(),
    }
    .encode(4);
    let code = unknown.iter().rposition(|&b| b == 15).unwrap();
    unknown[code] = 0xff;
    let found = host_frames(&unknown);
    assert_eq!(Message::decode(&found[0]), Err(Error::Malformed));
}

/// Bytes of a default placement.
const PLACEMENT_BYTES: usize = 1;

pub(crate) fn bytes() -> impl Strategy<Value = Vec<u8>> {
    proptest::collection::vec(any::<u8>(), 0..24)
}

fn host() -> impl Strategy<Value = Host> {
    (any::<[u8; 4]>(), any::<u16>(), any::<u64>()).prop_map(|(ip, port, token)| Host {
        ip,
        port,
        token,
    })
}

pub(crate) fn limits() -> impl Strategy<Value = Limits> {
    (any::<u64>(), any::<u64>(), any::<u32>(), any::<u32>()).prop_map(
        |(memory, cpu_ns, sockets, cells)| Limits {
            memory,
            cpu_ns,
            sockets,
            cells,
        },
    )
}

pub(crate) fn egress() -> impl Strategy<Value = Egress> {
    let rule = (
        0u8..3,
        any::<[u8; 4]>(),
        any::<u8>(),
        any::<u16>(),
        any::<u16>(),
    )
        .prop_map(|(p, addr, prefix, lo, hi)| Rule {
            proto: [Proto::Tcp, Proto::Udp, Proto::Any][p as usize],
            addr,
            prefix,
            lo,
            hi,
            opens: false,
        });
    prop_oneof![
        Just(Egress::None),
        Just(Egress::Full),
        proptest::collection::vec(rule, 0..4).prop_map(Egress::Rules),
    ]
}

/// A cell's egress policy, whose rules may open the deny floor.
fn policy() -> impl Strategy<Value = Egress> {
    (egress(), any::<u8>()).prop_map(|(mut e, marks)| {
        if let Egress::Rules(rules) = &mut e {
            for (i, r) in rules.iter_mut().enumerate() {
                r.opens = marks >> i & 1 != 0;
            }
        }
        e
    })
}

fn placement() -> impl Strategy<Value = Placement> {
    (
        any::<u32>(),
        bytes(),
        limits(),
        egress(),
        proptest::option::of(egress()),
        any::<bool>(),
        (any::<u64>(), any::<u16>(), any::<u32>()),
    )
        .prop_map(
            |(parent, label, limits, egress, ceiling, promote, (cpus, cpu_weight, cpu_max))| {
                Placement {
                    parent,
                    label,
                    limits,
                    egress,
                    ceiling,
                    on_parent_end: if promote {
                        OnParentEnd::Promote
                    } else {
                        OnParentEnd::Cascade
                    },
                    cpus,
                    cpu_weight,
                    cpu_max,
                }
            },
        )
}

/// The requests of version 3, placed as its cells were.
fn request_v3() -> impl Strategy<Value = Request> {
    let list = || proptest::collection::vec(bytes(), 0..4);
    prop_oneof![
        (
            bytes(),
            bytes(),
            list(),
            list(),
            proptest::collection::vec((bytes(), bytes()), 0..3),
            any::<bool>(),
        )
            .prop_map(
                |(image, files_from, argv, envp, files, input)| Request::Run(Run {
                    image,
                    files_from,
                    argv,
                    envp,
                    files,
                    input,
                    ..Run::default()
                })
            ),
        Just(Request::List),
        any::<u32>().prop_map(Request::Suspend),
        any::<u32>().prop_map(Request::Resume),
        (any::<u32>(), any::<u32>()).prop_map(|(cell, n)| Request::fork(cell, n)),
        any::<u32>().prop_map(Request::Kill),
        any::<u32>().prop_map(Request::Output),
        (any::<u32>(), bytes(), bytes()).prop_map(|(cell, path, data)| Request::WriteFile {
            cell,
            path,
            data
        }),
        Just(Request::Stats),
        Just(Request::Shutdown),
        (any::<u32>(), bytes()).prop_map(|(cell, data)| Request::Input { cell, data }),
        any::<u32>().prop_map(Request::CloseInput),
        any::<u32>().prop_map(Request::Freeze),
        (any::<u32>(), host()).prop_map(|(cell, host)| Request::Save {
            cell,
            host,
            track: false,
            since: None
        }),
        (any::<u64>(), any::<bool>(), host()).prop_map(|(size, template, host)| Request::Load {
            size,
            template,
            host,
            placement: Placement::root(),
            bind: Vec::new(),
            bind_accel: Vec::new(),
            bind_volume: Vec::new(),
        }),
    ]
}

/// Requests of version 4: those of version 3, placed, and the tree's.
fn request_v4() -> impl Strategy<Value = Request> {
    let leaf = prop_oneof![
        request_v3(),
        (request_v3(), placement(), any::<bool>()).prop_map(|(r, p, watch)| match r {
            Request::Run(run) => Request::Run(Run {
                placement: p,
                watch,
                ..run
            }),
            Request::Fork { cell, n, .. } => Request::Fork {
                cell,
                n,
                placement: p,
                watch,
            },
            Request::Load {
                size,
                template,
                host,
                ..
            } => Request::Load {
                size,
                template,
                host,
                placement: p,
                bind: Vec::new(),
                bind_accel: Vec::new(),
                bind_volume: Vec::new(),
            },
            other => other,
        }),
        any::<u32>().prop_map(Request::KillTree),
        any::<u32>().prop_map(Request::SuspendTree),
        any::<u32>().prop_map(Request::ResumeTree),
        (any::<u32>(), any::<u32>()).prop_map(|(cell, to)| Request::Reparent { cell, to, cpus: 0 }),
        (any::<u32>(), egress(), proptest::option::of(egress())).prop_map(
            |(cell, egress, ceiling)| Request::Policy {
                cell,
                egress,
                ceiling
            }
        ),
        (any::<u32>(), limits()).prop_map(|(cell, limits)| Request::Limits {
            cell,
            limits,
            budgets: Budgets::NONE
        }),
        (egress(), egress()).prop_map(|(d, c)| {
            let rules = |e: Egress| match e {
                Egress::Rules(r) => r,
                _ => Vec::new(),
            };
            Request::Floor {
                deny: rules(d),
                carved: rules(c),
                index: Vec::new(),
            }
        }),
        (any::<u32>(), any::<bool>()).prop_map(|(cell, attest)| Request::Publish { cell, attest }),
        any::<u32>().prop_map(Request::Withdraw),
        (any::<u32>(), host()).prop_map(|(cell, host)| Request::SaveTree { cell, host }),
        (any::<u32>(), host()).prop_map(|(cell, host)| Request::SaveViews { cell, host }),
        (any::<u64>(), any::<bool>(), host(), placement(),).prop_map(
            |(size, template, host, placement)| Request::Load {
                size,
                template,
                host,
                placement,
                bind: Vec::new(),
                bind_accel: Vec::new(),
                bind_volume: Vec::new(),
            }
        ),
        grant(),
        any::<u32>().prop_map(Request::Revoke),
        any::<u32>().prop_map(Request::Grants),
    ];
    prop_oneof![
        3 => leaf.clone(),
        1 => (any::<u32>(), leaf).prop_map(|(root, r)| Request::Scoped {
            root,
            save: true,
            request: Box::new(r)
        }),
    ]
}

/// Requests of version 5: those of version 4, a CPU set on `reparent` and
/// the approvals (a scoped one included).
fn request_v5() -> impl Strategy<Value = Request> {
    let v5 =
        prop_oneof![
            (any::<u32>(), any::<u32>(), any::<u64>())
                .prop_map(|(cell, to, cpus)| Request::Reparent { cell, to, cpus }),
            Just(Request::Approvals),
            (any::<u32>(), any::<bool>()).prop_map(|(id, approve)| Request::Answer {
                id,
                approve,
                shown: None,
            }),
        ];
    prop_oneof![
        3 => request_v4(),
        1 => v5.clone(),
        1 => (any::<u32>(), v5).prop_map(|(root, r)| Request::Scoped {
            root,
            save: true,
            request: Box::new(r)
        }),
    ]
}

/// A record that changes something, each part in the one way it is
/// written: no budget of its own is `Some(None)`, never `NetBudget::NONE`.
fn budgets() -> impl Strategy<Value = Budgets> {
    let net =
        proptest::option::of((any::<u64>(), any::<u32>()).prop_map(|(bps, conns)| {
            Some(NetBudget { bps, conns }).filter(|b| *b != NetBudget::NONE)
        }));
    let on = prop_oneof![Just(OnDeadline::Suspend), Just(OnDeadline::Kill)];
    let deadline = proptest::option::of(proptest::option::of((any::<u64>(), on)));
    (net, deadline)
        .prop_map(|(net, deadline)| Budgets { net, deadline })
        .prop_filter("a record changes something", |b| *b != Budgets::NONE)
}

fn accel_budget() -> impl Strategy<Value = AccelBudget> {
    (any::<[u64; 2]>(), any::<[u32; 2]>()).prop_map(|([mem, kv_host], [time, sessions])| {
        AccelBudget {
            mem,
            kv_host,
            time,
            sessions,
        }
    })
}

/// Requests of version 6: those of version 5, accelerators, modules,
/// builders, the floor's index rules.
fn request_v6() -> impl Strategy<Value = Request> {
    let v6 = prop_oneof![
        Just(Request::Accels),
        (
            any::<u32>(),
            any::<u32>(),
            accel_budget(),
            any::<u16>(),
            bytes()
        )
            .prop_map(|(to, accel, budget, bits, label)| Request::Grant {
                to,
                object: Grantable::Accel { accel, budget },
                rights: bits & rights::ACCEL,
                label,
            }),
        (
            any::<u32>(),
            bytes(),
            bytes(),
            any::<[u8; 64]>(),
            any::<bool>(),
            egress(),
            limits()
        )
            .prop_map(|(template, name, version, digest, unsigned, egress, min)| {
                Request::LoadModule {
                    template,
                    name,
                    version,
                    digest,
                    unsigned,
                    egress,
                    min,
                }
            }),
        Just(Request::Modules),
        (bytes(), bytes(), any::<bool>()).prop_map(|(name, version, kill)| {
            Request::UnloadModule {
                name,
                version,
                kill,
            }
        }),
        Just(Request::ModuleRequests),
        (any::<u32>(), limits(), budgets()).prop_map(|(cell, limits, budgets)| {
            Request::Limits {
                cell,
                limits,
                budgets,
            }
        }),
    ];
    let handles = proptest::collection::vec(
        (bytes(), any::<u16>(), bytes(), accel_budget()).prop_map(
            |(accel, bits, label, budget)| AccelGrant {
                accel,
                rights: bits & rights::ACCEL,
                label,
                budget,
            },
        ),
        1..3,
    );
    prop_oneof![
        4 => request_v5(),
        1 => v6.clone(),
        1 => (any::<u32>(), v6).prop_map(|(root, r)| Request::Scoped {
            root,
            save: true,
            request: Box::new(r)
        }),
        1 => (request_v5(), handles).prop_map(|(r, accel)| match r {
            Request::Run(run) => Request::Run(Run { accel, ..run }),
            Request::Load {
                size,
                template,
                host,
                placement,
                bind,
                ..
            } => Request::Load {
                size,
                template,
                host,
                placement,
                bind,
                bind_accel: accel,
                bind_volume: Vec::new(),
            },
            other => other,
        }),
        1 => (request_v5(), crate::cell::cell_requests::modules()).prop_map(|(r, m)| match r {
            Request::Run(run) => Request::Run(Run {
                modules: Some(Box::new(m)),
                ..run
            }),
            other => other,
        }),
        1 => (
            request_v5(),
            proptest::option::of(crate::cell::cell_requests::modules())
        )
            .prop_map(|(r, m)| match r {
                Request::Run(run) => Request::Run(Run {
                    modules: m.map(Box::new),
                    builder: true,
                    ..run
                }),
                other => other,
            }),
        1 => (egress(), egress(), egress()).prop_map(|(d, c, i)| {
            let rules = |e: Egress| match e {
                Egress::Rules(r) => r,
                _ => Vec::new(),
            };
            let index = match rules(i) {
                r if r.is_empty() => vec![Rule {
                    proto: Proto::Tcp,
                    addr: [10, 0, 2, 2],
                    prefix: 32,
                    lo: 8080,
                    hi: 8080,
                    opens: false,
                }],
                r => r,
            };
            Request::Floor {
                deny: rules(d),
                carved: rules(c),
                index,
            }
        }),
    ]
}

/// Requests of version 7: with tracked and diff saves.
fn request_v7() -> impl Strategy<Value = Request> {
    prop_oneof![
        4 => request_v6(),
        1 => (any::<u32>(), host(), any::<bool>(), any::<u64>())
            .prop_map(|(cell, host, diff, since)| Request::Save {
                cell,
                host,
                track: true,
                since: diff.then_some(since),
            }),
        1 => (any::<u32>(), host(), any::<u64>()).prop_map(|(cell, host, since)| Request::Save {
            cell,
            host,
            track: false,
            since: Some(since),
        }),
    ]
}

/// Requests of version 8: lists in parts among them.
fn request_v8() -> impl Strategy<Value = Request> {
    prop_oneof![
        6 => request_v7(),
        1 => (
            any::<u32>(),
            prop_oneof![
                Just(Request::List),
                any::<u32>().prop_map(Request::Grants),
                Just(Request::Approvals),
            ]
        )
            .prop_map(|(from, request)| Request::From {
                from,
                request: Box::new(request),
            }),
    ]
}

/// Requests of version 9: `unwatch` among them.
fn request_v9() -> impl Strategy<Value = Request> {
    prop_oneof![
        // Boxed: one more level of nesting overflows a test's stack.
        8 => request_v8().boxed(),
        1 => (any::<u32>(), proptest::collection::vec(any::<u32>(), 0..4))
            .prop_map(|(id, cells)| Request::Unwatch { id, cells }),
    ]
}

/// Requests of version 10: signals from the host among them.
fn request_v10() -> impl Strategy<Value = Request> {
    prop_oneof![
        8 => request_v9(),
        1 => (any::<u32>(), 0u8..128, any::<bool>(), any::<bool>()).prop_map(
            |(cell, sig, group, tree)| Request::Signal { cell, sig, group, tree }
        ),
    ]
}

/// Requests of version 17: what names a volume, and `usage`, among them.
fn request_v17() -> impl Strategy<Value = Request> {
    let usage = any::<[u32; 2]>().prop_map(|[from, cell]| Request::Usage { from, cell });
    prop_oneof![
        // Boxed: one more level of nesting overflows a test's stack.
        8 => request_v15().boxed(),
        2 => maybe_scoped(prop_oneof![volume_request(), usage].boxed()),
    ]
}

/// Requests of version 18: volumes that grow among them.
fn request_v18() -> impl Strategy<Value = Request> {
    let grow = (bytes(), any::<[u32; 2]>());
    let grow = grow.prop_map(|(name, [blocks, files])| Request::VolumeGrow {
        name,
        blocks,
        files,
    });
    let create = (bytes(), volume_shape(), any::<u32>());
    let create = create.prop_map(|(name, shape, most)| Request::VolumeCreate {
        name,
        shape,
        most: Some(most),
    });
    prop_oneof![
        8 => request_v17().boxed(),
        2 => maybe_scoped(prop_oneof![grow, create].boxed()),
    ]
}

/// Requests of version 19: images that stay loaded among them, and runs of
/// one, with budgets or without.
fn request_v19() -> impl Strategy<Value = Request> {
    let load =
        any::<(u64, [u8; 4], u16, u64, [u8; 32])>().prop_map(|(size, ip, port, token, digest)| {
            Request::LoadImage {
                size,
                host: Host { ip, port, token },
                digest,
            }
        });
    let budgets = any::<bool>().prop_map(|some| if some { BUDGETS } else { Budgets::NONE });
    let run = (bytes(), any::<Option<[u8; 32]>>(), budgets).prop_map(|(image, digest, budgets)| {
        Request::Run(Run {
            image,
            digest,
            budgets,
            ..Run::default()
        })
    });
    prop_oneof![
        8 => request_v18().boxed(),
        2 => maybe_scoped(prop_oneof![load, run].boxed()),
    ]
}

/// Requests of the current version: the files of a cell among them.
fn request() -> impl Strategy<Value = Request> {
    let files = (any::<u32>(), bytes(), bytes());
    let files = files.prop_map(|(cell, path, after)| Request::Files { cell, path, after });
    let read = (any::<u32>(), bytes(), any::<(u64, u32)>());
    let read = read.prop_map(|(cell, path, (at, len))| Request::ReadFile {
        cell,
        path,
        at,
        len,
    });
    prop_oneof![
        8 => request_v19().boxed(),
        2 => maybe_scoped(prop_oneof![files, read].boxed()),
    ]
}

/// Names of a directory of a cell, or bytes of a file (version 20).
fn file_bodies() -> impl Strategy<Value = Body> {
    let kind = prop_oneof![
        any::<u64>().prop_map(FileKind::File),
        prop::sample::select(vec![
            FileKind::Dir,
            FileKind::Link,
            FileKind::Other,
            FileKind::Mount
        ]),
    ];
    let row = (bytes(), kind).prop_map(|(name, kind)| FileInfo { name, kind });
    let rows = proptest::collection::vec(row, 0..4);
    prop_oneof![
        (rows, any::<bool>()).prop_map(|(rows, more)| Body::Files { rows, more }),
        (any::<u64>(), bytes()).prop_map(|(size, data)| Body::File { size, data }),
    ]
}

/// `requests`, half of them from a scope.
fn maybe_scoped(requests: BoxedStrategy<Request>) -> BoxedStrategy<Request> {
    (proptest::option::of(any::<u32>()), requests)
        .prop_map(|(root, r)| match root {
            None => r,
            Some(root) => Request::Scoped {
                root,
                save: false,
                request: Box::new(r),
            },
        })
        .boxed()
}

/// What cells use, each figure known or not (version 17).
fn usage_rows() -> impl Strategy<Value = Body> {
    let cpu = any::<[u64; 2]>().prop_map(|[ns, counted_ns]| CpuTime { ns, counted_ns });
    let tokens = proptest::option::of(any::<u64>());
    let open = (any::<u64>(), any::<[u32; 5]>(), tokens).prop_map(
        |(
            files,
            [
                descriptors,
                descriptor_limit,
                sockets,
                socket_limit,
                sessions,
            ],
            tokens,
        )| {
            OpenUse {
                files,
                descriptors,
                descriptor_limit,
                sockets,
                socket_limit,
                sessions,
                tokens,
            }
        },
    );
    let row = (
        any::<u32>(),
        proptest::option::of(cpu),
        any::<[u64; 2]>(),
        proptest::option::of(open),
    );
    let row = row.prop_map(|(cell, cpu, [memory, memory_limit], open)| UsageInfo {
        cell,
        cpu,
        memory,
        memory_limit,
        open,
    });
    proptest::collection::vec(row, 0..4).prop_map(Body::Usage)
}

/// What names a volume (version 16).
fn volume_request() -> impl Strategy<Value = Request> {
    let grants = proptest::collection::btree_map(bytes(), (bytes(), any::<bool>()), 1..4);
    let binds = proptest::collection::btree_map(bytes(), (bytes(), any::<bool>()), 1..4);
    prop_oneof![
        Just(Request::Volumes),
        (bytes(), volume_shape()).prop_map(|(name, shape)| Request::VolumeCreate {
            name,
            shape,
            most: None,
        }),
        bytes().prop_map(Request::VolumeRemove),
        (any::<u32>(), bytes(), bytes(), bytes(), 0u16..4).prop_map(
            |(to, name, at, label, bits)| Request::Grant {
                to,
                object: Grantable::Volume { name, at },
                rights: bits * rights::READ,
                label,
            }
        ),
        (grants, any::<bool>(), any::<bool>(), any::<bool>()).prop_map(
            |(volumes, watch, builder, modules)| Request::Run(Run {
                volumes: volumes
                    .into_iter()
                    .map(|(name, (at, write))| VolumeGrant { name, at, write })
                    .collect(),
                watch,
                builder,
                modules: modules.then(|| Box::new(crate::cell::Modules {
                    children: 1,
                    ..Default::default()
                })),
                accel: if builder {
                    vec![accel_grant()]
                } else {
                    Vec::new()
                },
                ..run_request()
            })
        ),
        (binds, any::<bool>(), any::<bool>()).prop_map(|(binds, cells, accel)| {
            let bind = if cells {
                vec![bound(b"tools", 2, rights::OBSERVE)]
            } else {
                Vec::new()
            };
            let mut load = bound_load(bind);
            if let Request::Load {
                bind_accel,
                bind_volume,
                ..
            } = &mut load
            {
                *bind_volume = binds
                    .into_iter()
                    .map(|(label, (name, write))| VolumeBind { label, name, write })
                    .collect();
                bind_accel.truncate(accel as usize);
            }
            load
        }),
    ]
}

fn volume_shape() -> impl Strategy<Value = VolumeShape> {
    any::<[u32; 3]>().prop_map(|[blocks, files, cache]| VolumeShape {
        blocks,
        files,
        cache,
    })
}

/// Replies about volumes (version 16).
fn volume_bodies() -> impl Strategy<Value = Body> {
    let held = proptest::option::of(any::<u32>());
    let row = (bytes(), volume_shape(), held);
    prop_oneof![
        proptest::collection::vec(row, 0..4).prop_map(|rows| Body::Volumes(
            rows.into_iter()
                .map(|(name, shape, held)| VolumeInfo {
                    name,
                    shape,
                    held,
                    room: None,
                })
                .collect()
        )),
        (
            proptest::collection::vec(any::<u32>(), 0..4),
            proptest::collection::vec(bytes(), 1..4)
        )
            .prop_map(|(cells, volumes)| Body::Newer { cells, volumes }),
        (any::<[u32; 4]>(), 0u16..4, bytes()).prop_map(
            |([id, holder, volume, grantor], bits, label)| Body::Grants(vec![GrantInfo {
                id,
                holder,
                object: Held::Volume(volume),
                rights: bits * rights::READ,
                label,
                grantor,
                parent: None,
            }])
        ),
    ]
}

/// Volumes, some with how far they can grow (version 18).
fn volume_rooms() -> impl Strategy<Value = Body> {
    let used = proptest::option::of(any::<(u32, u32)>());
    let room = (any::<[u32; 2]>(), used).prop_map(|([blocks, files], used)| VolumeRoom {
        blocks,
        files,
        used,
    });
    let held = proptest::option::of(any::<u32>());
    let row = (bytes(), volume_shape(), held, proptest::option::of(room));
    let row = row.prop_map(|(name, shape, held, room)| VolumeInfo {
        name,
        shape,
        held,
        room,
    });
    proptest::collection::vec(row, 0..4).prop_map(Body::Volumes)
}

/// Requests of version 15: published connections among them.
fn request_v15() -> impl Strategy<Value = Request> {
    prop_oneof![
        // Boxed: one more level of nesting overflows a test's stack.
        8 => request_v14().boxed(),
        1 => (any::<u32>(), any::<u16>())
            .prop_map(|(cell, port)| Request::Connect { cell, port }),
        1 => (any::<u32>(), piece())
            .prop_map(|(connection, piece)| Request::Bytes { connection, piece }),
    ]
}

/// Requests of version 14: bindings with their rights and scopes with and
/// without the save right among them.
fn request_v14() -> impl Strategy<Value = Request> {
    prop_oneof![
        1 => (
            any::<u64>(),
            host(),
            placement(),
            proptest::collection::vec(bind(), 1..4),
            any::<bool>(),
        )
            .prop_map(|(size, host, placement, bind, accel)| Request::Load {
                size,
                template: false,
                host,
                placement,
                bind,
                bind_accel: if accel { vec![accel_grant()] } else { Vec::new() },
                bind_volume: Vec::new(),
            }),
        1 => (any::<u32>(), any::<bool>(), request_v3()).prop_map(|(root, save, r)| {
            Request::Scoped {
                root,
                save,
                request: Box::new(r),
            }
        }),
        // Boxed: one more level of nesting overflows a test's stack.
        8 => request_v13().boxed(),
    ]
}

/// Requests of version 13: rules that open the deny floor among them.
fn request_v13() -> impl Strategy<Value = Request> {
    prop_oneof![
        // Boxed: one more level of nesting overflows a test's stack.
        8 => request_v12().boxed(),
        1 => (any::<u32>(), policy(), proptest::option::of(egress())).prop_map(
            |(cell, egress, ceiling)| Request::Policy { cell, egress, ceiling }
        ),
        1 => (any::<u32>(), policy(), crate::cell::cell_requests::approval()).prop_map(
            |(id, egress, a)| Request::Answer {
                id,
                approve: true,
                shown: Some(Box::new(crate::cell::Approval { egress, ..a })),
            }
        ),
    ]
}

/// Requests of version 12: answers that name what was shown among them.
fn request_v12() -> impl Strategy<Value = Request> {
    prop_oneof![
        // Boxed: one more level of nesting overflows a test's stack.
        8 => plain_request().boxed(),
        1 => (any::<u32>(), crate::cell::cell_requests::approval()).prop_map(|(id, a)| {
            Request::Answer {
                id,
                approve: true,
                shown: Some(Box::new(a)),
            }
        }),
    ]
}

/// Requests with no answer: accelerators with their key among them.
fn plain_request() -> impl Strategy<Value = Request> {
    prop_oneof![
        // Boxed: one more level of nesting overflows a test's stack.
        8 => request_v10().boxed(),
        1 => (
            bytes(),
            proptest::collection::vec(any::<[u8; 32]>(), 0..3),
            accel_budget(),
            any::<[u8; 32]>(),
        )
            .prop_map(|(name, models, budget, key)| Request::Accel {
                name,
                models,
                budget,
                key: AccelKey(key),
            }),
    ]
}

/// The kernel's module table, in a reply (version 6).
fn table_rows() -> impl Strategy<Value = Body> {
    proptest::collection::vec(
        (
            bytes(),
            bytes(),
            any::<[u8; 64]>(),
            any::<bool>(),
            any::<u32>(),
            proptest::collection::vec(any::<u32>(), 0..4),
        )
            .prop_map(
                |(name, version, digest, unsigned, template, children)| ModuleInfo {
                    name,
                    version,
                    digest,
                    unsigned,
                    template,
                    children,
                },
            ),
        0..4,
    )
    .prop_map(Body::Modules)
}

/// Lockfiles cells asked for modules with, in a reply (version 6).
fn lockfile_rows() -> impl Strategy<Value = Body> {
    proptest::collection::vec(
        (any::<[u32; 2]>(), bytes()).prop_map(|([id, cell], lockfile)| ModuleRequest {
            id,
            cell,
            lockfile,
        }),
        0..4,
    )
    .prop_map(Body::ModuleRequests)
}

/// Accelerators and the host's handles on them, in a reply (version 6).
fn accel_rows() -> impl Strategy<Value = Body> {
    proptest::collection::vec(
        (
            any::<[u32; 2]>(),
            bytes(),
            accel_budget(),
            proptest::collection::vec(
                (any::<[u32; 4]>(), accel_budget()).prop_map(
                    |([grant, holder, domain, sessions], budget)| AccelUse {
                        grant,
                        holder,
                        domain,
                        budget,
                        sessions,
                    },
                ),
                0..3,
            ),
        )
            .prop_map(|([id, models], name, budget, held)| AccelInfo {
                id,
                name,
                models,
                budget,
                held,
            }),
        0..3,
    )
    .prop_map(Body::Accels)
}

/// Grants on accelerators, in a reply (version 6).
fn accel_grant_rows() -> impl Strategy<Value = Body> {
    proptest::collection::vec(
        (any::<[u32; 4]>(), any::<u16>(), bytes()).prop_map(
            |([id, holder, accel, grantor], bits, label)| GrantInfo {
                id,
                holder,
                object: Held::Accel(accel),
                rights: bits & rights::ACCEL,
                label,
                grantor,
                parent: None,
            },
        ),
        0..3,
    )
    .prop_map(Body::Grants)
}

/// A grant with rights its object may hold.
fn grant() -> impl Strategy<Value = Request> {
    (
        any::<u32>(),
        any::<bool>(),
        any::<u32>(),
        any::<u16>(),
        bytes(),
    )
        .prop_map(|(to, channel, of, bits, label)| {
            let object = match channel {
                true => Grantable::Channel(of),
                false => Grantable::Cell(of),
            };
            // Rights version 5 can say: the signal right is version 6's
            // (`signal_right`).
            let rights = bits & object.rights() & !rights::SIGNAL;
            Request::Grant {
                to,
                object,
                rights,
                label,
            }
        })
}

/// Rows of grants, each with rights its object may hold.
/// Adds waiting for the operator, in a reply (version 5).
fn approval_rows() -> impl Strategy<Value = Body> {
    proptest::collection::vec((any::<u32>(), crate::cell::cell_requests::approval()), 0..4)
        .prop_map(Body::Approvals)
}

/// A list in which cells may be module children or hold a module policy
/// (version 5).
fn module_rows() -> impl Strategy<Value = Body> {
    proptest::collection::vec(
        (
            any::<u32>(),
            bytes(),
            state(),
            proptest::option::of((
                any::<[u32; 2]>(),
                bytes(),
                limits(),
                any::<bool>(),
                proptest::option::of(crate::cell::cell_requests::modules().prop_map(Box::new)),
            )),
        )
            .prop_map(|(id, image, state, tree)| CellInfo {
                id,
                image,
                state,
                tree: tree.map(
                    |([parent, root], label, limits, module, modules)| TreeInfo {
                        parent,
                        root,
                        label,
                        limits,
                        egress: Egress::None,
                        module,
                        modules,
                    },
                ),
            }),
        0..4,
    )
    .prop_map(Body::List)
}

fn grant_rows() -> impl Strategy<Value = Body> {
    proptest::collection::vec(
        (
            any::<[u32; 3]>(),
            any::<bool>(),
            any::<u32>(),
            any::<u16>(),
            bytes(),
            proptest::option::of(any::<u32>()),
        )
            .prop_map(
                |([id, holder, grantor], endpoint, of, bits, label, parent)| {
                    let object = match endpoint {
                        true => Held::Endpoint(of),
                        false => Held::Cell(of),
                    };
                    // Rights version 5 can say (`signal_right`).
                    GrantInfo {
                        id,
                        holder,
                        object,
                        rights: bits & object.rights() & !rights::SIGNAL,
                        label,
                        grantor,
                        parent,
                    }
                },
            ),
        0..4,
    )
    .prop_map(Body::Grants)
}

fn state() -> impl Strategy<Value = State> {
    prop_oneof![
        Just(State::Running),
        any::<u64>().prop_map(|bytes| State::Suspended { bytes }),
        any::<i32>().prop_map(State::Exited),
        Just(State::Fault),
        Just(State::Killed),
        Just(State::Template),
    ]
}

fn piece() -> impl Strategy<Value = Piece> {
    let end = prop_oneof![Just(End::Open), Just(End::Shut), Just(End::Reset)];
    (any::<u32>(), end, bytes()).prop_map(|(taken, end, data)| Piece { taken, end, data })
}

fn message() -> impl Strategy<Value = Message> {
    let body = prop_oneof![
        Just(Body::None),
        any::<u32>().prop_map(Body::Cell),
        proptest::collection::vec(any::<u32>(), 0..5).prop_map(Body::Cells),
        any::<u64>().prop_map(Body::Bytes),
        proptest::collection::vec(
            (
                any::<u32>(),
                bytes(),
                state(),
                proptest::option::of((any::<[u32; 2]>(), bytes(), limits(), egress()))
            )
                .prop_map(|(id, image, state, tree)| CellInfo {
                    id,
                    image,
                    state,
                    tree: tree.map(|([parent, root], label, limits, egress)| TreeInfo {
                        parent,
                        root,
                        label,
                        limits,
                        egress,
                        module: false,
                        modules: None,
                    }),
                }),
            0..4
        )
        .prop_map(Body::List),
        any::<[u32; 3]>().prop_map(|[running, suspended, ended]| Body::Stats(Stats {
            running,
            suspended,
            ended,
            templates: 4,
            snapshot_bytes: 1,
            memory_total: 2,
            memory_free: 3,
        })),
    ];
    prop_oneof![
        any::<u8>().prop_map(|version| Message::Hello { version }),
        (any::<u64>(), body).prop_map(|(ns, body)| Message::Done { ns, body }),
        (any::<u64>(), 1u8..=14, bytes()).prop_map(|(ns, code, message)| Message::Failed {
            ns,
            error: Error::from_code(code).expect("a code"),
            message
        }),
        (any::<u32>(), bytes()).prop_map(|(cell, data)| Message::Output { cell, data }),
        (any::<u32>(), state(), proptest::option::of(1u8..=64)).prop_map(
            |(cell, state, signal)| Message::Ended {
                cell,
                state,
                signal
            }
        ),
    ]
}

/// Text as the kernel's console prints it: never the start byte.
fn console_text() -> impl Strategy<Value = Vec<u8>> {
    proptest::collection::vec(
        any::<u8>().prop_filter("not a frame start", |&b| b != 1),
        0..16,
    )
}

proptest! {
    #[test]
    fn requests_round_trip_between_text(
        requests in proptest::collection::vec((console_text(), request(), any::<u32>()), 0..6),
    ) {
        let mut stream = Vec::new();
        let mut all_text = Vec::new();
        for (text, request, id) in &requests {
            stream.extend(text);
            all_text.extend(text);
            stream.extend(request.encode(*id));
        }
        let found = frames(&stream);
        prop_assert_eq!(found.len(), requests.len());
        for (frame, (_, request, id)) in found.iter().zip(&requests) {
            prop_assert_eq!(frame.id, *id);
            prop_assert_eq!(&Request::decode(frame).unwrap(), request);
        }
        prop_assert_eq!(text(&stream), all_text);
    }

    #[test]
    fn version_19_requests_round_trip(request in request_v19(), id in any::<u32>()) {
        let bytes = request.encode_as(PREVIOUS, id).unwrap();
        let found = host_frames(&bytes);
        prop_assert_eq!(found.len(), 1);
        prop_assert_eq!(Request::decode(&found[0]).unwrap(), request);
    }

    #[test]
    fn version_19_messages_round_trip(
        message in prop_oneof![
            3 => message(),
            1 => piece().prop_map(Message::Bytes),
            1 => any::<[u64; 3]>().prop_map(|[ns, bytes, export_id]| Message::Done {
                ns,
                body: Body::Saved { bytes, export_id },
            }),
            1 => (any::<u64>(), grant_rows()).prop_map(|(ns, body)| Message::Done { ns, body }),
            1 => (any::<u64>(), approval_rows()).prop_map(|(ns, body)| Message::Done { ns, body }),
            1 => (any::<u64>(), module_rows()).prop_map(|(ns, body)| Message::Done { ns, body }),
            1 => (any::<u64>(), accel_rows()).prop_map(|(ns, body)| Message::Done { ns, body }),
            1 => (any::<u64>(), accel_grant_rows()).prop_map(|(ns, body)| Message::Done { ns, body }),
            1 => (any::<u64>(), table_rows()).prop_map(|(ns, body)| Message::Done { ns, body }),
            1 => (any::<u64>(), lockfile_rows()).prop_map(|(ns, body)| Message::Done { ns, body }),
            2 => (any::<u64>(), volume_bodies()).prop_map(|(ns, body)| Message::Done { ns, body }),
        ],
        id in any::<u32>(),
    ) {
        let found = host_frames(&message.encode_as(PREVIOUS, id));
        prop_assert_eq!(Message::decode(&found[0]).unwrap(), message);
    }

    #[test]
    fn messages_round_trip(
        message in prop_oneof![
            3 => message(),
            1 => piece().prop_map(Message::Bytes),
            1 => (
                any::<u64>(),
                proptest::collection::vec(any::<u32>(), 0..4),
                proptest::collection::vec(any::<u32>(), 0..4),
            )
                .prop_map(|(ns, sent, pending)| Message::Done {
                    ns,
                    body: Body::Signaled { sent, pending },
                }),
            1 => (
                any::<u64>(),
                any::<[u32; 3]>(),
                prop_oneof![module_rows(), grant_rows(), approval_rows(), usage_rows()],
            )
                .prop_map(|(ns, [next, end, left_out], body)| Message::Done {
                    ns,
                    body: Body::Part { next, end, left_out, body: Box::new(body) },
                }),
            1 => (any::<u64>(), file_bodies()).prop_map(|(ns, body)| Message::Done { ns, body }),
            1 => (any::<u64>(), grant_rows()).prop_map(|(ns, body)| Message::Done { ns, body }),
            1 => (any::<u64>(), approval_rows()).prop_map(|(ns, body)| Message::Done { ns, body }),
            1 => (any::<u64>(), module_rows()).prop_map(|(ns, body)| Message::Done { ns, body }),
            1 => (any::<u64>(), accel_rows()).prop_map(|(ns, body)| Message::Done { ns, body }),
            1 => (any::<u64>(), accel_grant_rows()).prop_map(|(ns, body)| Message::Done { ns, body }),
            1 => any::<[u64; 3]>().prop_map(|[ns, bytes, export_id]| Message::Done {
                ns,
                body: Body::Saved { bytes, export_id },
            }),
            1 => (any::<u64>(), table_rows()).prop_map(|(ns, body)| Message::Done { ns, body }),
            1 => (any::<u64>(), lockfile_rows()).prop_map(|(ns, body)| Message::Done { ns, body }),
            2 => (any::<u64>(), volume_bodies()).prop_map(|(ns, body)| Message::Done { ns, body }),
            1 => (any::<u64>(), usage_rows()).prop_map(|(ns, body)| Message::Done { ns, body }),
            1 => (any::<u64>(), volume_rooms()).prop_map(|(ns, body)| Message::Done { ns, body }),
        ],
        id in any::<u32>(),
    ) {
        let found = frames(&message.encode(id));
        prop_assert_eq!(found.len(), 1);
        prop_assert_eq!(found[0].id, id);
        prop_assert_eq!(Message::decode(&found[0]).unwrap(), message);
    }

    /// Any bytes at all: the decoder and both decoders of payloads never
    /// panic, and never return a payload longer than the bytes given.
    #[test]
    fn any_bytes_never_panic(input in proptest::collection::vec(any::<u8>(), 0..512)) {
        for item in items(&input) {
            if let Item::Frame(frame) = item {
                prop_assert!(frame.payload.len() <= input.len());
                let _ = Request::decode(&frame);
                let _ = Message::decode(&frame);
            }
        }
        // The host's decoder reads frames of every version.
        for frame in host_frames(&input) {
            prop_assert!(frame.payload.len() <= input.len());
            let _ = Request::decode(&frame);
            let _ = Message::decode(&frame);
        }
    }

    /// Valid frames with one corrupted byte: no panic, and while the
    /// damage leaves the length readable, the next frame is found.
    #[test]
    fn damaged_frames_are_survived(
        request in request(),
        at in any::<prop::sample::Index>(),
        byte in any::<u8>(),
    ) {
        let mut bytes = request.encode(1);
        let at = at.index(bytes.len());
        bytes[at] = byte;
        // Its start and its length must be readable.
        let length_intact = at >= 2 && !(8..12).contains(&at);
        bytes.extend(Request::List.encode(2));
        let found = frames(&bytes);
        for frame in &found {
            let _ = Request::decode(frame);
            let _ = Message::decode(frame);
        }
        if length_intact {
            prop_assert!(found.iter().any(|f| f.id == 2 && f.payload.is_empty()));
        }
    }

    /// Any `input` payload decodes within its bound or is refused.
    #[test]
    fn any_input_payload_is_bounded(cell in any::<u32>(), len in any::<u32>(), tail in proptest::collection::vec(any::<u8>(), 0..64)) {
        let mut payload = cell.to_le_bytes().to_vec();
        payload.extend(len.to_le_bytes());
        payload.extend(&tail);
        match Request::decode(&Frame { version: VERSION, kind: 0x0b, id: 1, payload }) {
            Ok(Request::Input { data, .. }) => {
                prop_assert!(data.len() <= MAX_INPUT && data.len() == len as usize);
            }
            Ok(other) => prop_assert!(false, "decoded as {:?}", other),
            Err(e) => prop_assert!(e == Error::Malformed || e == Error::TooLarge),
        }
    }

    /// Any payload of a grant, a revocation, a listing or a load decodes
    /// or is refused (task 2.7 of `add-cell-hierarchy`): a grant that
    /// decodes holds only rights its object may hold and is the one
    /// request its bytes say (written again, the same bytes), and a load
    /// binds labels only through a list that holds some.
    #[test]
    fn hostile_grant_payloads_are_checked(
        kind in prop::sample::select(vec![0x0fu8, 0x17, 0x18, 0x19]),
        payload in proptest::collection::vec(any::<u8>(), 0..96),
    ) {
        let frame = Frame { version: VERSION, kind, id: 1, payload };
        match Request::decode(&frame) {
            Ok(Request::Load { .. }) => {}
            Ok(request) => {
                if let Request::Grant { object, rights, .. } = &request {
                    prop_assert_eq!(rights & !object.rights(), 0);
                }
                prop_assert_eq!(&request.encode(1)[HEADER_LEN..], &frame.payload[..]);
            }
            Err(e) => prop_assert!(e == Error::Malformed, "{:?}", e),
        }
    }

    /// Bindings appended to any load: read back as they were, and a load
    /// cut anywhere in them is refused.
    #[test]
    fn load_bindings_round_trip_or_are_refused(
        bind in proptest::collection::vec(bind(), 1..5),
        cut in any::<prop::sample::Index>(),
    ) {
        let load = Request::Load {
            size: 9,
            template: false,
            host: Host::default(),
            placement: Placement::root(),
            bind,
            bind_accel: Vec::new(),
            bind_volume: Vec::new(),
        };
        let bytes = load.encode(1);
        let back = Request::decode(&frames(&bytes)[0]);
        prop_assert_eq!(back, Ok(load));
        // Cut inside the bindings (past the root placement's byte).
        let start = HEADER_LEN + 8 + 1 + 14 + PLACEMENT_BYTES;
        let at = start + 1 + cut.index(bytes.len() - start - 1);
        let frame = Frame {
            version: VERSION,
            kind: 0x0f,
            id: 1,
            payload: bytes[HEADER_LEN..at].to_vec(),
        };
        prop_assert_eq!(Request::decode(&frame), Err(Error::Malformed));
    }

    /// Any reply carrying grants decodes or is refused, and each row it
    /// gives holds only rights its object may hold.
    #[test]
    fn hostile_grant_rows_are_checked(
        tail in proptest::collection::vec(any::<u8>(), 0..128),
    ) {
        let mut payload = 5u64.to_le_bytes().to_vec();
        payload.push(6);
        payload.extend(tail);
        let frame = Frame { version: VERSION, kind: 0x81, id: 1, payload };
        if let Ok(Message::Done { body: Body::Grants(rows), .. }) = Message::decode(&frame) {
            for g in rows {
                prop_assert_eq!(g.rights & !g.object.rights(), 0);
            }
        }
    }

    /// Any payload under any request or message kind decodes or is refused.
    #[test]
    fn any_payload_never_panics(kind in any::<u8>(), payload in proptest::collection::vec(any::<u8>(), 0..256)) {
        let frame = Frame { version: VERSION, kind, id: 1, payload };
        let _ = Request::decode(&frame);
        let _ = Message::decode(&frame);
    }
}

mod audit;
mod part;

/// Module children and their policies in a list are an addition to
/// version 5 (design D3a of `add-cell-modules`): a list without them keeps
/// tag 4 and the bytes it always had; one with them takes tag 8, both
/// written alike in either version the host speaks.
#[test]
fn list_modules_keep_tag_4_without_them() {
    let row = |module, modules| CellInfo {
        id: 3,
        image: b"asker".to_vec(),
        state: State::Running,
        tree: Some(TreeInfo {
            parent: 1,
            root: 1,
            label: b"coder".to_vec(),
            limits: Limits::NONE,
            egress: Egress::None,
            module,
            modules,
        }),
    };
    let list = |rows| Message::Done {
        ns: 1500,
        body: Body::List(rows),
    };
    let plain = list(vec![row(false, None)]);
    let new = plain.encode_as(VERSION, 11);
    let old = plain.encode_as(PREVIOUS, 11);
    let (fnew, fold) = (&host_frames(&new)[0], &host_frames(&old)[0]);
    assert_eq!(fnew.payload, fold.payload, "the bytes it always had");
    assert_eq!(fnew.payload[8], 4, "tag 4");
    let policy = crate::cell::Modules {
        children: 2,
        memory: 8 << 20,
        cpu_ns: u64::MAX,
        sockets: 4,
        host: false,
        entries: vec![crate::cell::Allow {
            module: b"python".to_vec(),
            version: b"3".to_vec(),
            memory: u64::MAX,
            cpu_ns: u64::MAX,
            sockets: u32::MAX,
            flags: 0,
        }],
    };
    let delegated = list(vec![row(true, Some(Box::new(policy))), row(false, None)]);
    let found = host_frames(&delegated.encode_as(VERSION, 12));
    assert_eq!(found[0].payload[8], 8, "tag 8");
    assert_eq!(Message::decode(&found[0]), Ok(delegated.clone()));
    let found = host_frames(&delegated.encode_as(PREVIOUS, 12));
    assert_eq!(found[0].payload[8], 8, "tag 8 in version 14");
    assert_eq!(Message::decode(&found[0]), Ok(delegated));
}

/// What version 6 added, written alike in versions 19 and 20 and read in
/// both: the host still speaks it (design D20 of `add-cell-hierarchy`).
fn in_both_versions(request: &Request) {
    let mut old = request.encode(1);
    old[2] = PREVIOUS;
    assert_eq!(
        request.encode_as(PREVIOUS, 1),
        Ok(old.clone()),
        "{request:?}"
    );
    assert_eq!(Request::decode(&host_frames(&old)[0]).as_ref(), Ok(request));
}

/// A reply's [`in_both_versions`].
fn reply_in_both_versions(reply: &Message) {
    let mut old = reply.encode(2);
    old[2] = PREVIOUS;
    assert_eq!(reply.encode_as(PREVIOUS, 2), old, "{reply:?}");
    assert_eq!(Message::decode(&host_frames(&old)[0]).as_ref(), Ok(reply));
}

/// The module table's requests and a policy at `run` are additions to
/// version 6 (design D4 of `add-cell-modules`): both versions the host
/// speaks say them alike, a `run` without a policy keeps the bytes it
/// had, and a table in a reply reads in either.
#[test]
fn module_requests_since_version_6() {
    let policy = crate::cell::Modules {
        children: 1,
        memory: 4 << 20,
        cpu_ns: u64::MAX,
        sockets: 2,
        host: true,
        entries: vec![crate::cell::Allow {
            module: b"net".to_vec(),
            version: Vec::new(),
            memory: u64::MAX,
            cpu_ns: u64::MAX,
            sockets: u32::MAX,
            flags: crate::cell::allow::UNSIGNED,
        }],
    };
    let load = Request::LoadModule {
        template: 4,
        name: b"net".to_vec(),
        version: b"1".to_vec(),
        digest: [0xa5; 64],
        unsigned: true,
        egress: Egress::Full,
        min: Limits::NONE,
    };
    let unload = Request::UnloadModule {
        name: b"net".to_vec(),
        version: b"1".to_vec(),
        kill: true,
    };
    let with_policy = Request::Run(Run {
        modules: Some(Box::new(policy)),
        ..run_request()
    });
    for request in [load.clone(), Request::Modules, unload, with_policy.clone()] {
        in_both_versions(&request);
    }
    // A run without a policy has the bytes it had; with one, they follow.
    let plain = Request::Run(run_request()).encode(1);
    let more = with_policy.encode(1);
    assert_eq!(more[HEADER_LEN..plain.len()], plain[HEADER_LEN..]);
    // A policy cut short, or with an unknown flag, is refused.
    let mut short = frames(&more).remove(0);
    short.payload.pop();
    assert_eq!(Request::decode(&short), Err(Error::Malformed));
    let mut flags = frames(&more).remove(0);
    *flags.payload.last_mut().unwrap() = 0x80;
    assert_eq!(Request::decode(&flags), Err(Error::Malformed));
    // A digest cut short.
    let mut cut = frames(&load.encode(1)).remove(0);
    cut.payload.truncate(4 + 4 + 3 + 4 + 1 + 40);
    assert_eq!(Request::decode(&cut), Err(Error::Malformed));
    let reply = Message::Done {
        ns: 1,
        body: Body::Modules(vec![ModuleInfo {
            name: b"net".to_vec(),
            version: b"1".to_vec(),
            digest: [0xa5; 64],
            unsigned: true,
            template: 4,
            children: vec![7, 9],
        }]),
    };
    reply_in_both_versions(&reply);
}

/// A builder's flag at the end of `run` and the floor's `index` rules
/// (version 6, design D5 of `add-cell-modules`): written only when set,
/// so a run or floor without them has the bytes it had, alike in both
/// versions the host speaks.
#[test]
fn builder_fields_are_written_only_when_set() {
    let index = vec![Rule {
        proto: Proto::Tcp,
        addr: [10, 0, 2, 2],
        prefix: 32,
        lo: 8080,
        hi: 8080,
        opens: false,
    }];
    let floor = Request::Floor {
        deny: Vec::new(),
        carved: Vec::new(),
        index: index.clone(),
    };
    let builder = Request::Run(Run {
        builder: true,
        ..run_request()
    });
    let both = Request::Run(Run {
        builder: true,
        modules: Some(Box::new(crate::cell::Modules {
            children: 1,
            memory: 1 << 20,
            cpu_ns: 1,
            sockets: 1,
            host: false,
            entries: Vec::new(),
        })),
        ..run_request()
    });
    for request in [floor, builder.clone(), both] {
        in_both_versions(&request);
    }
    // Without them, the bytes they had, in both versions.
    let plain_floor = Request::Floor {
        deny: Vec::new(),
        carved: index,
        index: Vec::new(),
    };
    let plain = plain_floor.encode_as(PREVIOUS, 1).unwrap();
    assert_eq!(plain[HEADER_LEN..], plain_floor.encode(1)[HEADER_LEN..]);
    let plain = Request::Run(run_request()).encode(1);
    let more = builder.encode(1);
    assert_eq!(more[HEADER_LEN..plain.len()], plain[HEADER_LEN..]);
    assert_eq!(more.len(), plain.len() + 1);
    // A flag other than 1 and an empty index list are refused.
    // The flags byte: zero (written only when a flag is set), a profile
    // past `baseline`, an unknown bit (design D6 of `add-cpu-profile`).
    for bad in [0, 2 << 1, 3 << 1, 1 << 3, 0x80] {
        let mut flag = frames(&more).remove(0);
        *flag.payload.last_mut().unwrap() = bad;
        assert_eq!(Request::decode(&flag), Err(Error::Malformed), "{bad:#x}");
    }
    let mut empty = frames(&plain_floor.encode(1)).remove(0);
    empty.payload.extend_from_slice(&[0; 4]);
    assert_eq!(Request::decode(&empty), Err(Error::Malformed));
}

/// A CPU profile at `run` (version 6, design D6 of `add-cpu-profile`):
/// in the byte of the builder flag, every combination round-trips with
/// one encoding; a run with neither keeps the bytes it had, a builder its
/// byte 1; both versions the host speaks write them alike.
#[test]
fn cpu_profile_shares_the_builder_byte() {
    let plain = Request::Run(run_request()).encode(1);
    for (builder, cpu_profile, byte) in [
        (false, CpuProfile::Host, None),
        (true, CpuProfile::Host, Some(1)),
        (false, CpuProfile::Baseline, Some(2)),
        (true, CpuProfile::Baseline, Some(3)),
    ] {
        let request = Request::Run(Run {
            builder,
            cpu_profile,
            ..run_request()
        });
        let bytes = request.encode(1);
        assert_eq!(bytes[HEADER_LEN..plain.len()], plain[HEADER_LEN..]);
        assert_eq!(bytes[plain.len()..].first().copied(), byte, "{request:?}");
        assert_eq!(bytes.len(), plain.len() + byte.is_some() as usize);
        let found = frames(&bytes);
        assert_eq!(Request::decode(&found[0]), Ok(request.clone()));
        in_both_versions(&request);
    }
}

/// Taking the lockfiles cells asked for (version 6, design D5 of
/// `add-cell-modules`): the request and its reply, alike in both versions
/// the host speaks; a reply cut short is refused.
#[test]
fn lockfile_requests_since_version_6() {
    in_both_versions(&Request::ModuleRequests);
    let reply = Message::Done {
        ns: 1,
        body: Body::ModuleRequests(vec![ModuleRequest {
            id: 3,
            cell: 9,
            lockfile: b"rhizo-demo==1.0 --hash=sha256:00\n".to_vec(),
        }]),
    };
    reply_in_both_versions(&reply);
    let found = host_frames(&reply.encode(2));
    let mut cut = found[0].clone();
    cut.payload.pop();
    assert_eq!(Message::decode(&cut), Err(Error::Malformed));
}

/// Change `add-signals`, task 1.4: the signal right is a cell right of
/// version 6, granted and listed alike in both versions the host speaks,
/// and never on a channel.
#[test]
fn signal_right() {
    let grant = Request::Grant {
        to: 7,
        object: Grantable::Cell(3),
        rights: rights::SIGNAL,
        label: b"peer".to_vec(),
    };
    in_both_versions(&grant);
    let on_channel = Request::Grant {
        to: 7,
        object: Grantable::Channel(3),
        rights: rights::SIGNAL,
        label: b"peer".to_vec(),
    };
    assert_eq!(
        Request::decode(&frames(&on_channel.encode(1))[0]),
        Err(Error::Malformed),
        "a cell's right on a channel"
    );
    let row = GrantInfo {
        id: 1,
        holder: 2,
        object: Held::Cell(3),
        rights: rights::SIGNAL | rights::OBSERVE,
        label: b"peer".to_vec(),
        grantor: 0,
        parent: None,
    };
    let reply = Message::Done {
        ns: 1,
        body: Body::Grants(vec![row]),
    };
    reply_in_both_versions(&reply);
}

/// The record on `limits` (version 6, design D7 of `add-budgets-v2`):
/// written after the limits only when it changes something, so a
/// `limits` without one keeps its bytes, alike in both versions the host
/// speaks.
#[test]
fn limits_budgets_are_written_only_when_set() {
    let limits = |budgets| Request::Limits {
        cell: 7,
        limits: Limits::NONE,
        budgets,
    };
    let plain = limits(Budgets::NONE);
    let old = plain.encode_as(PREVIOUS, 1).unwrap();
    assert_eq!(old[HEADER_LEN..], plain.encode(1)[HEADER_LEN..]);
    for budgets in [
        Budgets {
            net: Some(Some(NetBudget {
                bps: 256 << 10,
                conns: 8,
            })),
            deadline: None,
        },
        Budgets {
            net: Some(None),
            deadline: Some(None),
        },
        Budgets {
            net: None,
            deadline: Some(Some((90_000_000_000, OnDeadline::Kill))),
        },
    ] {
        let request = limits(budgets);
        let bytes = request.encode(1);
        assert_eq!(bytes.len(), plain.encode(1).len() + 24);
        in_both_versions(&request);
    }
    // No budget of its own is written one way only.
    let unlimited = limits(Budgets {
        net: Some(Some(NetBudget::NONE)),
        deadline: None,
    });
    let none = limits(Budgets {
        net: Some(None),
        deadline: None,
    });
    assert_eq!(unlimited.encode(1), none.encode(1));
}

/// Every way a record can be wrong is refused: unknown bits, padding,
/// nothing set, an unknown action, a time without an action, fields of a
/// part not set, and a cut record.
#[test]
fn limits_budgets_are_checked() {
    let good = Request::Limits {
        cell: 7,
        limits: Limits::NONE,
        budgets: Budgets {
            net: None,
            deadline: Some(Some((5, OnDeadline::Suspend))),
        },
    };
    let found = frames(&good.encode(1)).remove(0);
    let at = found.payload.len() - 24;
    // The record with byte `i` set to `v`.
    let with = |i: usize, v: u8| {
        let mut payload = found.payload.clone();
        payload[at + i] = v;
        Request::decode(&Frame {
            payload,
            ..found.clone()
        })
    };
    assert_eq!(with(0, 2), Ok(good));
    for (what, i, v) in [
        ("an unknown bit", 0, 6),
        ("nothing set", 0, 0),
        ("padding", 2, 1),
        ("padding", 3, 1),
        ("an unknown action", 1, 3),
        ("a time without an action", 1, 0),
        ("connections of a budget not set", 4, 1),
        ("a rate of a budget not set", 8, 1),
        ("an action of a deadline not set", 0, 1),
    ] {
        assert_eq!(with(i, v), Err(Error::Malformed), "{what}");
    }
    // Cut anywhere in the record.
    for len in at + 1..found.payload.len() {
        let cut = Frame {
            payload: found.payload[..len].to_vec(),
            ..found.clone()
        };
        assert_eq!(Request::decode(&cut), Err(Error::Malformed), "{len}");
    }
}

/// A detail longer than a record goes on in the next, no rule cut in two
/// (change `wider-deny-floor`).
#[test]
fn a_long_floor_is_audited_whole() {
    use crate::audit::{DETAIL_MAX, pieces};
    let rules: Vec<String> = (0..64)
        .map(|i| format!("any:203.0.{i}.113/32:0-65535"))
        .collect();
    let detail = format!("carved out nothing, deny {}", rules.join(","));
    let got: Vec<&[u8]> = pieces(detail.as_bytes()).collect();
    assert!(got.iter().all(|p| p.len() <= DETAIL_MAX));
    assert_eq!(got.concat(), detail.as_bytes());
    for rule in &rules {
        let whole = |p: &&[u8]| p.windows(rule.len()).any(|w| w == rule.as_bytes());
        assert_eq!(got.iter().filter(|p| whole(p)).count(), 1, "{rule}");
    }
    assert_eq!(pieces(b"").collect::<Vec<_>>(), [b""]);
    let solid = [b'x'; 2 * DETAIL_MAX + 1];
    assert_eq!(
        pieces(&solid).map(<[u8]>::len).collect::<Vec<_>>(),
        [200, 200, 1]
    );
}

/// Only `bytes` with data may wait, from its header to its last byte.
#[test]
fn only_bytes_with_data_may_wait() {
    let waits = |request: &Request| {
        let mut d = Decoder::new();
        let frame = request.encode(1);
        let inside = |&b: &u8| {
            d.push(b);
            d.in_bytes()
        };
        frame.iter().map(inside).filter(|&w| w).count()
    };
    let bytes = |n: usize| Request::Bytes {
        connection: 1,
        piece: Piece {
            taken: 7,
            end: End::Shut,
            data: vec![1; n],
        },
    };
    assert_eq!(waits(&bytes(0)), 0);
    assert_eq!(waits(&bytes(1)), Request::EMPTY_BYTES + 1);
    assert_eq!(waits(&Request::List), 0);
    assert_eq!(waits(&Request::Kill(1)), 0);
}

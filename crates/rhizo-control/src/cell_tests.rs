//! A cell's requests on its kernel endpoint: they round-trip, and any
//! bytes a cell sends are refused or read back as they were sent.

use super::*;
use crate::tests::{bytes, egress, limits};
use crate::{Request, encode_frame_as};
use proptest::prelude::*;

fn spawn() -> Spawn {
    Spawn {
        source: Source::Fork,
        label: b"child".to_vec(),
        limits: Limits {
            memory: 16 << 20,
            ..Limits::NONE
        },
        egress: Egress::None,
        ceiling: None,
        on_parent_end: OnParentEnd::Cascade,
        kernel: 0,
        pass: alloc::vec![Pass {
            handle: Ref::Sent(0),
            rights: rights::SEND | rights::RECEIVE,
            label: b"tools".to_vec(),
        }],
        channel: None,
    }
}

#[test]
fn each_request_needs_its_right() {
    let all = [
        (CellRequest::Spawn(spawn()), kernel::SPAWN),
        (CellRequest::Channel { rights: 0 }, kernel::CHANNEL),
        (
            CellRequest::Derive {
                handle: Ref::Sent(0),
                rights: 0,
                label: Vec::new(),
            },
            kernel::DERIVE,
        ),
        (
            CellRequest::Revoke {
                handle: Ref::Sent(0),
            },
            kernel::REVOKE,
        ),
        (
            CellRequest::Narrow {
                cell: b"c".to_vec(),
                egress: Egress::None,
                ceiling: None,
            },
            kernel::NARROW,
        ),
        (
            CellRequest::Reparent {
                cell: b"c".to_vec(),
                to: None,
            },
            kernel::NARROW,
        ),
        (
            CellRequest::Promote {
                cell: b"c".to_vec(),
            },
            kernel::NARROW,
        ),
        (CellRequest::Add(add()), kernel::MODULES),
        (CellRequest::Approvals, kernel::SPAWN),
        (
            CellRequest::Answer {
                id: 1,
                approve: true,
            },
            kernel::SPAWN,
        ),
        (CellRequest::Lockfile(b"x==1".to_vec()), kernel::MODULES),
    ];
    for (request, right) in all {
        assert_eq!(request.right(), right, "{request:?}");
        assert_eq!(kernel::ALL & right, right);
    }
}

#[test]
fn a_request_names_the_handles_it_sent() {
    let mut s = spawn();
    s.source = Source::Template(b"t".to_vec());
    s.pass.push(Pass {
        handle: Ref::Cell(b"c".to_vec()),
        rights: 0,
        label: b"c".to_vec(),
    });
    s.pass.push(Pass {
        handle: Ref::Sent(3),
        rights: 0,
        label: b"d".to_vec(),
    });
    assert_eq!(CellRequest::Spawn(s).sent(), [0, 3]);
    let derive = CellRequest::Derive {
        handle: Ref::Cell(b"c".to_vec()),
        rights: 0,
        label: b"e".to_vec(),
    };
    assert_eq!(derive.sent(), []);
    assert_eq!(CellRequest::Channel { rights: 0 }.sent(), []);
}

fn add() -> Add {
    Add {
        module: b"numpy".to_vec(),
        version: b"2".to_vec(),
        label: b"np".to_vec(),
        limits: Limits::NONE,
        delegate: None,
    }
}

fn promote() -> CellRequest {
    CellRequest::Promote {
        cell: b"c".to_vec(),
    }
}

#[test]
fn a_message_is_exactly_one_frame() {
    let frame = promote().encode(7);
    assert_eq!(CellRequest::decode(&frame), Ok((7, promote())));
    // Cut short, or with bytes after it.
    for cut in 0..frame.len() {
        let id = if cut < HEADER_LEN { 0 } else { 7 };
        assert_eq!(
            CellRequest::decode(&frame[..cut]),
            Err((id, Error::Malformed))
        );
    }
    let mut longer = frame.clone();
    longer.push(0);
    assert_eq!(CellRequest::decode(&longer), Err((7, Error::Malformed)));
    // Another version, or no frame.
    let old = encode_frame_as(crate::PREVIOUS, 0x26, 7, &frame[HEADER_LEN..]);
    assert_eq!(CellRequest::decode(&old), Err((7, Error::Version)));
    let mut text = frame;
    text[1] = b'Y';
    assert_eq!(CellRequest::decode(&text), Err((0, Error::Malformed)));
}

#[test]
fn host_requests_are_no_cell_requests() {
    for request in [Request::List, Request::Kill(2), Request::Revoke(3)] {
        assert_eq!(
            CellRequest::decode(&request.encode(5)),
            Err((5, Error::UnknownKind))
        );
    }
}

#[test]
fn handles_rights_and_tags_are_checked() {
    let refused = |request: &CellRequest, at: usize, byte: u8| {
        let mut frame = request.encode(1);
        frame[HEADER_LEN + at] = byte;
        assert_eq!(
            CellRequest::decode(&frame),
            Err((1, Error::Malformed)),
            "{request:?} with {byte:#x} at {at}"
        );
    };
    // A handle past the most a message carries, or of no kind.
    let revoke = CellRequest::Revoke {
        handle: Ref::Sent(0),
    };
    refused(&revoke, 1, MESSAGE_HANDLES);
    refused(&revoke, 1, 0xff);
    refused(&revoke, 0, 2);
    // A new parent that is neither named nor the requester.
    let reparent = CellRequest::Reparent {
        cell: b"c".to_vec(),
        to: None,
    };
    refused(&reparent, 5, 2);
    // Rights no channel's end has.
    refused(&CellRequest::Channel { rights: 0 }, 1, 1);
    // A source, a policy for a parent's end and kernel rights that are
    // none, and a channel flag that is no flag.
    let s = CellRequest::Spawn(spawn());
    refused(&s, 0, 3);
    let len = s.encode(1).len() - HEADER_LEN;
    let pass = 4 + (2 + 2 + 4 + 5);
    refused(&s, len - 1 - pass - 2, 2);
    refused(&s, len - 1 - pass - 1, kernel::ALL + 1);
    refused(&s, len - 1, 2);
    // A channel to the child with rights no end has.
    let mut linked = spawn();
    linked.channel = Some(Link {
        rights: rights::SEND,
        label: b"up".to_vec(),
    });
    let linked = CellRequest::Spawn(linked);
    let len = linked.encode(1).len() - HEADER_LEN;
    refused(&linked, len - 6 - 1, 0x80);
}

#[test]
fn replies_round_trip() {
    for reply in [
        CellReply::Done(0),
        CellReply::Done(9),
        CellReply::Failed(13),
    ] {
        assert_eq!(CellReply::decode(&reply.encode(4)), Ok((4, reply)));
    }
    let mut frame = CellReply::Done(1).encode(4);
    frame.pop();
    assert_eq!(CellReply::decode(&frame), Err(Error::Malformed));
    assert_eq!(
        CellReply::decode(&promote().encode(4)),
        Err(Error::UnknownKind)
    );
}

fn handle() -> impl Strategy<Value = Ref> {
    prop_oneof![
        (0..MESSAGE_HANDLES).prop_map(Ref::Sent),
        bytes().prop_map(Ref::Cell),
    ]
}

fn source() -> impl Strategy<Value = Source> {
    prop_oneof![
        Just(Source::Fork),
        bytes().prop_map(Source::Template),
        (bytes(), proptest::collection::vec(bytes(), 0..4))
            .prop_map(|(path, argv)| Source::Program { path, argv }),
    ]
}

fn request() -> impl Strategy<Value = CellRequest> {
    let pass = (handle(), any::<u16>(), bytes()).prop_map(|(handle, rights, label)| Pass {
        handle,
        rights,
        label,
    });
    let channel = || any::<u16>().prop_map(|r| r & rights::CHANNEL);
    let link = proptest::option::of(
        (channel(), bytes()).prop_map(|(rights, label)| Link { rights, label }),
    );
    let spawn = (
        source(),
        bytes(),
        limits(),
        egress(),
        proptest::option::of(egress()),
        any::<bool>(),
        any::<u8>().prop_map(|k| k & kernel::ALL),
        proptest::collection::vec(pass, 0..4),
        link,
    )
        .prop_map(
            |(source, label, limits, egress, ceiling, promote, kernel, pass, channel)| {
                CellRequest::Spawn(Spawn {
                    source,
                    label,
                    limits,
                    egress,
                    ceiling,
                    on_parent_end: [OnParentEnd::Cascade, OnParentEnd::Promote]
                        [usize::from(promote)],
                    kernel,
                    pass,
                    channel,
                })
            },
        );
    prop_oneof![
        spawn,
        channel().prop_map(|rights| CellRequest::Channel { rights }),
        (handle(), any::<u16>(), bytes()).prop_map(|(handle, rights, label)| {
            CellRequest::Derive {
                handle,
                rights,
                label,
            }
        }),
        handle().prop_map(|handle| CellRequest::Revoke { handle }),
        (bytes(), egress(), proptest::option::of(egress())).prop_map(|(cell, egress, ceiling)| {
            CellRequest::Narrow {
                cell,
                egress,
                ceiling,
            }
        }),
        (bytes(), proptest::option::of(bytes()))
            .prop_map(|(cell, to)| CellRequest::Reparent { cell, to }),
        bytes().prop_map(|cell| CellRequest::Promote { cell }),
        (
            bytes(),
            bytes(),
            bytes(),
            limits(),
            proptest::option::of(modules().prop_map(alloc::boxed::Box::new))
        )
            .prop_map(|(module, version, label, limits, delegate)| {
                CellRequest::Add(Add {
                    module,
                    version,
                    label,
                    limits,
                    delegate,
                })
            }),
        Just(CellRequest::Approvals),
        (any::<u32>(), any::<bool>()).prop_map(|(id, approve)| CellRequest::Answer { id, approve }),
        bytes().prop_map(CellRequest::Lockfile),
    ]
}

pub(crate) fn modules() -> impl Strategy<Value = Modules> {
    let allow = (bytes(), bytes(), any::<(u64, u64, u32)>(), 0..=allow::ALL).prop_map(
        |(module, version, (memory, cpu_ns, sockets), flags)| Allow {
            module,
            version,
            memory,
            cpu_ns,
            sockets,
            flags,
        },
    );
    (
        any::<(u32, u64, u64, u32, bool)>(),
        proptest::collection::vec(allow, 0..3),
    )
        .prop_map(
            |((children, memory, cpu_ns, sockets, host), entries)| Modules {
                children,
                memory,
                cpu_ns,
                sockets,
                host,
                entries,
            },
        )
}

fn grants() -> impl Strategy<Value = Grants> {
    (
        any::<[u8; 64]>(),
        any::<bool>(),
        limits(),
        proptest::option::of(bytes()),
        proptest::option::of(modules().prop_map(Box::new)),
    )
        .prop_map(|(digest, unsigned, limits, files, delegate)| Grants {
            digest,
            unsigned,
            limits,
            files,
            delegate,
        })
}

pub(crate) fn approval() -> impl Strategy<Value = Approval> {
    (approval_v11(), grants()).prop_map(|(a, g)| Approval {
        grants: Some(Box::new(g)),
        ..a
    })
}

/// As version 11 says it: without the rest of what it grants.
pub(crate) fn approval_v11() -> impl Strategy<Value = Approval> {
    (any::<u32>(), bytes(), bytes(), bytes(), egress()).prop_map(
        |(cell, label, module, version, egress)| Approval {
            cell,
            label,
            module,
            version,
            egress,
            grants: None,
        },
    )
}

/// What a request read from a cell holds: positions within a message's
/// handles, rights within their kind's.
fn checked(request: &CellRequest) -> Result<(), TestCaseError> {
    for h in request.sent() {
        prop_assert!(h < MESSAGE_HANDLES);
    }
    match request {
        CellRequest::Spawn(s) => {
            prop_assert_eq!(s.kernel & !kernel::ALL, 0);
            if let Some(l) = &s.channel {
                prop_assert_eq!(l.rights & !rights::CHANNEL, 0);
            }
        }
        CellRequest::Channel { rights: r } => prop_assert_eq!(r & !rights::CHANNEL, 0),
        _ => {}
    }
    Ok(())
}

proptest! {
    /// Every request reads back as it was sent.
    #[test]
    fn round_trip(request in request(), id in any::<u32>()) {
        let frame = request.encode(id);
        prop_assert_eq!(CellRequest::decode(&frame), Ok((id, request)));
    }

    /// Every approval request reads back as it was sent; it is no cell
    /// request, and no request is one.
    #[test]
    fn approvals_round_trip(approval in approval(), id in any::<u32>()) {
        let frame = approval.encode(id);
        prop_assert_eq!(Approval::decode(&frame), Ok((id, approval)));
        prop_assert_eq!(CellRequest::decode(&frame), Err((id, Error::UnknownKind)));
        let request = CellRequest::Approvals.encode(id);
        prop_assert_eq!(Approval::decode(&request), Err(Error::UnknownKind));
        prop_assert!(Approval::decode(&frame[..frame.len() - 1]).is_err());
    }

    /// Any bytes at all: never a panic, and what reads as a request is
    /// checked and is exactly the bytes sent.
    #[test]
    fn any_bytes_never_panic(message in proptest::collection::vec(any::<u8>(), 0..256)) {
        if let Ok((id, request)) = CellRequest::decode(&message) {
            checked(&request)?;
            prop_assert_eq!(&request.encode(id), &message);
        }
        if let Ok((id, reply)) = CellReply::decode(&message) {
            prop_assert_eq!(&reply.encode(id), &message);
        }
        if let Ok((id, approval)) = Approval::decode(&message) {
            prop_assert_eq!(&approval.encode(id), &message);
        }
    }

    /// Any payload under a well-formed header of every kind: refused as
    /// malformed or an unknown kind, or read as a checked request that
    /// encodes to the same payload.
    #[test]
    fn hostile_payloads_are_checked(
        kind in prop_oneof![0x20u8..=0x2a, any::<u8>()],
        id in any::<u32>(),
        payload in proptest::collection::vec(any::<u8>(), 0..160),
    ) {
        let frame = crate::encode_frame(kind, id, &payload);
        match CellRequest::decode(&frame) {
            Ok((got, request)) => {
                prop_assert_eq!(got, id);
                checked(&request)?;
                prop_assert_eq!(&request.encode(id), &frame);
            }
            Err((got, e)) => {
                prop_assert_eq!(got, id);
                let known = (0x20..=0x2a).contains(&kind);
                prop_assert_eq!(e, if known { Error::Malformed } else { Error::UnknownKind });
            }
        }
    }

    /// A request cut anywhere, or with a byte changed, never panics; cut,
    /// it is refused.
    #[test]
    fn damaged_requests_are_survived(
        request in request(),
        cut in any::<prop::sample::Index>(),
        at in any::<prop::sample::Index>(),
        byte in any::<u8>(),
    ) {
        let frame = request.encode(2);
        let n = cut.index(frame.len());
        prop_assert!(CellRequest::decode(&frame[..n]).is_err());
        let mut changed = frame.clone();
        changed[at.index(frame.len())] = byte;
        if let Ok((id, got)) = CellRequest::decode(&changed) {
            checked(&got)?;
            prop_assert_eq!(&got.encode(id), &changed);
        }
    }
}

/// A delegation for `add`: two children and 512 MiB, `python` 3.13 and
/// `numpy` 2 asked for each time.
fn delegate() -> Modules {
    let entry = |module: &[u8], version: &[u8]| Allow {
        module: module.to_vec(),
        version: version.to_vec(),
        memory: u64::MAX,
        cpu_ns: u64::MAX,
        sockets: u32::MAX,
        flags: allow::ASK,
    };
    Modules {
        children: 2,
        memory: 512 << 20,
        cpu_ns: u64::MAX,
        sockets: 8,
        host: false,
        entries: alloc::vec![entry(b"python", b"3.13"), entry(b"numpy", b"2")],
    }
}

/// How an `add` read before its `delegate` section (version 5 as #230
/// left it): any byte past the limits is refused.
fn add_before_delegation(message: &[u8]) -> Result<Add, Error> {
    let (kind, _, payload) = frame(message).map_err(|(_, e)| e)?;
    assert_eq!(kind, kind::ADD);
    let mut r = Reader(payload);
    let add = Add {
        module: r.bytes()?,
        version: r.bytes()?,
        label: r.bytes()?,
        limits: r.limits()?,
        delegate: None,
    };
    r.end()?;
    Ok(add)
}

/// The `delegate` section is an addition to version 5 (design D3a): an add
/// without one is the frame it always was, which both readers take alike;
/// one with it is refused cleanly by a reader from before it, and read
/// back by the current one; a broken section is refused, never misread.
#[test]
fn add_delegate_is_an_addition_to_version_5() {
    let plain = CellRequest::Add(add()).encode(7);
    let mut payload = Vec::new();
    for field in [&b"numpy"[..], b"2", b"np"] {
        payload.extend_from_slice(&(field.len() as u32).to_le_bytes());
        payload.extend_from_slice(field);
    }
    payload.extend_from_slice(&u64::MAX.to_le_bytes());
    payload.extend_from_slice(&u64::MAX.to_le_bytes());
    payload.extend_from_slice(&u32::MAX.to_le_bytes());
    payload.extend_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(
        plain,
        crate::encode_frame(kind::ADD, 7, &payload),
        "unchanged"
    );
    assert_eq!(add_before_delegation(&plain), Ok(add()));
    assert_eq!(
        CellRequest::decode(&plain),
        Ok((7, CellRequest::Add(add())))
    );

    let with = Add {
        delegate: Some(alloc::boxed::Box::new(delegate())),
        ..add()
    };
    let new = CellRequest::Add(with.clone()).encode(8);
    assert_eq!(add_before_delegation(&new), Err(Error::Malformed));
    assert_eq!(CellRequest::decode(&new), Ok((8, CellRequest::Add(with))));

    // Cut anywhere inside the section, or with a flag past the known
    // ones: refused.
    let body = &new[HEADER_LEN..];
    for cut in payload.len() + 1..body.len() {
        let cut = crate::encode_frame(kind::ADD, 8, &body[..cut]);
        assert_eq!(CellRequest::decode(&cut), Err((8, Error::Malformed)));
    }
    let mut odd = body.to_vec();
    *odd.last_mut().unwrap() = allow::ALL + 1;
    let odd = crate::encode_frame(kind::ADD, 8, &odd);
    assert_eq!(CellRequest::decode(&odd), Err((8, Error::Malformed)));
}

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
        (bytes(), bytes(), bytes(), limits()).prop_map(|(module, version, label, limits)| {
            CellRequest::Add(Add {
                module,
                version,
                label,
                limits,
            })
        }),
        Just(CellRequest::Approvals),
        (any::<u32>(), any::<bool>()).prop_map(|(id, approve)| CellRequest::Answer { id, approve }),
    ]
}

pub(crate) fn approval() -> impl Strategy<Value = Approval> {
    (any::<u32>(), bytes(), bytes(), bytes(), egress()).prop_map(
        |(cell, label, module, version, egress)| Approval {
            cell,
            label,
            module,
            version,
            egress,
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
        kind in prop_oneof![0x20u8..=0x29, any::<u8>()],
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
                let known = (0x20..=0x29).contains(&kind);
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

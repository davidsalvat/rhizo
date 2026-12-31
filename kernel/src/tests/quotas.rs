//! Quotas (spec `isolation`, change `add-cell-quotas`).

use super::*;
use crate::cell::Inbound;
use core::sync::atomic::Ordering;
use rhizo_cell::quota::Quota;
use rhizo_control::{End, MAX_PIECE, Piece};

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(memory_quota_refuses_the_cell_not_the_others),
    ktest_case!(cpu_quota_ends_the_cell),
    ktest_case!(pages_given_up_in_the_snapshot_stop_counting),
    ktest_case!(a_copy_starts_with_no_cpu_time_used),
    ktest_case!(file_and_socket_quotas_travel_with_the_cell),
    ktest_case!(a_cell_holds_a_bounded_share_of_sockets),
    ktest_case!(pipes_count),
    ktest_case!(mapped_file_pages_count),
    ktest_case!(a_program_of_private_files_counts_in_each_child),
    ktest_case!(a_child_program_counts_its_parents_files),
    ktest_case!(who_deletes_a_file_a_child_program_has),
    ktest_case!(a_child_program_without_room_for_its_files),
    ktest_case!(a_child_program_refused_late_changes_nothing),
    ktest_case!(file_holes_count),
    ktest_case!(names_of_sockets_count),
    ktest_case!(copies_of_file_pages_count),
    ktest_case!(copies_of_file_pages_unmapped_credit_what_they_took),
    ktest_case!(the_meter_counts_split_pages),
    ktest_case!(a_crew_pays_for_its_copies),
    ktest_case!(a_crew_forks_and_ends_on_every_cpu),
    ktest_case!(a_crew_counts_before_it_relies_on_a_look),
    ktest_case!(a_lead_and_its_limits),
    ktest_case!(a_lead_is_captured_once),
    ktest_case!(a_leads_limit_moves_beside_its_processes),
    ktest_case!(a_cell_without_a_limit_leaves_memory_free),
    ktest_case!(cells_without_a_limit_leave_room_together),
    ktest_case!(kernel_memory_leaves_memory_free),
    ktest_case!(a_limit_is_all_a_cells_own_beside_the_rule),
    ktest_case!(channel_queues_leave_a_limits_memory),
    ktest_case!(queues_find_the_room_they_count),
    ktest_case!(a_suspended_cell_comes_back_beside_a_full_machine),
    ktest_case!(a_cell_is_written_to_beside_a_full_machine),
    ktest_case!(queues_without_a_limit_leave_the_rest),
    ktest_case!(card_sockets_find_the_room_they_count),
    ktest_case!(queues_nobody_counts_leave_the_rest),
    ktest_case!(reset_connections_give_their_memory_back),
    ktest_case!(a_cell_comes_back_with_more_than_the_rule_allows),
    ktest_case!(copies_that_write_what_they_share_leave_memory_free),
    ktest_case!(a_big_cell_and_its_copies_go_on),
    ktest_case!(refused_forks_do_not_clear_what_a_cell_copied),
    ktest_case!(an_end_for_want_of_memory_says_who_refused),
    ktest_case!(a_cell_forked_often_goes_on),
    ktest_case!(giving_back_what_others_hold_gives_nothing),
    ktest_case!(copies_given_back_do_not_count),
    ktest_case!(idle_heap_pages_serve_a_request),
    ktest_case!(the_rule_waits_for_a_report),
    ktest_case!(memory_set_aside_counts_at_once),
    ktest_case!(groups_stop_at_the_low_mark),
    ktest_case!(a_copy_counts_the_pages_it_writes, 60),
    ktest_case!(copies_that_write_2_mib_pages, 60),
    ktest_case!(many_copies_that_write_2_mib_pages, 60),
    ktest_case!(what_the_host_writes_into_files_counts),
    ktest_case!(memory_a_copy_still_holds_is_not_set_aside),
    ktest_case!(a_cell_that_forks_itself_stays_within_its_limit),
    ktest_case!(ended_forks_give_the_guarantee_back),
    ktest_case!(a_limit_removed_and_set_again_adds_nothing),
    ktest_case!(a_child_too_small_is_refused),
    ktest_case!(a_fork_at_its_limit_splits_without_a_free_block),
    ktest_case!(a_family_writes_its_pages_beside_a_hog),
    ktest_case!(a_limited_copy_counts_what_it_writes),
    ktest_case!(running_copies_leave_memory_free_beside_a_limited_one),
    ktest_case!(a_childs_template_gives_its_limit_back),
    ktest_case!(what_copies_share_of_a_template_stays_the_hosts),
    ktest_case!(a_reserved_root_resumes_beside_a_hog),
    ktest_case!(a_page_shared_as_it_comes_back_counts),
    ktest_case!(a_full_copy_of_a_template_resumes_beside_a_hog),
    ktest_case!(a_first_limit_while_suspended),
    ktest_case!(a_first_limit_while_running),
    ktest_case!(a_first_limit_as_it_moves),
    ktest_case!(a_first_limit_counts_what_a_copy_writes),
    ktest_case!(a_first_limit_on_a_resumed_cell, 120),
    ktest_case!(a_copy_writes_a_running_2_mib_page),
    ktest_case!(a_first_limit_below_what_a_cell_holds),
    ktest_case!(a_first_limit_while_parked),
    ktest_case!(a_first_limit_while_copies_run),
    ktest_case!(what_a_first_limit_counts_comes_back),
    ktest_case!(parts_count_alike_after_a_template_goes),
    ktest_case!(files_a_copy_still_holds_are_not_set_aside),
    ktest_case!(files_copies_write_are_theirs),
    ktest_case!(files_of_a_suspended_copy_are_its_own),
    ktest_case!(what_a_report_holds_is_not_taken),
    ktest_case!(the_cells_own_part_counts_once),
    ktest_case!(a_resume_without_room_for_its_files_is_refused),
    ktest_case!(a_template_without_room_for_its_files_is_refused),
    ktest_case!(a_suspend_without_room_for_its_files_is_refused),
    ktest_case!(a_copy_short_of_memory_is_suspended_or_goes_on, 240),
    ktest_case!(a_note_is_no_reason_to_refuse_a_resume, 240),
    ktest_case!(a_resumed_cell_holds_its_files_once),
    ktest_case!(a_copy_counts_the_file_data_it_writes),
    ktest_case!(a_suspended_copy_counts_its_file_data_once),
    ktest_case!(a_cell_that_never_forks_is_never_refused),
];

/// Spec `isolation`, "Files the host writes": they count against the cell's
/// memory as the cell's own do, a file written over gives back what it held,
/// and one that does not fit changes and counts nothing, for want of the
/// cell's limit or of the machine's memory.
fn what_the_host_writes_into_files_counts() {
    const BLOCKS: u64 = 10;
    let data = |blocks: u64| alloc::vec![7; (blocks * FRAME_SIZE) as usize];
    let mut host = Host::new();
    let limited = spawn(&mut host, "idle", &[]);
    let open = spawn(&mut host, "idle", &[]);
    host.run_until(crate::cell::now_ns() + 50_000_000, |_| false);
    let used = |host: &mut Host, id| host.charged_frames(id).expect("live");
    let memory = (used(&mut host, limited) + 2 * BLOCKS) * FRAME_SIZE;
    let quota = Quota {
        memory,
        ..Quota::NONE
    };
    assert!(host.set_quota(limited, quota));
    // Those of cells that ended would be dropped to make room for a write.
    crate::cell::drop_images();
    for id in [limited, open] {
        let before = used(&mut host, id);
        // Two names, in at most a frame more than the data.
        let holds = |host: &mut Host, blocks| {
            let more = used(host, id) - before;
            assert!((blocks..=blocks + 1).contains(&more), "{more} for {blocks}");
        };
        assert!(host.write_file(id, b"/made/file", &data(BLOCKS)));
        holds(&mut host, BLOCKS);
        assert!(host.write_file(id, b"/made/file", &data(BLOCKS + BLOCKS / 2)));
        holds(&mut host, BLOCKS + BLOCKS / 2);
        assert!(host.write_file(id, b"/made/file", b"short"));
        holds(&mut host, 1);
        let refused = match id == limited {
            true => !host.write_file(id, b"/made/file", &data(4 * BLOCKS)),
            false => super::collusion::with_spare(64 << 10, || {
                !host.write_file(id, b"/made/file", &data(4 * BLOCKS))
            }),
        };
        assert!(refused, "four times as much");
        holds(&mut host, 1);
        let left = host.read_file(id, b"/made/file").expect("live");
        assert_eq!(left.as_deref(), Ok(&b"short"[..]));
        assert!(host.kill(id));
    }
}

/// Design D1 of `smaller-diffs`: the meter of a cell with a limit counts
/// what its tables hold through splits, copies and promotions, and
/// at its limit a clean 2 MiB page is written whole. A first round
/// warms up what the kernel grows on first use (the heap, the tables of
/// references); the second gives every frame back.
fn the_meter_counts_split_pages() {
    crate::cell::meter_balances_through_splits();
    let before = memory::free_bytes();
    crate::cell::meter_balances_through_splits();
    assert_eq!(memory::free_bytes(), before, "every frame returned");
}

/// Design D5 of `add-cell-processes`: the frames that the processes of a crew
/// share and copy count once each against their lead's limit.
fn a_crew_pays_for_its_copies() {
    crate::cell::a_crew_pays_for_its_copies();
}

/// [`crate::cell::a_crew_forks_and_ends_on_every_cpu`].
fn a_crew_forks_and_ends_on_every_cpu() {
    crate::cell::a_crew_forks_and_ends_on_every_cpu();
}

/// [`crate::cell::a_crew_counts_before_it_relies_on_a_look`].
fn a_crew_counts_before_it_relies_on_a_look() {
    let mut host = Host::new();
    let id = spawn(&mut host, "idle", &[]);
    crate::cell::a_crew_counts_before_it_relies_on_a_look(&mut host, id);
    assert!(host.kill(id));
}

/// A cell of 8 MiB, which may have processes or not, under one of 32 MiB.
fn under_a_parent(host: &mut Host, procs: bool) -> u32 {
    let parent = spawn(host, "idle", &[]);
    let quota = Quota {
        memory: 32 << 20,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(parent, quota, 8), "a budget");
    let id = spawn(host, "idle", &[]);
    let spec = rhizo_cap::Spec {
        limits: rhizo_cap::Limits {
            memory: 8 << 20,
            cpu_ns: u64::MAX,
            sockets: 16,
            cells: 4,
        },
        procs,
        ..Default::default()
    };
    host.place(id, parent, spec, 0).expect("placed");
    id
}

/// [`crate::cell::a_lead_and_its_limits`].
fn a_lead_and_its_limits() {
    let mut host = Host::new();
    let [lead, plain] = [true, false].map(|procs| under_a_parent(&mut host, procs));
    let spare = [(); 2].map(|()| spawn(&mut host, "idle", &[]));
    crate::cell::a_lead_and_its_limits(&mut host, lead, plain, spare);
}

/// [`crate::cell::a_lead_is_captured_once`], and then both run on.
fn a_lead_is_captured_once() {
    let before = memory::RESERVE.frames();
    let mut host = Host::new();
    let both = [(); 2].map(|()| limited(&mut host, &[b"inherits", b"4", b"2"], 12));
    let say = |host: &mut Host, id, line: &[u8]| until_said(host, id, line);
    for id in both {
        say(&mut host, id, b"filled\n");
    }
    let both = crate::cell::a_lead_is_captured_once(&mut host, both[0], both[1]);
    for id in both {
        assert!(host.write_file(id, b"/0", b""));
        host.run(|h| {
            h.output(id)
                .is_some_and(|o| o.ends_with(b"dropped\nfilled\n"))
        });
    }
    let used = both.map(|id| host.charged_frames(id));
    assert_eq!(used[0], used[1]);
    for id in both {
        assert!(host.kill(id));
    }
    assert_eq!(memory::RESERVE.frames(), before);
}

/// [`crate::cell::a_leads_limit_moves_beside_its_processes`].
fn a_leads_limit_moves_beside_its_processes() {
    let mut host = Host::new();
    let lead = under_a_parent(&mut host, true);
    let spare = spawn(&mut host, "idle", &[]);
    crate::cell::a_leads_limit_moves_beside_its_processes(&mut host, lead, spare);
}

/// Design D4 of `cow-groups`: a group copies its parts only above the
/// low mark and within the cell's limit, the written part always; run
/// twice, the second round gives every frame back.
fn groups_stop_at_the_low_mark() {
    crate::cell::groups_stop_at_the_low_mark();
    let before = memory::free_bytes();
    crate::cell::groups_stop_at_the_low_mark();
    assert_eq!(memory::free_bytes(), before, "every frame returned");
}

/// Spec `isolation`, "A copy counts the pages it writes", for random writes;
/// run again, every frame comes back.
fn a_copy_counts_the_pages_it_writes() {
    for processes in [1, 2] {
        crate::cell::counts_follow_writes(1..=8, processes);
        let before = memory::free_bytes();
        crate::cell::counts_follow_writes(1..=2, processes);
        assert_eq!(memory::free_bytes(), before, "every frame returned");
    }
}

/// A `hog` that holds 16 MiB, most of it in 2 MiB pages, of which each of
/// its copies writes `mib` as it is told to; it has a limit if `limited`.
fn holds_16_mib(host: &mut Host, mib: &[u8], limited: bool) -> u32 {
    let id = spawn(host, "hog", &[b"shared", b"16", mib]);
    until_said(host, id, b"filled\n");
    super::cells::step_until(host, "it to wait", |h| h.asleep(id));
    let quota = Quota {
        memory: 24 << 20,
        ..Quota::NONE
    };
    assert!(!limited || host.set_quota(id, quota));
    id
}

/// Tells copy `id` of [`holds_16_mib`] to write; checks that it did, or, if
/// that `fits` not, that it was refused.
fn writes(host: &mut Host, id: u32, fits: bool, what: &str) {
    assert!(host.write_file(id, b"/go", b""));
    let said = |h: &mut Host| h.output(id).is_some_and(|o| o.ends_with(b"exhausted\n"));
    host.run(|h| h.finished(id).is_some() || said(h));
    let ending = host.finished(id).map(|f| f.ending);
    if !fits {
        assert_eq!(ending, Some(Ending::Fault), "{what}");
        return;
    }
    assert_eq!(ending, None, "{what}");
    super::cells::step_until(host, "it to wait again", |h| {
        !h.is_parked(id) && h.asleep(id)
    });
}

/// [`writes`]; checks that copy `id` counts what it holds then.
fn writes_its_part(host: &mut Host, id: u32, fits: bool, what: &str) {
    writes(host, id, fits, what);
    if !fits {
        return;
    }
    let heap = host.charged_heap(id).expect("live").div_ceil(FRAME_SIZE);
    let counts = host.charged_frames(id).expect("live") - heap;
    let holds = host.held_frames(id).expect("live");
    assert!(holds >= 1024, "{what}: {holds}");
    // Held, a 2 MiB page is one more ([`Host::held_frames`]).
    let right = counts <= holds && holds - counts <= holds / 512;
    assert!(right, "{what}: {counts} of {holds}");
}

/// Spec `isolation`, "A copy that writes 2 MiB pages": whatever made it, a
/// copy of a cell of 16 MiB counts the 4 MiB it writes, and is refused all 16
/// where its limit has no room for them.
fn copies_that_write_2_mib_pages() {
    use rhizo_cap::HOST;
    let limit = Quota {
        memory: 8 << 20,
        ..Quota::NONE
    };
    for how in ["fork", "copy", "root", "child", "asked", "added"] {
        // A child is placed as the copy of a limited cell.
        for limited in [how == "child", true] {
            for mib in [&b"4"[..], b"16"] {
                let mut host = Host::new();
                let source = holds_16_mib(&mut host, mib, limited && how != "fork");
                assert!(how == "fork" || host.freeze(source));
                let id = match how {
                    "fork" => {
                        let id = host.fork(source, 1).expect("a copy")[0];
                        assert!(host.set_quota(id, limit));
                        id
                    }
                    "copy" => {
                        let id = host.spawn_from_template(source, true, true);
                        let id = id.expect("a copy");
                        assert!(host.set_quota(id, limit));
                        id
                    }
                    "asked" => asks_for_a_copy(&mut host, source),
                    "added" => super::modules::adds_a_copy(&mut host, source).0,
                    _ => {
                        assert_eq!(host.publish(source, false), Ok(()));
                        let id = host.spawn_from_template(source, true, true);
                        let id = id.expect("a copy");
                        let parent = match how {
                            "root" => HOST,
                            _ => {
                                let parent = spawn(&mut host, "idle", &[]);
                                let quota = Quota {
                                    memory: 32 << 20,
                                    sockets: 32,
                                    ..Quota::NONE
                                };
                                assert!(host.set_limits(parent, quota, 4));
                                parent
                            }
                        };
                        let spec = super::hierarchy::child(8, 0);
                        host.place(id, parent, spec, 0).expect("placed");
                        id
                    }
                };
                let what = alloc::format!("{how}, {limited}");
                writes_its_part(&mut host, id, mib == b"4", &what);
            }
        }
    }
    // The fork of a cell that has a limit.
    let mut host = Host::new();
    let source = holds_16_mib(&mut host, b"16", true);
    let id = host.fork(source, 1).expect("a copy")[0];
    writes(&mut host, id, true, "of a limited cell");
    // It counts what it still shares with the source as well.
    let (counts, holds) = (host.charged_frames(id), host.held_frames(id));
    assert!(
        counts >= holds && holds >= Some(4096),
        "{counts:?} of {holds:?}"
    );
}

/// Spec `isolation`, "Many copies that write 2 MiB pages": also beside a cell
/// that took all it could, the copies a cell asks for, as many as its limit
/// has room for, write 4 MiB each within that limit, or are refused 16;
/// another root still takes all of its own.
fn many_copies_that_write_2_mib_pages() {
    for (mib, full) in [
        (&b"4"[..], true),
        (b"16", true),
        (b"4", false),
        (b"16", false),
    ] {
        let mut host = Host::new();
        let promised = limited(&mut host, &[b"wait", b"hold"], 32);
        let source = holds_16_mib(&mut host, mib, false);
        assert!(host.freeze(source));
        let asker = spawn(&mut host, "asker", &[b"many", b"5"]);
        let quota = Quota {
            memory: 24 << 20,
            sockets: 1000,
            ..Quota::DEFAULT
        };
        assert!(host.set_limits(asker, quota, 8));
        host.grant_kernel(asker, rhizo_control::cell::kernel::ALL)
            .expect("kernel endpoint");
        assert_eq!(host.publish(source, false), Ok(()));
        let control = rhizo_cap::Rights::CONTROL;
        host.grant(rhizo_cap::Actor::Host, asker, source, control, b"tpl")
            .expect("a control handle on the template");
        host.run(|h| {
            let said = h.output(asker).unwrap_or(b"");
            said.windows(5).any(|w| w == b"made ") && said.ends_with(b"\n")
        });
        let copies: Vec<u32> = host.tree().children(asker).collect();
        assert_eq!(copies.len(), 4, "of 5 MiB each");
        if full {
            refused_hog(&mut host, &[b"hold"]);
        }
        for &id in &copies {
            writes_its_part(&mut host, id, mib == b"4", "one of many");
            aside_is_free();
        }
        let held = |h: &mut Host, id| h.held_frames(id).unwrap_or(0);
        let all: u64 = copies.iter().map(|&id| held(&mut host, id)).sum();
        assert!(all * FRAME_SIZE <= 24 << 20, "{all} frames");
        takes(&mut host, promised, 32);
    }
}

/// Memory a hostile cell with an 8 MiB quota (`memory`) may take beyond
/// it: its page tables' tail and what the kernel keeps for it in records.
const SLACK: u64 = 1 << 20;

/// Runs `hog` cell `id` until it says `exhausted`, then checks the
/// kernel's free memory dropped by at most `most` since `free` (spec
/// `isolation`, change `meter-unmetered-memory`); ends it and returns
/// its output.
fn exhausted_within(host: &mut Host, id: u32, free: u64, most: u64) -> alloc::string::String {
    while !host.output(id).is_some_and(|o| o.ends_with(b"exhausted\n")) {
        assert!(host.finished(id).is_none(), "{:?}", host.finished(id));
        host.step();
    }
    let took = free.saturating_sub(memory::free_bytes());
    let out = alloc::string::String::from_utf8_lossy(host.output(id).expect("live")).into_owned();
    assert!(
        took <= most,
        "{out}: the kernel lost {took} bytes, at most {most} allowed"
    );
    assert!(host.kill(id));
    host.run(|h| h.finished(id).is_some());
    out
}

/// A cell with an 8 MiB memory quota makes pipes holding 64 KiB each
/// until refused: they count in its quota.
fn pipes_count() {
    const QUOTA: u64 = 8 << 20;
    let before = memory_balance();
    let mut host = Host::new();
    let free = memory::free_bytes();
    let hog = spawn(&mut host, "hog", &[b"pipes"]);
    let quota = Quota {
        memory: QUOTA,
        ..Quota::NONE
    };
    assert!(host.set_quota(hog, quota));
    exhausted_within(&mut host, hog, free, QUOTA + SLACK);
    drop(host);
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// A cell with an 8 MiB memory quota maps new contents of a file of its
/// own 1024 times, keeping every mapping, next to a cell without quota: the
/// pages it maps count in its quota (issue #731), and the other gets all
/// it asks for.
fn mapped_file_pages_count() {
    const QUOTA: u64 = 8 << 20;
    let before = memory_balance();
    let mut host = Host::new();
    let free = memory::free_bytes();
    let hog = spawn(&mut host, "hog", &[b"cache"]);
    let quota = Quota {
        memory: QUOTA,
        ..Quota::NONE
    };
    assert!(host.set_quota(hog, quota));
    while !host
        .output(hog)
        .is_some_and(|o| o.ends_with(b"exhausted\n"))
    {
        assert!(host.finished(hog).is_none(), "{:?}", host.finished(hog));
        host.step();
    }
    let other = spawn(&mut host, "hog", &[b"shares", b"16", b"1"]);
    while host.output(other) != Some(b"filled\n") {
        assert!(host.finished(other).is_none(), "{:?}", ended(&host, other));
        host.step();
    }
    assert!(host.kill(other));
    host.run(|h| h.finished(other).is_some());
    exhausted_within(&mut host, hog, free, QUOTA + SLACK);
    drop(host);
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// Children started from one program in their parent's own files each count,
/// while they run, the pages they map of it (`libc` alone is more than
/// 1 MiB); of the same program published by the host, none does. Children
/// with less than the program takes to load, a page or most of it, are
/// refused and leave nothing. The first round grows the kernel's tables,
/// which keep their room.
fn a_program_of_private_files_counts_in_each_child() {
    let private = programs(false);
    let least = SLACK / FRAME_SIZE;
    assert!(private.iter().all(|&n| n > least), "{private:?}");
    let before = memory_balance();
    let public = programs(true);
    assert!(public.iter().all(|&n| n < least / 2), "{public:?}");
    drop(public);
    programs(false);
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// Runs eight children with 4 MiB each of one program in their parent's
/// files, `published` by the host or not, and returns the frames each
/// counted while it ran. All along, the memory taken is what the cells
/// count; it is back once the children ended.
fn programs(published: bool) -> Vec<u64> {
    const LIMIT: u64 = 40 << 20;
    let bytes = crate::cell::test_image("dynamic-files");
    let mut files = rhizo_fs::Fs::decode(bytes).expect("xtask packs the dynamic hello");
    let mut argv: Vec<&[u8]> = alloc::vec![b"asker", b"programs"];
    let mut pages = Vec::new();
    if published {
        pages = crate::cell::publish_files(&mut files);
    } else {
        argv.push(b"small");
    }
    let mut host = Host::new();
    let image = crate::cell::test_image("asker");
    let asker = host
        .spawn_with_files(image, &argv, files, true, false)
        .expect("spawn asker");
    let quota = Quota {
        memory: LIMIT,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(asker, quota, 8));
    host.grant_kernel(asker, rhizo_control::cell::kernel::ALL)
        .expect("kernel endpoint");
    let free = memory::free_bytes();
    let base = host.charged_frames(asker).expect("live");
    let mut ran = Vec::new();
    loop {
        // What the asker has and what its children do is all it was given.
        let live: Vec<u32> = host.tree().iter().map(|n| n.id()).collect();
        let own = |&id: &u32| host.tree().own(id).expect("live").memory;
        assert_eq!(live.iter().map(own).sum::<u64>(), LIMIT);
        let counted: u64 = live.iter().filter_map(|&id| host.charged_frames(id)).sum();
        let counted = counted.saturating_sub(base) * FRAME_SIZE;
        let took = free.saturating_sub(memory::free_bytes());
        assert!(
            took <= counted + SLACK,
            "the kernel lost {took} bytes, the cells count {counted}"
        );
        for &id in live.iter().filter(|&&id| id != asker) {
            let frames = host.charged_frames(id).unwrap_or(0);
            assert!(frames <= (4 << 20) / FRAME_SIZE, "{id}: {frames} frames");
            if host.output(id) == Some(b"ready\n") && ran.iter().all(|&(r, _)| r != id) {
                ran.push((id, frames));
            }
        }
        if ran.len() == 8 && live == [asker] {
            break;
        }
        assert!(host.finished(asker).is_none(), "{:?}", ended(&host, asker));
        host.step();
    }
    let kept = free.saturating_sub(memory::free_bytes());
    assert!(kept <= SLACK, "{kept} bytes stayed when the children ended");
    let out = alloc::string::String::from_utf8_lossy(host.output(asker).expect("live"));
    let small = if published { "" } else { "small 12\n" };
    let wanted = [small.repeat(3), "program 0\n".repeat(8)].concat();
    assert_eq!(out, wanted);
    assert!(host.kill(asker));
    host.run(|h| h.finished(asker).is_some());
    crate::cell::withdraw_pages(&pages);
    ran.into_iter().map(|(_, frames)| frames).collect()
}

/// A cell with a limit of 12 MiB that runs `asker` as `argv` says, with that
/// program and a large file in its files, which it did not write.
fn maker(host: &mut Host, argv: &[&[u8]], memory: u64) -> u32 {
    let image = crate::cell::test_image("asker");
    let mut files = rhizo_fs::Fs::new();
    files.put_file(b"/asker", image).expect("its program");
    files
        .put_file(b"/library", &alloc::vec![7; 8 << 20])
        .expect("its library");
    let id = host
        .spawn_with_files(image, argv, files, true, false)
        .expect("spawn asker");
    let quota = Quota {
        memory,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(id, quota, 8));
    use rhizo_control::cell::kernel;
    host.grant_kernel(id, kernel::SPAWN | kernel::CHANNEL)
        .expect("kernel endpoint");
    id
}

/// What the cells of `host` count, their children's with it, is within
/// `limit` and no less than the `took` bytes the kernel gave away; what is
/// set aside is what their limits leave.
fn counted_is_taken(host: &mut Host, free: u64, limit: u64, step: &str) {
    let live: Vec<u32> = host.tree().iter().map(|n| n.id()).collect();
    let counted: u64 = live.iter().filter_map(|&id| host.charged_frames(id)).sum();
    let took = free.saturating_sub(memory::free_bytes());
    let counted = counted * FRAME_SIZE;
    assert!(
        took <= counted + SLACK && counted <= limit,
        "{step}: {took} bytes taken, {counted} counted, of {limit}"
    );
    let mut pots: Vec<_> = live.iter().filter_map(|&id| host.file_pot(id)).collect();
    pots.sort_unstable();
    pots.dedup();
    let shared: u64 = pots.iter().map(|p| p.1).sum();
    let left = super::hierarchy::left(host, None);
    assert_eq!(memory::RESERVE.promised(), left + shared, "{step}");
}

/// Spec `cell-hierarchy`, "A program with its parent's files": a cell writes a
/// file, starts a program with its files and deletes the file, again and
/// again. The children count what they hold, all within the cell's limit. The
/// first run grows the kernel's tables, which keep their room.
fn a_child_program_counts_its_parents_files() {
    rounds_of_children();
    let before = memory_balance();
    rounds_of_children();
    assert_eq!(memory_balance(), before, "every frame came back");
}

fn rounds_of_children() {
    const LIMIT: u64 = 12 << 20;
    let mut host = Host::new();
    // Children of 3 MiB: the budget has room for three, with a file each.
    let id = maker(&mut host, &[b"asker", b"rounds", b"3", b"3"], LIMIT);
    let free = memory::free_bytes();
    until_said(&mut host, id, b"rounds over\n");
    let out = "program 0\n".repeat(3) + "rounds over\n";
    assert_eq!(host.output(id), Some(out.as_bytes()));
    counted_is_taken(&mut host, free, LIMIT, "three rounds");
    let children: Vec<u32> = host.tree().children(id).collect();
    for child in children {
        assert!(host.charged_frames(child) >= Some(512), "it holds the file");
        assert!(host.kill(child));
        host.run(|h| h.finished(child).is_some());
        counted_is_taken(&mut host, free, LIMIT, "a child ended");
    }
    assert!(free.saturating_sub(memory::free_bytes()) <= SLACK);
    assert!(host.kill(id));
    host.run(|h| h.finished(id).is_some());
}

/// Of a parent and the child that runs a program of its files, either deletes
/// a file first: each counts it until it does, and the other goes on.
fn who_deletes_a_file_a_child_program_has() {
    const LIMIT: u64 = 12 << 20;
    const FILE: u64 = 512;
    for child_first in [true, false] {
        let mut host = Host::new();
        let mut argv: Vec<&[u8]> = alloc::vec![b"asker", b"rounds", b"4", b"1", b"drops"];
        if child_first {
            argv.push(b"keep");
        }
        let id = maker(&mut host, &argv, LIMIT);
        let free = memory::free_bytes();
        until_said(&mut host, id, b"rounds over\n");
        let child = host.tree().children(id).next().expect("a child");
        let counts = |h: &mut Host| [id, child].map(|c| h.charged_frames(c) >= Some(FILE));
        assert_eq!(counts(&mut host), [child_first, true]);
        assert!(host.write_file(child, b"/go", b""));
        until_said(&mut host, child, b"dropped\n");
        assert_eq!(counts(&mut host), [child_first, false]);
        counted_is_taken(&mut host, free, LIMIT, "deleted by the child");
        assert!(host.kill(id));
        host.run(|h| h.finished(id).is_some());
    }
}

/// A child whose limit has no room for the file data its parent counts is
/// refused, and changes nothing; what the parent only started with asks for
/// no room. So for a child of a child.
fn a_child_program_without_room_for_its_files() {
    const LIMIT: u64 = 12 << 20;
    let mut host = Host::new();
    // One that cannot hold the file, and one that has no room beside it for
    // the program.
    for mib in [&b"1"[..], b"2"] {
        let id = maker(&mut host, &[b"asker", b"rounds", mib, b"2"], LIMIT);
        let free = memory::free_bytes();
        until_said(&mut host, id, b"rounds over\n");
        assert_eq!(
            host.output(id),
            Some(&b"program 12\nprogram 12\nrounds over\n"[..])
        );
        assert_eq!(host.file_pot(id).map_or(0, |p| p.1), 0);
        assert!(host.charged_frames(id) < Some(512), "its files are gone");
        counted_is_taken(&mut host, free, LIMIT, "refused");
        assert!(host.kill(id));
    }
    // Without a file of its own, the small one is made.
    let id = maker(&mut host, &[b"asker", b"parents"], LIMIT);
    until_said(&mut host, id, b"parent\n");
    let made = |h: &mut Host, id| h.output(id).map(<[u8]>::to_vec);
    assert_eq!(
        made(&mut host, id).as_deref(),
        Some(&b"program 0\nprogram 0\nparent\n"[..])
    );
    assert!(host.kill(id));
    // The file a child has from its parent counts for its own children.
    let argv: [&[u8]; 5] = [b"asker", b"rounds", b"8", b"1", b"parents"];
    let id = maker(&mut host, &argv, 16 << 20);
    let free = memory::free_bytes();
    until_said(&mut host, id, b"rounds over\n");
    let child = host.tree().children(id).next().expect("a child");
    let cells = rhizo_cap::Limits {
        cells: 2,
        ..host.tree().get(child).expect("a cell").limits()
    };
    host.set_tree_limits(child, cells, rhizo_cap::Actor::Host)
        .expect("children of its own");
    host.grant_kernel(child, rhizo_control::cell::kernel::SPAWN)
        .expect("kernel endpoint");
    until_said(&mut host, child, b"parent\n");
    assert_eq!(
        made(&mut host, child).as_deref(),
        Some(&b"program 12\nprogram 0\nparent\n"[..])
    );
    counted_is_taken(&mut host, free, 16 << 20, "a child of the child");
}

/// A child refused once its program is loaded changes nothing: for want of
/// the kernel's own memory, by the tree, for a handle it is passed and for its
/// channel. The next one, with room, is made.
fn a_child_program_refused_late_changes_nothing() {
    use super::images::{take_reserve, without_free_frames};
    const LIMIT: u64 = 12 << 20;
    let mut host = Host::new();
    let id = maker(&mut host, &[b"asker", b"late"], LIMIT);
    until_said(&mut host, id, b"wrote\n");
    let goes_on = |host: &mut Host| {
        while !host.asleep(id) {
            assert!(host.finished(id).is_none(), "{:?}", ended(host, id));
            host.step();
        }
    };
    goes_on(&mut host);
    let holds = |host: &mut Host| {
        let pot = host.file_pot(id).map_or(0, |p| p.1);
        let counts = host.charged_frames(id).expect("live");
        (counts, pot, memory::RESERVE.promised())
    };
    let was = holds(&mut host);
    assert_eq!(was.1, 0);
    // Three times: the first may grow the kernel's tables.
    let refused = |host: &mut Host, step: &str| {
        let mut free = 0;
        for n in 0..3 {
            assert!(host.wake(id));
            goes_on(host);
            assert_eq!(host.tree().children(id).count(), 0, "{step}");
            assert_eq!(holds(host), was, "{step}");
            let now = memory::free_bytes();
            assert!(n < 2 || now >= free, "{step}: {free} free, then {now}");
            free = now;
        }
    };
    without_free_frames(|| {
        let whole = memory::reserve_left();
        let mut taken = Vec::with_capacity(whole as usize);
        take_reserve(&mut taken, whole / 4);
        refused(&mut host, "without the kernel's memory");
        for frame in taken {
            memory::with_frames(|f| f.free_contiguous(frame, 1));
        }
    });
    let said = host.output(id).map_or(0, <[u8]>::len);
    refused(&mut host, "by the tree");
    refused(&mut host, "for a handle");
    refused(&mut host, "for its channel");
    assert!(host.wake(id));
    goes_on(&mut host);
    let out = "program 122\n".repeat(3) + &"program 13\n".repeat(3) + &"program 17\n".repeat(3);
    let said = &host.output(id).expect("live")[said..];
    assert_eq!(said, (out + "program 0\n").as_bytes());
    let child = host.tree().children(id).next().expect("a child");
    assert!(host.charged_frames(child) >= Some(512), "it holds the file");
}

/// A cell with an 8 MiB memory quota maps one file writable 1024 times and
/// writes every page: its copies of the file's pages count in its quota.
/// At the limit it is refused, by `mmap` or by the end of a cell whose
/// write finds no memory.
fn copies_of_file_pages_count() {
    const QUOTA: u64 = 8 << 20;
    let before = memory_balance();
    let mut host = Host::new();
    let free = memory::free_bytes();
    let hog = spawn(&mut host, "hog", &[b"copies"]);
    let quota = Quota {
        memory: QUOTA,
        ..Quota::NONE
    };
    assert!(host.set_quota(hog, quota));
    let mut took = 0;
    while host.finished(hog).is_none()
        && !host
            .output(hog)
            .is_some_and(|o| o.ends_with(b"exhausted\n"))
    {
        host.step();
        took = took.max(free.saturating_sub(memory::free_bytes()));
    }
    assert!(
        took <= QUOTA + SLACK,
        "the kernel lost {took} bytes to a cell of {QUOTA}"
    );
    let out = match host.finished(hog) {
        Some(f) => Some(f.output.clone()),
        None => host.output(hog).map(<[u8]>::to_vec),
    };
    let maps = out.map_or(0, |o| o.iter().filter(|&&b| b == b'.').count());
    assert!(maps >= 100, "of 128 its quota has room for: {maps}");
    drop(host);
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// A cell with an 8 MiB memory quota holds 6 MiB, writes and unmaps copies
/// of a file's pages 256 times, then takes all the memory it is given: the
/// copies it gave back credit it only for themselves, so it gets no more
/// than its quota.
fn copies_of_file_pages_unmapped_credit_what_they_took() {
    const QUOTA: u64 = 8 << 20;
    let before = memory_balance();
    let mut host = Host::new();
    let free = memory::free_bytes();
    let hog = spawn(&mut host, "hog", &[b"recopies"]);
    let quota = Quota {
        memory: QUOTA,
        ..Quota::NONE
    };
    assert!(host.set_quota(hog, quota));
    exhausted_within(&mut host, hog, free, QUOTA + SLACK);
    drop(host);
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// A cell with a memory quota is refused (`ENOMEM`) once its pages reach
/// it, and keeps running; a cell without one, next to it, still gets the
/// memory it asks for; every frame comes back.
fn memory_quota_refuses_the_cell_not_the_others() {
    // Anonymous memory, then pages of a file past its end (finding S20).
    for args in [&[][..], &[&b"file"[..]]] {
        quota_refuses_the_hog(args);
    }
}

fn quota_refuses_the_hog(args: &[&[u8]]) {
    const QUOTA: u64 = 8 << 20;
    let before = memory_balance();
    let mut host = Host::new();
    let hog = spawn(&mut host, "hog", args);
    let quota = Quota {
        memory: QUOTA,
        ..Quota::NONE
    };
    assert!(host.set_quota(hog, quota));
    while host.output(hog) != Some(b"exhausted\n") {
        host.step();
    }
    let charged = host.charged_frames(hog).expect("still live") * FRAME_SIZE;
    // `mmap` takes 1 MiB at a time, then `brk` 64 KiB: it stops within one
    // brk step of the quota.
    assert!(
        charged <= QUOTA && charged > QUOTA - (128 << 10),
        "{charged}"
    );
    let other = spawn(&mut host, "ballast", &[b"all", b"16"]);
    host.run(|_| false);
    assert_eq!(ended(&host, hog), (Ending::Exit(0), "exhausted\n".into()));
    assert_eq!(
        ended(&host, other),
        (Ending::Exit(0), "filled\nchecked\n".into())
    );
    drop(host);
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// A cell with a memory limit that unmaps memory still in its snapshot gives
/// up what the limit counted for it, and no more; the time of a one-page
/// call is printed (design D5 of `bound-long-calls`).
fn pages_given_up_in_the_snapshot_stop_counting() {
    const MIB: u64 = 1 << 20;
    const PAGES: u64 = MIB / FRAME_SIZE;
    let before = memory_balance();
    for size in [4, 32] {
        let mut host = Host::new();
        host.look_every(Some(1_000_000));
        let arg = alloc::format!("{size}");
        let id = spawn(&mut host, "longcall", &[b"pending", arg.as_bytes()]);
        let quota = Quota {
            memory: 64 * MIB,
            ..Quota::NONE
        };
        assert!(host.set_quota(id, quota));
        host.run_to_pause(id, b"mapped", Pause::Waits)
            .unwrap_or_else(|why| panic!("{why}"));
        let all = host.counted_frames(id).expect("live");
        assert!(all > size * PAGES, "{all}");
        let snapshot = host.suspend(id).expect("live");
        let id = host
            .resume(snapshot, Resume::Lazy, true, false)
            .expect("resumed");
        assert!(host.pending_pages(id).expect("live") as u64 > size * PAGES);
        let counted = host.counted_frames(id).expect("live");
        assert!(counted.abs_diff(all) <= 16, "{counted} of {all}");
        host.run(|h| h.output(id).is_some_and(|o| o.ends_with(b"unmapped\n")));
        let gone = counted - host.counted_frames(id).expect("live");
        let small = (size - 2) * PAGES;
        // Their page tables too; what the cell touched since came back.
        assert!(
            gone >= small && gone <= small + size / 2 + 4,
            "{gone} for {small}"
        );
        let text = alloc::string::String::from_utf8_lossy(host.output(id).expect("live"))
            .replace('\n', " ");
        arch::console::BootConsole
            .write_bytes(alloc::format!("{size} MiB pending, one page: {text}\n").as_bytes());
        assert!(host.kill(id));
    }
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// A cell past its CPU time quota is ended (`OutOfCpu`) at the end of the
/// slice that used it up, whether one thread or several used it; the cell
/// next to it runs to its end.
fn cpu_quota_ends_the_cell() {
    let mut host = Host::new();
    let quota = Quota {
        cpu_ns: 30_000_000,
        ..Quota::NONE
    };
    // One spinning thread, and four (on several CPUs at once with SMP: the
    // time of every CPU counts).
    let spin = spawn(&mut host, "spin", &[]);
    let threads = spawn(&mut host, "threads", &[b"spin", b"4"]);
    for id in [spin, threads] {
        assert!(host.set_quota(id, quota));
    }
    let chatter = spawn(&mut host, "chatter", &[b"c"]);
    host.run(|_| false);
    for id in [spin, threads] {
        let (ending, out) = ended(&host, id);
        assert_eq!(ending, Ending::OutOfCpu);
        assert!(out.ends_with("killed: CPU time quota used up\n"), "{out}");
    }
    assert_eq!(ended(&host, chatter), (Ending::Exit(0), "c\nc\nc\n".into()));
}

/// The CPU time a cell used is not counted to its copies, by a fork or from
/// a template, and stays counted to it.
fn a_copy_starts_with_no_cpu_time_used() {
    let mut host = Host::new();
    let cell = spawn(&mut host, "spin", &[]);
    let quota = Quota {
        cpu_ns: 60_000_000_000,
        ..Quota::NONE
    };
    assert!(host.set_quota(cell, quota));
    host.run_until(crate::cell::now_ns() + 50_000_000, |_| false);
    let copy = host.fork(cell, 1).expect("fork")[0];
    assert_eq!(host.cpu_ns(copy), Some(0));
    assert!(host.cpu_ns(cell) > Some(0));
    assert!(host.freeze(cell));
    let copy = host.spawn_from_template(cell, true, false).expect("copy");
    assert_eq!(host.cpu_ns(copy), Some(0));
}

/// Quotas on descriptors and sockets: `getrlimit` reports them, sockets
/// stop at `ENFILE` and descriptors at `EMFILE`; a fork, a copy of a
/// template and a resumed snapshot of the cell keep them.
fn file_and_socket_quotas_travel_with_the_cell() {
    fn ready(host: &mut Host) -> u32 {
        let id = spawn(host, "limits", &[]);
        let quota = Quota {
            files: 16,
            sockets: 3,
            ..Quota::NONE
        };
        assert!(host.set_quota(id, quota));
        while host.output(id) != Some(b"ready\n") {
            host.step();
        }
        id
    }
    let mut host = Host::new();
    let mut ids = alloc::vec![ready(&mut host)];
    ids.extend(host.fork(ids[0], 1).expect("fork"));
    let template = ready(&mut host);
    assert!(host.freeze(template));
    ids.push(
        host.spawn_from_template(template, true, false)
            .expect("copy"),
    );
    let suspended = ready(&mut host);
    let bytes = host
        .suspend(suspended)
        .expect("suspend")
        .export(&DirectMap, crate::arch::mem::crc32c);
    let snapshot =
        Snapshot::from_bytes(bytes, arch::user::MACHINE, crate::arch::mem::crc32c).expect("valid");
    ids.push(
        host.resume(snapshot, Resume::Lazy, true, false)
            .expect("resume"),
    );
    host.run(|_| false);
    for id in ids {
        let (ending, out) = ended(&host, id);
        assert_eq!(ending, Ending::Exit(0), "{out}");
        assert!(
            out.ends_with("nofile 16 sockets 3 errno 23 files 13 errno 24\n"),
            "{out}"
        );
    }
}

/// Finding S21: without a quota from the host, a cell and its fork stop at
/// the default socket quota (256, `ENFILE`), far below the kernel's 4096;
/// descriptors are not limited beyond the kernel's own.
fn a_cell_holds_a_bounded_share_of_sockets() {
    let mut host = Host::new();
    let id = spawn(&mut host, "limits", &[]);
    while host.output(id) != Some(b"ready\n") {
        host.step();
    }
    let mut ids = alloc::vec![id];
    ids.extend(host.fork(id, 1).expect("fork"));
    host.run(|_| false);
    for id in ids {
        let (ending, out) = ended(&host, id);
        assert_eq!(ending, Ending::Exit(0), "{out}");
        assert!(
            out.ends_with("nofile 1024 sockets 256 errno 23 files 1021 errno 24\n"),
            "{out}"
        );
    }
}

/// A cell with an 8 MiB memory quota writes one byte at the end of file
/// after file of 256 MiB, each a hole but for its last block: the lists of
/// the holes count in its quota.
fn file_holes_count() {
    const QUOTA: u64 = 8 << 20;
    let before = memory_balance();
    let mut host = Host::new();
    let free = memory::free_bytes();
    let hog = spawn(&mut host, "hog", &[b"holes"]);
    let quota = Quota {
        memory: QUOTA,
        ..Quota::NONE
    };
    assert!(host.set_quota(hog, quota));
    exhausted_within(&mut host, hog, free, QUOTA + SLACK);
    drop(host);
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// A cell with a memory limit makes names until refused, gives a few back,
/// and binds sockets to names that it removes: it may make as many names as
/// it gave back.
fn names_of_sockets_count() {
    let run = || {
        let mut host = Host::new();
        let id = spawn(&mut host, "namer", &[b"sockets"]);
        let quota = Quota {
            memory: 2 << 20,
            ..Quota::NONE
        };
        assert!(host.set_quota(id, quota));
        host.run(|_| false);
        let done = (Ending::Exit(0), "as many names\n".into());
        assert_eq!(ended(&host, id), done);
    };
    run(); // the first sockets make tables the kernel keeps
    let before = memory_balance();
    run();
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// Cells without a memory limit leave memory free, as `rhizo up` has them,
/// until this is dropped (change `finite-default-limits`).
struct LeaveFree;

impl LeaveFree {
    fn on() -> Self {
        memory::leave_free(true);
        Self
    }
}

impl Drop for LeaveFree {
    fn drop(&mut self) {
        memory::leave_free(false);
    }
}

/// Bytes free for cells.
fn free_for_cells() -> u64 {
    memory::free_for_cells() * rhizo_mm::FRAME_SIZE
}

/// Spec `cells`, "Idle pages of the kernel": no frame is free but those the
/// kernel's heap keeps idle, and they serve cells before a request is
/// refused, or the kernel's reserve gives it. Asked again and again in vain,
/// the heap is looked through once at most.
fn idle_heap_pages_serve_a_request() {
    const IDLE: u64 = 64;
    let trims = || crate::heap::TRIMS.load(core::sync::atomic::Ordering::Relaxed);
    let reserved = |bytes| {
        let given = memory::set_aside_step(bytes, false);
        memory::release_aside();
        given
    };
    crate::cell::drop_images();
    for beside_a_limit in [false, true] {
        // More than an eighth of what lives, which is when the heap looks.
        let idle = IDLE.max(crate::heap::stats().live as u64 / 16);
        let blocks: Vec<_> = (0..4 * idle)
            .map(|_| alloc::vec![0u8; FRAME_SIZE as usize / 4])
            .collect();
        let full = super::shares::Full::new(true);
        drop(blocks);
        let bytes = idle / 2 * FRAME_SIZE;
        let served = match beside_a_limit {
            false => crate::cell::cells_may_take(bytes),
            true => crate::cell::hold_past_limit(bytes).is_some() && reserved(bytes),
        };
        let before = trims();
        let asked = (0..1_000).any(|_| crate::cell::cells_may_take(4 * idle * FRAME_SIZE));
        let looked = trims() - before;
        full.free();
        assert!(served, "beside a limit: {beside_a_limit}");
        assert!(!asked && looked <= 1, "looked through {looked} times");
    }
}

/// Starts a `hog` with `args` and runs it until it is refused; it keeps
/// what it took.
fn refused_hog(host: &mut Host, args: &[&[u8]]) -> u32 {
    let id = spawn(host, "hog", args);
    while !host.output(id).is_some_and(|o| o.ends_with(b"exhausted\n")) {
        assert!(host.finished(id).is_none(), "{:?}", host.finished(id));
        host.step();
    }
    id
}

/// A new cell runs to its end.
fn a_new_cell_runs(host: &mut Host) {
    let id = spawn(host, "hello", &[]);
    host.run(|h| h.finished(id).is_some());
    assert_eq!(ended(host, id).0, Ending::Exit(0));
}

/// Spec `cell-hierarchy`, "One cell takes all it can": refused at three
/// times what it leaves, not much before, and without the option at the
/// last page.
fn a_cell_without_a_limit_leaves_memory_free() {
    let before = memory_balance();
    for on in [true, false] {
        let rule = on.then(LeaveFree::on);
        crate::cell::drop_images();
        let mut host = Host::new();
        let free = free_for_cells();
        refused_hog(&mut host, &[b"hold"]);
        let left = free_for_cells();
        if on {
            assert!(left >= free / 4 - SLACK, "{left} left of {free}");
            assert!(left <= free / 4 + 4 * SLACK, "{left} left of {free}");
            a_new_cell_runs(&mut host);
        } else {
            assert!(left <= SLACK, "{left} left of {free} without the rule");
        }
        drop(rule);
    }
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// Spec `cell-hierarchy`, "Several do": two leave a sixteenth.
fn cells_without_a_limit_leave_room_together() {
    let _rule = LeaveFree::on();
    let mut host = Host::new();
    let free = free_for_cells();
    for n in 1..=2 {
        refused_hog(&mut host, &[b"hold"]);
        let left = free_for_cells();
        // Each takes three quarters of what it finds.
        assert!(left >= (free >> (2 * n)) - SLACK, "{left} left by {n}");
    }
    a_new_cell_runs(&mut host);
}

/// What the kernel holds for a cell is under the rule as its pages are:
/// a file's data and pipes.
fn kernel_memory_leaves_memory_free() {
    let _rule = LeaveFree::on();
    for args in [&[b"wait".as_slice(), b"write"][..], &[b"pipes"]] {
        let mut host = Host::new();
        let free = free_for_cells();
        let id = spawn(&mut host, "hog", args);
        host.write_file(id, b"/go", b"");
        while !host.output(id).is_some_and(|o| o.ends_with(b"exhausted\n")) {
            assert!(host.finished(id).is_none(), "{:?}", host.finished(id));
            host.step();
        }
        let left = free_for_cells();
        assert!(left >= free / 4 - SLACK, "{left} left of {free}");
        a_new_cell_runs(&mut host);
    }
}

/// A cell with a memory limit is not under the rule: beside a cell at the
/// most it may hold, it takes more than three times what is free, all of it
/// set aside for it.
fn a_limit_is_all_a_cells_own_beside_the_rule() {
    let _rule = LeaveFree::on();
    let mut host = Host::new();
    let quota = Quota {
        memory: free_for_cells() / 2,
        ..Quota::NONE
    };
    let reserved = spawn(&mut host, "hog", &[b"wait", b"hold"]);
    assert!(host.set_quota(reserved, quota));
    refused_hog(&mut host, &[b"hold"]);
    let left = free_for_cells();
    let free = memory::free_bytes();
    assert!(quota.memory > 3 * left);
    assert!(host.write_file(reserved, b"/go", b""));
    while !host
        .output(reserved)
        .is_some_and(|o| o.ends_with(b"exhausted\n"))
    {
        assert!(host.finished(reserved).is_none());
        host.step();
    }
    let took = free - memory::free_bytes();
    assert!(took >= quota.memory - 2 * SLACK, "took {took} of its own");
}

/// The queues of channels grow as messages wait, long after the channels
/// were made, by cells without a limit: they leave a limited cell all it was
/// promised, the kernel its own memory, and room for a new cell. Once those
/// cells ended nobody counts them, and they take no message (`EPIPE`, spec
/// `cell-hierarchy`, "Channels nobody counts any more").
fn channel_queues_leave_a_limits_memory() {
    use crate::tests::handles::{go, handles_in};
    use rhizo_cap::{Actor, Rights};
    let _rule = LeaveFree::on();
    for ended_first in [false, true] {
        let mut host = Host::new();
        let quota = Quota {
            memory: free_for_cells() / 4,
            ..Quota::NONE
        };
        let reserved = spawn(&mut host, "hog", &[b"wait", b"hold"]);
        assert!(host.set_quota(reserved, quota));
        // Each fills queues of 15 MiB, or of both ends of its channels,
        // together more than all that is free.
        let each = if ended_first { 30 << 20 } else { 15 << 20 };
        let fillers: Vec<u32> = (0..free_for_cells() / each + 6)
            .map(|_| match ended_first {
                false => {
                    let id = handles_in(&mut host, &[b"full", b"self", b"60"]);
                    host.grant(Actor::Host, id, id, Rights::MESSAGE, b"self")
                        .expect("a handle on itself");
                    host.run(|h| h.output(id) == Some(b"made 60\n"));
                    id
                }
                true => {
                    let id = handles_in(
                        &mut host,
                        &[b"await", b"chan/carry", b"fills", b"carry", b"60"],
                    );
                    let maker = handles_in(
                        &mut host,
                        &[b"await", b"chan/carry", b"leaves", b"to", b"carry", b"60"],
                    );
                    host.grant(Actor::Host, maker, id, Rights::MESSAGE, b"to")
                        .expect("a handle on the filler");
                    let carry = Rights::SEND | Rights::RECEIVE | Rights::CARRY;
                    host.grant_channel(maker, id, carry, b"carry")
                        .expect("a channel");
                    host.run(|h| h.output(id) == Some(b"made 60\n") && h.finished(maker).is_some());
                    id
                }
            })
            .collect();
        fillers.iter().for_each(|&id| go(&mut host, id));
        host.run(|h| {
            let kept = memory::with_frames(|f| memory::kept_frames(f)).expect("frames");
            let free = memory::free_bytes() / rhizo_mm::FRAME_SIZE;
            assert!(free >= kept, "{free} frames free, {kept} kept");
            let full = |&id| {
                h.output(id).is_none_or(|o| match ended_first {
                    true => o == b"made 60\nfull -32\n",
                    false => o.starts_with(b"made 60\nfull "),
                })
            };
            fillers.iter().all(full)
        });
        for &id in &fillers {
            assert!(host.finished(id).is_none(), "{:?}", ended(&host, id));
        }
        a_new_cell_runs(&mut host);
        let free = memory::free_bytes();
        assert!(host.write_file(reserved, b"/go", b""));
        host.run(|h| {
            h.output(reserved)
                .is_none_or(|o| o.ends_with(b"exhausted\n"))
        });
        let took = free.saturating_sub(memory::free_bytes());
        assert!(took >= quota.memory - 2 * SLACK, "took {took} of its own");
    }
}

/// The kinds of queue `hog late` fills, how many of them, the MiB of a limit
/// that counts them all, and the MiB they take once full.
const QUEUES: [(&[u8], &[u8], u64, u64); 4] = [
    (b"pipes", b"500", 34, 31),
    (b"pairs", b"200", 53, 50),
    (b"tcp", b"200", 53, 50),
    (b"datagrams", b"200", 53, 43),
];

/// A cell with a memory limit of `mib` MiB.
fn limited(host: &mut Host, args: &[&[u8]], mib: u64) -> u32 {
    let id = spawn(host, "hog", args);
    let quota = Quota {
        memory: mib << 20,
        ..Quota::NONE
    };
    assert!(host.set_quota(id, quota), "a limit of {mib} MiB");
    id
}

/// A `hog late` once it made its queues and another cell took all it could,
/// and a cell promised [`PROMISED`] MiB that waits for them.
fn late(host: &mut Host, kind: &[u8], n: &[u8], mib: Option<u64>) -> (u32, u32) {
    let promised = limited(host, &[b"wait", b"hold"], PROMISED);
    let args = [b"late", kind, n];
    let id = match mib {
        Some(mib) => limited(host, &args, mib),
        None => spawn(host, "hog", &args),
    };
    assert!(host.set_egress(id, rhizo_cap::Egress::Full));
    host.run(|h| h.output(id).is_none_or(|o| o.starts_with(b"made")));
    assert!(host.finished(id).is_none(), "{:?}", ended(host, id));
    if mib.is_none() {
        // Nobody writes it a file once the memory is taken.
        assert!(host.write_file(id, b"/end", b""));
    }
    refused_hog(host, &[b"hold"]);
    (id, promised)
}

const PROMISED: u64 = 16;

/// Runs `host` until `stop`: the kernel's own reserve stays, and what was
/// promised to a cell that has not taken it, and nothing is refused that was
/// counted.
fn run_short(host: &mut Host, mut stop: impl FnMut(&mut Host) -> bool) {
    let broken = memory::BROKEN.load(Ordering::Relaxed);
    host.run(|h| {
        let free = memory::free_bytes();
        // The kernel's records are its own.
        let needs = (8 << 20) + (PROMISED << 20) - SLACK;
        assert!(free >= needs, "{free} bytes free, {needs} kept");
        stop(h)
    });
    assert_eq!(memory::BROKEN.load(Ordering::Relaxed), broken);
}

/// `promised` takes what it was promised, and gives it back. Not told by
/// what it prints, which nobody keeps with so little memory.
fn takes_its_own(host: &mut Host, promised: u32) {
    let free = memory::free_bytes();
    assert!(host.write_file(promised, b"/go", b""));
    let most = (PROMISED << 20) - 2 * SLACK;
    host.run(|h| {
        assert!(h.finished(promised).is_none(), "{:?}", ended(h, promised));
        free.saturating_sub(memory::free_bytes()) >= most
    });
    assert!(host.kill(promised));
}

/// Fills the queues of a cell with a limit, which take `takes` MiB, and ends
/// it.
fn fill_counted(kind: &[u8], n: &[u8], mib: u64, takes: u64) {
    let mut host = Host::new();
    let (id, promised) = late(&mut host, kind, n, Some(mib));
    let free = memory::free_bytes();
    assert!(host.write_file(id, b"/go", b""));
    run_short(&mut host, |h| {
        h.finished(id).is_some() || free - memory::free_bytes() >= takes << 20
    });
    takes_its_own(&mut host, promised);
    assert!(host.write_file(id, b"/end", b""));
    host.run(|h| h.finished(id).is_some());
    assert_eq!(ended(&host, id).0, Ending::Exit(0), "none refused");
    a_new_cell_runs(&mut host);
}

/// Pipes and sockets count against a limit as they are made and take memory
/// as they fill: what they counted is there for them although other cells
/// took all they could meanwhile, and nobody else pays for it (spec
/// `isolation`, "Queues find the room they count").
fn queues_find_the_room_they_count() {
    let held = || {
        let balance = memory_balance();
        let aside = &memory::RESERVE;
        (balance, aside.frames(), aside.promised())
    };
    // What the kernel makes on first use stays: a second round adds nothing.
    let rounds = [(); 2].map(|()| {
        for (kind, n, mib, takes) in QUEUES {
            fill_counted(kind, n, mib, takes);
        }
        held()
    });
    assert_eq!(rounds[1], rounds[0], "all of it back");
}

/// Every page cells may take, for the caller to free, with nothing left that
/// the kernel keeps loaded and could drop.
fn take_all() -> Vec<u64> {
    crate::cell::drop_images();
    let mut taken = Vec::with_capacity((free_for_cells() / rhizo_mm::FRAME_SIZE) as usize);
    crate::heap::trim();
    while let Some(phys) = memory::alloc_for_cell(1) {
        taken.push(phys);
    }
    taken
}

/// What a suspended cell's limit sets aside is there for its first page too:
/// it resumes, and takes all it was promised, though other cells took all they
/// could and the queues of one filled, which are both taken and set aside
/// (spec `isolation`, "Queues find the room they count").
fn a_suspended_cell_comes_back_beside_a_full_machine() {
    let mut host = Host::new();
    let (id, promised) = late(&mut host, b"pairs", b"200", Some(53));
    let free = memory::free_bytes();
    assert!(host.write_file(id, b"/go", b""));
    run_short(&mut host, |_| free - memory::free_bytes() >= 50 << 20);
    let snapshot = host.suspend(promised).expect("suspended");
    let taken = take_all();
    let back = host.resume(snapshot, Resume::Lazy, true, false);
    let back = back.unwrap_or_else(|_| panic!("refused what is set aside for it"));
    takes_its_own(&mut host, back);
    memory::with_frames(|f| taken.iter().for_each(|&p| f.free(p)));
    assert!(host.kill(id));
}

/// The pipe of a cell's standard input counts in its limit as its others, so
/// the host writes to it, and the cell reads and answers, though other cells
/// took all they could.
fn a_cell_is_written_to_beside_a_full_machine() {
    use crate::tests::handles::handles_in;
    let mut host = Host::new();
    let id = handles_in(&mut host, &[b"full", b"self", b"0"]);
    let quota = Quota {
        memory: PROMISED << 20,
        ..Quota::NONE
    };
    assert!(host.set_quota(id, quota));
    host.run(|h| h.output(id) == Some(b"made 0\n"));
    let taken = take_all();
    assert_eq!(host.input(id, Some(&[b'x'; 40 << 10])), Some(Ok(())));
    host.run(|h| h.output(id).is_none_or(|o| o.ends_with(b"full 0\n")));
    memory::with_frames(|f| taken.iter().for_each(|&p| f.free(p)));
    assert!(host.finished(id).is_none(), "{:?}", ended(&host, id));
    assert_eq!(host.output(id), Some(&b"made 0\nfull 0\n"[..]));
    assert!(host.kill(id));
}

/// The same queues of a cell without a limit are refused once the rest is
/// promised or the kernel's (spec `isolation`, "Queues without a limit ask").
fn queues_without_a_limit_leave_the_rest() {
    let _rule = LeaveFree::on(); // or the cell has no page for itself
    for (kind, n, ..) in QUEUES {
        let mut host = Host::new();
        let (id, promised) = late(&mut host, kind, n, None);
        assert!(host.write_file(id, b"/go", b""));
        run_short(&mut host, |h| h.finished(id).is_some());
        // `ENOBUFS`; `ENOMEM` for a pipe's buffer.
        let ending = ended(&host, id).0;
        let pipe = kind == b"pipes" && ending == Ending::Exit(12);
        assert!(pipe || ending == Ending::Exit(105), "{ending:?}");
        takes_its_own(&mut host, promised);
        a_new_cell_runs(&mut host);
    }
}

/// What a cell with a limit sends to connections it never accepts, and
/// closes, is counted by nobody, so it asks as a cell without one (spec
/// `isolation`, "Queues nobody counts ask").
fn queues_nobody_counts_leave_the_rest() {
    let mut host = Host::new();
    let (id, promised) = late(&mut host, b"left", b"100", Some(8));
    let made = host.charged_heap(id);
    assert!(host.write_file(id, b"/go", b""));
    // It closes a socket once done.
    let half = rhizo_net::SOCKET_BYTES / 2;
    run_short(&mut host, |h| h.charged_heap(id) < made.map(|m| m - half));
    takes_its_own(&mut host, promised);
    assert!(host.write_file(id, b"/end", b""));
    host.run(|h| h.finished(id).is_some());
    assert_eq!(ended(&host, id).0, Ending::Exit(105), "ENOBUFS");
    a_new_cell_runs(&mut host);
}

/// Bytes from outside for a cell with a limit that accepts no connection are
/// held by what it counts for the kernel's ends. Once the host resets them
/// that is its own again, and the bytes are gone though the connections
/// still wait to be accepted (spec `isolation`, "Connections from outside,
/// reset").
fn reset_connections_give_their_memory_back() {
    const CONNECTIONS: u32 = 16;
    let (mut host, mut inbound) = (Host::new(), Inbound::new());
    let promised = limited(&mut host, &[b"wait", b"hold"], PROMISED);
    let id = limited(&mut host, &[b"late", b"left", b"0"], 16);
    host.run(|h| h.output(id).is_none_or(|o| o.starts_with(b"made")));
    let sockets = crate::cell::open_sockets();
    let piece = |end, data| Piece {
        taken: 0,
        end,
        data,
    };
    for number in 0..CONNECTIONS {
        assert_eq!(inbound.connect(&mut host, number, id, 7000), Ok(()));
        for _ in 0..rhizo_net::STREAM_BUF / MAX_PIECE {
            let full = piece(End::Open, alloc::vec![1; MAX_PIECE]);
            assert!(!inbound.receive(&mut host, number, &full));
        }
    }
    refused_hog(&mut host, &[b"hold"]);
    let free = memory::free_bytes();
    for number in 0..CONNECTIONS {
        let reset = piece(End::Reset, Vec::new());
        assert!(!inbound.receive(&mut host, number, &reset));
    }
    let held = u64::from(CONNECTIONS) * rhizo_net::STREAM_BUF as u64;
    assert!(memory::free_bytes() >= free + held - SLACK, "given back");
    let waiting = crate::cell::open_sockets() - sockets;
    assert_eq!(waiting, CONNECTIONS as usize, "nobody accepted them");
    takes_its_own(&mut host, promised);
    assert!(host.kill(id));
}

/// Connections on the network card take their buffers from what their sockets
/// counted, and give them back in time once their cell ends.
fn card_sockets_find_the_room_they_count() {
    fill_counted(b"cards", b"64", 24, 8);
    settle_wire();
}

/// Spec `cell-hierarchy`, "Back with more than the rule allows": a cell
/// that wrote 85 % of the memory without the rule is suspended and resumed
/// under it, forked, and reads back every page, as its copy does; it is
/// refused more.
fn a_cell_comes_back_with_more_than_the_rule_allows() {
    let before = memory_balance();
    for mode in [Resume::Eager, Resume::Lazy] {
        let mut host = Host::new();
        let mib = alloc::format!("{}", (free_for_cells() * 85 / 100) >> 20);
        let id = spawn(&mut host, "ballast", &[b"all", mib.as_bytes(), b"more"]);
        while host.output(id) != Some(b"filled\n") {
            assert!(host.finished(id).is_none(), "{:?}", host.finished(id));
            host.step();
        }
        let _rule = LeaveFree::on();
        assert!(!memory::cell_may_hold(0, 3 * memory::free_for_cells() + 4));
        let snapshot = host.suspend(id).expect("suspended");
        let id = host.resume(snapshot, mode, true, true).expect("resumed");
        let copy = host.fork(id, 1).expect("forked")[0];
        host.run(|_| false);
        let (ending, out) = ended(&host, id);
        assert_eq!(ending, Ending::Exit(0), "{out}");
        assert!(out.ends_with("checked\nrefused\n"), "{out}");
        let (ending, out) = ended(&host, copy);
        assert_eq!(ending, Ending::Exit(0), "{out}");
        assert!(out.contains("checked\n"), "{out}");
    }
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// The MiB that `of` thousandths of `free` MiB are at least, an even number,
/// as cells copy memory they share in pages of 2 MiB.
fn even_mib(free: u64, of: u64) -> alloc::string::String {
    alloc::format!("{}", (free * of).div_ceil(1000).next_multiple_of(2))
}

/// Spec `cell-hierarchy`, "Copies write what they share": two holders of
/// half the memory each write 22.5 % of it that they share with a third.
/// That would leave 5 % at most (sizes are rounded up) with none of them
/// refused; the second is refused when it copied three times what is left,
/// long before its 22.5 %, so a cell of 10 % still runs.
/// The two are a cell and its copy, or two cells of a template.
fn copies_that_write_what_they_share_leave_memory_free() {
    let before = memory_balance();
    for template in [false, true] {
        let mut host = Host::new();
        let free = free_for_cells() >> 20;
        let [all, some, new] = [490, 225, 100].map(|of| even_mib(free, of));
        let args: [&[u8]; 3] = [b"shares", all.as_bytes(), some.as_bytes()];
        let source = spawn(&mut host, "hog", &args);
        host.run(|h| h.output(source) == Some(b"filled\n"));
        let copies = if template {
            assert!(host.freeze(source));
            [(); 2].map(|()| host.spawn_from_template(source, true, true).expect("made"))
        } else {
            [source, host.fork(source, 2).expect("forked")[0]]
        };
        let _rule = LeaveFree::on();
        for (n, id) in copies.into_iter().enumerate() {
            assert!(host.write_file(id, b"/go", b""));
            host.run(|h| {
                h.finished(id).is_some()
                    || h.output(id).is_some_and(|o| o.ends_with(b"exhausted\n"))
            });
            let left = free_for_cells() >> 20;
            let ended = host.finished(id).is_some();
            assert_eq!(
                ended,
                n == 1,
                "holder {n} of {free} MiB, {left} left, {some} to copy"
            );
        }
        let new = spawn(&mut host, "ballast", &[b"all", new.as_bytes()]);
        host.run(|h| h.finished(new).is_some());
        assert_eq!(ended(&host, new).0, Ending::Exit(0));
    }
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// Hostile (spec `cell-hierarchy`, "Giving back what others hold"): a copy
/// of a cell of half the memory, or a cell of a template of as much, takes
/// memory until refused, gives back as much of what it shares, in pages or
/// in a file, which frees nothing, and starts again; or writes the shared
/// file anew. A sixteenth is left, as with any other cell.
fn giving_back_what_others_hold_gives_nothing() {
    let before = memory_balance();
    let _rule = LeaveFree::on();
    for (what, template) in [
        (&b"pages"[..], false),
        (b"pages", true),
        (b"blocks", false),
        (b"writes", false),
    ] {
        let mut host = Host::new();
        let free = free_for_cells();
        let all = even_mib(free >> 20, 500);
        let source = spawn(&mut host, "hog", &[b"trades", what, all.as_bytes()]);
        host.run(|h| h.output(source) == Some(b"filled\n"));
        let copy = if template {
            assert!(host.freeze(source));
            host.spawn_from_template(source, true, true).expect("made")
        } else {
            host.fork(source, 1).expect("forked")[0]
        };
        assert!(host.write_file(copy, b"/go", b""));
        host.run(|h| {
            h.finished(copy).is_some()
                || h.output(copy).is_some_and(|o| o.ends_with(b"exhausted\n"))
        });
        assert!(host.finished(copy).is_none(), "{:?}", host.finished(copy));
        let left = free_for_cells();
        assert!(left >= free / 16, "{left} of {free} left");
    }
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// Spec `cell-hierarchy`, "A big cell is forked": of a cell of nearly three
/// quarters of the memory and its three copies, each writes 2 MiB of what
/// they share, and all go on.
fn a_big_cell_and_its_copies_go_on() {
    let _rule = LeaveFree::on();
    let mut host = Host::new();
    let all = even_mib(free_for_cells() >> 20, 720);
    let id = spawn(&mut host, "hog", &[b"shares", all.as_bytes(), b"2"]);
    host.run(|h| h.output(id) == Some(b"filled\n"));
    let mut cells = host.fork(id, 3).expect("forked");
    cells.push(id);
    for &id in &cells {
        assert!(host.write_file(id, b"/go", b""));
    }
    host.run(|h| {
        cells.iter().all(|&id| {
            h.finished(id).is_some() || h.output(id).is_some_and(|o| o.ends_with(b"exhausted\n"))
        })
    });
    for id in cells {
        assert!(host.finished(id).is_none(), "{:?}", host.finished(id));
    }
}

/// Hostile (spec `cell-hierarchy`, "Asking for copies clears nothing"): a
/// cell that shares half the memory writes 42 % of it, asking for a fork of
/// itself at each MiB. The forks are refused and what it copied still
/// counts: it is refused as one that asks for none.
fn refused_forks_do_not_clear_what_a_cell_copied() {
    let _rule = LeaveFree::on();
    let mut host = Host::new();
    let free = free_for_cells() >> 20;
    let [all, some] = [490, 420].map(|of| even_mib(free, of));
    let args: [&[u8]; 3] = [b"copies", all.as_bytes(), some.as_bytes()];
    let id = spawn(&mut host, "asker", &args);
    host.grant_kernel(id, rhizo_control::cell::kernel::ALL)
        .expect("kernel endpoint");
    host.run(|h| h.output(id) == Some(b"filled\n"));
    let copy = host.fork(id, 1).expect("forked")[0];
    assert!(host.write_file(id, b"/go", b""));
    host.run(|h| h.finished(id).is_some() || h.output(id).is_some_and(|o| o.ends_with(b"wrote\n")));
    assert_eq!(ended(&host, id).0, Ending::Fault);
    assert!(host.finished(copy).is_none(), "it copied little");
}

/// The host learns whether a cell ended at a page the rule refused it, or
/// one there was no memory for, and what it copied (design D6 of
/// `finite-default-limits`): the copy of a cell of 60 % of the memory writes
/// all of it. A cell that ends at an address it does not have ended for
/// neither, however little is left.
/// One whose stack grows past its own limit ended for that.
fn an_end_for_want_of_memory_says_who_refused() {
    use memory::Refused;
    for by in [Refused::Rule, Refused::Full] {
        let _rule = (by == Refused::Rule).then(LeaveFree::on);
        let mut host = Host::new();
        let free = free_for_cells() >> 20;
        let all = even_mib(free, 600);
        let args: [&[u8]; 3] = [b"shares", all.as_bytes(), all.as_bytes()];
        let id = spawn(&mut host, "hog", &args);
        host.run(|h| h.output(id) == Some(b"filled\n"));
        // It never runs again: awake while its copy holds all the memory, it
        // could be the one that gets no page.
        assert!(host.freeze(id));
        let copy = host.spawn_from_template(id, true, true).expect("copied");
        assert!(host.write_file(copy, b"/go", b""));
        host.run(|h| h.finished(copy).is_some());
        assert_eq!(ended(&host, copy).0, Ending::Fault);
        let short = host.finished(copy).and_then(|f| f.short);
        let short = short.expect("why it got no page");
        assert_eq!(short.by, by, "{short:?}");
        let copied = u64::from(short.copied);
        // Of the 40 % left, about three quarters by the rule.
        let least = if by == Refused::Rule { 250 } else { 300 };
        assert!(copied * 1000 >= free * least, "{copied} MiB of {free}");
        let left = free - all.parse::<u64>().expect("MiB");
        assert!(copied <= left, "{copied} MiB of {left}");
        let wild = spawn(&mut host, "fault_null", &[]);
        host.run(|h| h.finished(wild).is_some());
        assert_eq!(ended(&host, wild).0, Ending::Fault);
        assert!(host.finished(wild).is_some_and(|f| f.short.is_none()));
    }
    // At its own limit, once its stack grows past it.
    let mut host = Host::new();
    let id = spawn(&mut host, "deep", &[]);
    host.run_to_pause(id, b"deep", Pause::Waits)
        .unwrap_or_else(|why| panic!("{why}"));
    let memory = host.charged_frames(id).expect("live") * FRAME_SIZE;
    let quota = Quota {
        memory: memory.next_multiple_of(1 << 18),
        ..Quota::NONE
    };
    assert!(host.set_quota(id, quota));
    host.run(|h| h.finished(id).is_some());
    assert_eq!(ended(&host, id).0, Ending::Fault);
    let short = host.finished(id).and_then(|f| f.short);
    assert_eq!(short.map(|s| s.by), Some(Refused::Limit));
}

/// A cell the host forks 400 times, each copy killed, writes its stack after
/// each fork with half a MiB left: each fork starts its count anew, so it
/// goes on.
fn a_cell_forked_often_goes_on() {
    let _rule = LeaveFree::on();
    let mut host = Host::new();
    let id = spawn(&mut host, "hog", &[b"wait"]); // looks for a file each ms
    let some_looks = |host: &mut Host| {
        let until = crate::cell::now_ns() + 3_000_000;
        host.run(|h| crate::cell::now_ns() > until || h.finished(id).is_some());
    };
    some_looks(&mut host);
    let aside = memory::free_for_cells() - 128;
    memory::RESERVE.hold(aside);
    let ended = (0..400).find(|_| {
        let copy = host.fork(id, 1).expect("forked")[0];
        some_looks(&mut host);
        host.kill(copy);
        host.finished(id).is_some()
    });
    memory::RESERVE.release(aside);
    assert_eq!(ended, None, "the fork after which it was ended");
}

/// A cell with 4 MiB left writes and unmaps 16 MiB of private mappings of
/// a file, 64 KiB at a time: what it gave back does not count as copied.
fn copies_given_back_do_not_count() {
    let _rule = LeaveFree::on();
    let mut host = Host::new();
    let aside = memory::free_for_cells() - (10 << 20) / rhizo_mm::FRAME_SIZE;
    memory::RESERVE.hold(aside);
    let id = spawn(&mut host, "hog", &[b"recopies"]); // takes 6 MiB first
    host.run(|h| {
        h.finished(id).is_some() || h.output(id).is_some_and(|o| o.ends_with(b"exhausted\n"))
    });
    memory::RESERVE.release(aside);
    assert!(host.finished(id).is_none(), "{:?}", host.finished(id));
}

/// However much is free, what reserved domains set aside while the kernel
/// runs is kept from the next page and the next question: the last frame
/// left, the parking watermark and the rule each hold to the frame.
fn memory_set_aside_counts_at_once() {
    // With all but `left` frames for cells set aside: whether a cell that
    // then holds `holds` gets a page, and whether little is left after it.
    let page = |left: u64, holds: u64| {
        let aside = memory::free_for_cells() - left;
        memory::RESERVE.hold(aside);
        let low = memory::LOW.swap(false, Ordering::Relaxed);
        let room = memory::cell_may_hold(rhizo_mm::FRAME_SIZE, holds);
        assert!(!memory::LOW.load(Ordering::Relaxed), "asking parks nobody");
        let copy = memory::set_aside(rhizo_mm::FRAME_SIZE, 0, 0, holds);
        memory::release_aside();
        let frame = memory::alloc_unlimited(1, holds);
        let noted = memory::LOW.swap(low, Ordering::Relaxed);
        memory::RESERVE.release(aside);
        if let Some(f) = frame {
            memory::with_frames(|a| a.free(f));
        }
        assert_eq!(room, frame.is_some(), "asked and taken alike");
        assert_eq!(room, copy, "and set aside for a copy");
        (frame.is_some(), noted)
    };
    crate::balloon::paused(|| {
        for on in [false, true] {
            let _rule = on.then(LeaveFree::on);
            assert_eq!(page(1, 0), (true, true), "the last frame");
            assert_eq!(page(0, 0), (false, true), "what is set aside");
            assert_eq!(page(memory::WATERMARK, 0), (true, true));
            assert_eq!(page(memory::WATERMARK + 1, 0), (true, false));
            // A quarter of what cells share left, and one frame less.
            let quarter = memory::shared_frames().div_ceil(4);
            assert_eq!(page(quarter + 1, u64::MAX), (true, false));
            let most = 3 * (quarter - 1);
            assert_eq!(page(quarter, most), (true, false));
            assert_eq!(page(quarter, most + 1), (!on, false), "the rule");
        }
    });
}

/// Blocks out with the balloon device are coming back: a cell that may hold
/// its frames once they are back is not refused a page, nor kernel memory,
/// while they are out. With one CPU nobody else sees a report.
fn the_rule_waits_for_a_report() {
    if crate::smp::count() > 1 {
        // No report of the kernel's own takes the blocks before the hold.
        crate::balloon::paused(waits_for_a_report);
    }
}

/// [`the_rule_waits_for_a_report`], with several CPUs.
fn waits_for_a_report() {
    use core::sync::atomic::{AtomicU64, Ordering};
    use rhizo_mm::cow::Frames;
    use rhizo_mm::paging::PageSize;
    static HELD: AtomicU64 = AtomicU64::new(0);
    fn hold(_: u64) -> u64 {
        crate::balloon::hold_as_reported(1, crate::balloon::hold_a_while, |n| {
            HELD.store(n, Ordering::Release)
        });
        0
    }
    let fill = |host: &mut Host, bytes: u64| {
        let mib = alloc::format!("{}", bytes >> 20);
        let id = spawn(host, "ballast", &[b"all", mib.as_bytes(), b"hold"]);
        host.run(|h| h.output(id) == Some(b"filled\n"));
        id
    };
    for page in [true, false] {
        // Whole blocks to hold, taken while there are some: once memory is
        // filled, what is left is in pieces, which no report takes. Filled
        // to 90 %, so that with the blocks out less than a quarter is left,
        // above which the rule is not asked. Each round fills anew: blocks
        // held once are not held again.
        let mut host = Host::new();
        let free = free_for_cells();
        let blocks = fill(&mut host, 8 << 20);
        fill(&mut host, free_for_cells() - free / 10);
        let _rule = LeaveFree::on();
        assert!(host.kill(blocks));
        let whole = memory::with_frames(|f| f.free_blocks().reportable);
        assert!(whole > Some(0), "free blocks to hold");
        let free = memory::free_for_cells();
        let holds = 3 * free - 64;
        HELD.store(u64::MAX, Ordering::Relaxed);
        crate::smp::post(1, hold, 0);
        while HELD.load(Ordering::Acquire) == u64::MAX {
            core::hint::spin_loop();
        }
        let left = memory::free_for_cells();
        let refused = !memory::cell_may_hold(0, holds);
        let frame = match page {
            true => crate::cell::KernelFrames.alloc_unlimited(PageSize::Small, holds),
            false => None,
        };
        let room = page || crate::cell::cell_may_hold(0, holds);
        crate::smp::join(1);
        if let Some(f) = frame {
            crate::cell::KernelFrames.free(f, PageSize::Small);
        }
        let quarter = memory::shared_frames().div_ceil(4);
        let out = HELD.load(Ordering::Relaxed);
        let of = alloc::format!(
            "page {page}: {free} frames free, {out} then out, {left} left, \
             a quarter is {quarter}, {holds} held"
        );
        assert!(out > 64, "blocks were out ({of})");
        assert!(left < quarter, "the rule is asked ({of})");
        assert!(refused, "short while they are out ({of})");
        assert!(room, "kernel memory once they are back ({of})");
        assert_eq!(frame.is_some(), page, "a page once they are back ({of})");
    }
}

/// What is set aside for cells is free, whatever they did so far. Both are
/// read at once: a cell on another CPU takes a frame of either with the other.
fn aside_is_free() {
    let both = memory::with_frames(|f| (memory::RESERVE.promised(), f.free_frames() as u64));
    let (aside, free) = both.expect("frames");
    assert!(aside <= free, "{aside} frames of {free}");
}

/// Runs `host` until cell `id` printed `line` last.
fn until_said(host: &mut Host, id: u32, line: &[u8]) {
    host.run(|h| {
        aside_is_free();
        h.finished(id).is_some() || h.output(id).is_some_and(|o| o.ends_with(line))
    });
    assert!(host.finished(id).is_none(), "{:?}", ended(host, id));
}

/// A reserved root of `mib` MiB that waits, takes all of them as it is told
/// to.
fn takes(host: &mut Host, promised: u32, mib: u64) {
    assert!(host.write_file(promised, b"/go", b""));
    until_said(host, promised, b"exhausted\n");
    let takes = host.charged_frames(promised).expect("live") * FRAME_SIZE;
    assert!(takes >= (mib << 20) - SLACK, "{takes} bytes");
}

/// Spec `isolation`, "A page a copy still holds": beside a cell that took all
/// it could, a root unmaps what its fork still holds; both then take all they
/// may, and another root still takes all of its limit.
fn memory_a_copy_still_holds_is_not_set_aside() {
    let mut host = Host::new();
    let promised = limited(&mut host, &[b"wait", b"hold"], 32);
    let root = limited(&mut host, &[b"inherits", b"24", b"1"], 32);
    until_said(&mut host, root, b"filled\n");
    let copy = host.fork(root, 1).expect("a copy")[0];
    refused_hog(&mut host, &[b"hold"]);
    let broken = memory::BROKEN.load(Ordering::Relaxed);
    assert!(host.write_file(root, b"/0", b""));
    until_said(&mut host, root, b"dropped\n");
    for id in [root, copy] {
        assert!(host.write_file(id, b"/end", b""));
        until_said(&mut host, id, b"exhausted\n");
    }
    takes(&mut host, promised, 32);
    assert_eq!(memory::BROKEN.load(Ordering::Relaxed), broken);
}

/// An `asker inherits` with a limit of `mib` MiB and room for descendants.
fn inheriting(host: &mut Host, args: [&[u8]; 3], mib: u64) -> u32 {
    let id = spawn(host, "asker", &[b"inherits", args[0], args[1], args[2]]);
    let quota = Quota {
        memory: mib << 20,
        sockets: 64,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(id, quota, 8));
    host.grant_kernel(id, rhizo_control::cell::kernel::SPAWN)
        .expect("kernel endpoint");
    id
}

/// Spec `isolation`, "A cell that forks itself": its children take all they
/// may beside what they inherit, and the subtree holds no more than its
/// root's limit; a root of another domain still takes all of its own. The
/// scenario's sizes are 96, 40, 48 and 32 MiB: 12, 5, 6 and 4 parts of 8 MiB,
/// or of what a VM with less memory has for the 16 parts of both roots.
fn a_cell_that_forks_itself_stays_within_its_limit() {
    let mut host = Host::new();
    // Beside the limits, the two cells before they have one, and what the
    // cell without a limit takes.
    let part = (((free_for_cells() >> 20) - 4) / 16).min(8);
    let [all, own, child, other] = [12, 5, 6, 4].map(|parts| parts * part);
    let promised = limited(&mut host, &[b"wait", b"hold"], other);
    let [own, child] = [own, child].map(|mib| alloc::format!("{mib}"));
    let root = inheriting(&mut host, [own.as_bytes(), child.as_bytes(), b"4"], all);
    let free = memory::free_bytes();
    assert!(host.write_file(root, b"/go", b""));
    host.run(|h| {
        aside_is_free();
        let cells = h.tree().subtree(root).expect("live");
        let done = |&c: &u32| h.output(c).is_some_and(|o| o.ends_with(b"done\n"));
        cells.iter().all(done)
    });
    assert!(host.tree().children(root).count() > 0, "one at least");
    let held = free.saturating_sub(memory::free_bytes());
    assert!(held <= (all << 20) + SLACK, "{held} bytes");
    refused_hog(&mut host, &[b"hold"]);
    takes(&mut host, promised, other);
}

/// Spec `isolation`, "Forks that ended": ten forks of a root that unmaps
/// what they hold, and then a cell without a limit that takes all it can,
/// leave the root all of its limit.
fn ended_forks_give_the_guarantee_back() {
    let mut host = Host::new();
    let root = limited(&mut host, &[b"inherits", b"24", b"10"], 32);
    for round in b'0'..=b'9' {
        until_said(&mut host, root, b"filled\n");
        let copy = host.fork(root, 1).expect("a copy")[0];
        assert!(host.write_file(root, &[b'/', round], b""));
        let dropped = usize::from(round - b'0') + 1;
        host.run(|h| {
            let said = h.output(root).expect("live");
            said.windows(8).filter(|w| *w == b"dropped\n").count() == dropped
        });
        assert!(host.kill(copy));
    }
    refused_hog(&mut host, &[b"hold"]);
    assert!(host.write_file(root, b"/end", b""));
    until_said(&mut host, root, b"exhausted\n");
    let takes = host.charged_frames(root).expect("live") * FRAME_SIZE;
    assert!(takes >= (32 << 20) - 2 * SLACK, "{takes} bytes");
}

/// Spec `isolation`, "A limit removed and set again": ten times for a forked
/// root, which adds nothing to what is set aside, then or as both end.
fn a_limit_removed_and_set_again_adds_nothing() {
    let mut host = Host::new();
    let round = |host: &mut Host| {
        let root = limited(host, &[b"inherits", b"8", b"1"], 32);
        until_said(host, root, b"filled\n");
        let copy = host.fork(root, 1).expect("a copy")[0];
        let aside = memory::RESERVE.frames();
        let quota = Quota {
            memory: 32 << 20,
            ..Quota::NONE
        };
        for _ in 0..10 {
            assert!(host.set_quota(root, Quota::NONE));
            assert!(host.set_quota(root, quota));
            assert_eq!(memory::RESERVE.frames(), aside);
        }
        assert!(host.kill(root) && host.kill(copy));
        (memory::RESERVE.frames(), memory::free_for_cells())
    };
    // What the kernel makes on first use stays.
    round(&mut host);
    let before = (memory::RESERVE.frames(), memory::free_for_cells());
    assert_eq!(round(&mut host), before);
}

/// Spec `isolation`, "A child too small": a cell that counts 24 MiB is
/// refused a copy of itself with a limit of 4 MiB, which makes nothing.
fn a_child_too_small_is_refused() {
    let mut host = Host::new();
    let root = inheriting(&mut host, [b"24", b"4", b"1"], 64);
    assert!(host.write_file(root, b"/go", b""));
    until_said(&mut host, root, b"done\n");
    assert_eq!(host.output(root), Some(&b"fork 12\ndone\n"[..]));
    assert_eq!(host.tree().children(root).count(), 0);
    let left = memory::RESERVE.frames() * FRAME_SIZE;
    assert!(
        ((39 << 20)..=(40 << 20)).contains(&left),
        "{left} bytes set aside: its own limit less what it holds"
    );
}

/// Spec `isolation`, "At its limit, no 2 MiB block free": a root whose
/// 2 MiB pages fill its limit is forked, and it and then its copy write
/// each of them.
fn a_fork_at_its_limit_splits_without_a_free_block() {
    let mut host = Host::new();
    let root = spawn(&mut host, "ballast", &[b"write", b"16", b"hold"]);
    until_said(&mut host, root, b"filled\n");
    let held = host.charged_frames(root).expect("live");
    // With the page table each of them may need.
    let limit = held + 16 / 2;
    let quota = Quota {
        memory: limit * FRAME_SIZE,
        ..Quota::NONE
    };
    assert!(host.set_quota(root, quota));
    let copy = host.fork(root, 1).expect("a copy")[0];
    let mut taken = Vec::new();
    while let Some(run) = memory::with_frames(|f| f.alloc_contiguous(512)).flatten() {
        // All but the first frame of a block stays free.
        let first = run.next_multiple_of(rhizo_mm::LARGE_PAGE_SIZE);
        let before = ((first - run) / FRAME_SIZE) as usize;
        memory::with_frames(|f| {
            f.free_contiguous(run, before);
            f.free_contiguous(first + FRAME_SIZE, 511 - before);
        });
        taken.push(first);
    }
    for id in [root, copy] {
        assert!(host.wake(id));
        // It writes one page after another, and ends once it checked them.
        let mut counts = 0;
        host.run(|h| {
            counts = h.charged_frames(id).unwrap_or(counts);
            h.finished(id).is_some()
        });
        assert_eq!(ended(&host, id).0, Ending::Exit(0));
        assert!(counts.abs_diff(limit) <= 2, "{counts} of {limit}");
    }
    memory::with_frames(|f| taken.iter().for_each(|&p| f.free_contiguous(p, 1)));
}

/// Spec `isolation`, "A forked cell beside a full machine": a root and its
/// fork each write every page they share, though another cell took all it
/// could, and a root of another domain still takes all of its limit.
fn a_family_writes_its_pages_beside_a_hog() {
    let mut host = Host::new();
    let promised = limited(&mut host, &[b"wait", b"hold"], 32);
    let root = limited(&mut host, &[b"shares", b"24", b"24"], 32);
    until_said(&mut host, root, b"filled\n");
    let copy = host.fork(root, 1).expect("a copy")[0];
    refused_hog(&mut host, &[b"hold"]);
    for id in [root, copy] {
        assert!(host.write_file(id, b"/go", b""));
        until_said(&mut host, id, b"exhausted\n");
    }
    takes(&mut host, promised, 32);
}

/// A root of 16 MiB that asks for a copy of 8 MiB of template `t`: the copy.
fn asks_for_a_copy(host: &mut Host, t: u32) -> u32 {
    let asker = spawn(host, "asker", &[b"kinds"]);
    let quota = Quota {
        memory: 16 << 20,
        sockets: 64,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(asker, quota, 8));
    host.grant_kernel(asker, rhizo_control::cell::kernel::ALL)
        .expect("kernel endpoint");
    // Only a published one's pages go to other domains.
    assert_eq!(host.publish(t, false), Ok(()));
    let control = rhizo_cap::Rights::CONTROL;
    host.grant(rhizo_cap::Actor::Host, asker, t, control, b"tpl")
        .expect("a control handle on the template");
    host.run(|h| {
        let out = h.output(asker).unwrap_or(b"");
        let said = out.windows(9).position(|w| w == b"template ");
        said.is_some_and(|at| out[at..].contains(&b'\n'))
    });
    let said = host
        .output(asker)
        .map(|o| alloc::string::String::from_utf8_lossy(o).into_owned());
    let made = host.tree().children(asker).max();
    let made = made.unwrap_or_else(|| panic!("no copy: {said:?}"));
    assert!(host.output(made).is_some_and(|o| o == b""), "a copy of it");
    made
}

/// Spec `isolation`, "A copy of a template larger than its limit": of a
/// template that had a limit and of one that had none. What the copy gives
/// back of the template's gives it nothing.
fn a_limited_copy_counts_what_it_writes() {
    for limit in [Some(32 << 20), None] {
        let mut host = Host::new();
        let id = spawn(&mut host, "hog", &[b"shared", b"24", b"4"]);
        until_said(&mut host, id, b"filled\n");
        let quota = |memory| Quota {
            memory,
            ..Quota::NONE
        };
        assert!(limit.is_none_or(|limit| host.set_quota(id, quota(limit))));
        assert!(host.freeze(id));
        let copy = match limit {
            Some(_) => {
                let copy = host.spawn_from_template(id, true, false).expect("a copy");
                assert!(host.set_quota(copy, quota(8 << 20)));
                copy
            }
            None => asks_for_a_copy(&mut host, id),
        };
        assert!(host.write_file(copy, b"/go", b""));
        until_said(&mut host, copy, b"exhausted\n");
        let counts = host.charged_frames(copy).expect("live") * FRAME_SIZE;
        assert!((4 << 20..8 << 20).contains(&counts), "{counts} bytes");
        assert!(host.write_file(copy, b"/back", b""));
        until_said(&mut host, copy, b"gone\n");
        let left = host.charged_frames(copy).expect("live") * FRAME_SIZE;
        // Its tables may stay; what it wrote is gone, and no more than that.
        let gone = counts - left;
        assert!(gone.abs_diff(4 << 20) <= SLACK, "{gone} of {counts} bytes");
    }
}

/// Spec `cell-hierarchy`, "Copies write what they share", when a cell gets a
/// copy with a limit of the same template while they run: its pages are the
/// host's from then on, and the running copies still leave memory free.
fn running_copies_leave_memory_free_beside_a_limited_one() {
    copies_run_beside_a_limited_one(); // what the kernel keeps from then on
    let before = memory_balance();
    copies_run_beside_a_limited_one();
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// One round of [`running_copies_leave_memory_free_beside_a_limited_one`].
fn copies_run_beside_a_limited_one() {
    let mut host = Host::new();
    let free = (free_for_cells() >> 20) - 16;
    let [all, some, new] = [490, 225, 100].map(|of| even_mib(free, of));
    let args: [&[u8]; 3] = [b"shares", all.as_bytes(), some.as_bytes()];
    let source = spawn(&mut host, "hog", &args);
    until_said(&mut host, source, b"filled\n");
    assert!(host.freeze(source));
    let copies = [(); 2].map(|()| host.spawn_from_template(source, true, true).expect("made"));
    let limited = asks_for_a_copy(&mut host, source);
    let _rule = LeaveFree::on();
    for (n, id) in copies.into_iter().enumerate() {
        assert!(host.write_file(id, b"/go", b""));
        host.run(|h| {
            h.finished(id).is_some() || h.output(id).is_some_and(|o| o.ends_with(b"exhausted\n"))
        });
        let ended = host.finished(id).is_some();
        let left = free_for_cells() >> 20;
        assert_eq!(ended, n == 1, "copy {n} of {free} MiB, {left} left");
    }
    let new = spawn(&mut host, "ballast", &[b"all", new.as_bytes()]);
    host.run(|h| h.finished(new).is_some());
    assert_eq!(ended(&host, new).0, Ending::Exit(0));
    let counts = host.charged_frames(limited).expect("live") * FRAME_SIZE;
    assert!(counts < 1 << 20, "the limited one wrote nothing: {counts}");
}

/// Spec `isolation`, "The template of a child is dropped": its parent gets
/// the limit back, and no more is set aside than is free while a copy still
/// holds the template's pages. A child of 14 MiB, for the copy is one more
/// beside it.
fn a_childs_template_gives_its_limit_back() {
    let mut host = Host::new();
    let promised = limited(&mut host, &[b"wait", b"hold"], 32);
    let root = spawn(&mut host, "idle", &[]);
    let quota = Quota {
        memory: 32 << 20,
        sockets: 64,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(root, quota, 4));
    let kid = spawn(&mut host, "hog", &[b"shared", b"12", b"4"]);
    until_said(&mut host, kid, b"filled\n");
    let spec = rhizo_cap::Spec {
        limits: rhizo_cap::Limits {
            memory: 14 << 20,
            cpu_ns: u64::MAX,
            sockets: 16,
            cells: 0,
        },
        ..Default::default()
    };
    let placed = host.adopt(kid, root, spec, rhizo_cap::Actor::Host);
    placed.expect("placed");
    let before = memory::RESERVE.frames();
    assert!(host.freeze(kid));
    assert_eq!(memory::RESERVE.frames(), before, "still the child's");
    let copy = host.spawn_from_template(kid, true, false).expect("a copy");
    refused_hog(&mut host, &[b"hold"]);
    assert!(host.drop_template(kid));
    aside_is_free();
    assert!(host.write_file(copy, b"/go", b""));
    until_said(&mut host, copy, b"exhausted\n");
    takes(&mut host, promised, 32);
}

/// Spec `isolation`, "Who has what copies share of a template that ended": in
/// one domain and in two, below a parent that ends, and of a child frozen.
fn what_copies_share_of_a_template_stays_the_hosts() {
    templates_end_before_their_copies(); // what the kernel keeps from then on
    let before = memory_balance();
    templates_end_before_their_copies();
    assert_eq!(memory_balance(), before, "all came back with the last copy");
}

/// One round of [`what_copies_share_of_a_template_stays_the_hosts`].
fn templates_end_before_their_copies() {
    /// Where the template and its copies are.
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum At {
        OneDomain,
        TwoDomains,
        /// Below a parent, that ends: the second copy is kept, as a root.
        Parent,
        /// As `Parent`, of a child that had its limit before it was frozen.
        Child,
    }
    const MIB: u64 = 1 << 20;
    const FILE: usize = 2 << 20;
    const PAGES: u64 = 16 * MIB / FRAME_SIZE;
    const HOLDS: u64 = PAGES + FILE as u64 / FRAME_SIZE;
    let spec = |memory, on_parent_end| rhizo_cap::Spec {
        limits: rhizo_cap::Limits {
            memory,
            cpu_ns: 1 << 40,
            sockets: 8,
            cells: 0,
        },
        on_parent_end,
        ..Default::default()
    };
    let free = || memory::free_bytes() / FRAME_SIZE;
    for at in [At::OneDomain, At::TwoDomains, At::Parent, At::Child] {
        let mut host = Host::new();
        // Room for all that is placed below each, and for the template beside.
        let (parents, memory) = match at {
            At::TwoDomains => (2, 24 * MIB),
            _ => (1, 60 * MIB),
        };
        let parents: Vec<u32> = (0..parents)
            .map(|_| {
                let parent = spawn(&mut host, "idle", &[]);
                let quota = Quota {
                    memory,
                    sockets: 32,
                    ..Quota::DEFAULT
                };
                assert!(host.set_limits(parent, quota, 4));
                parent
            })
            .collect();
        let template = spawn(&mut host, "ballast", &[b"all", b"16", b"hold"]);
        until_said(&mut host, template, b"filled\n");
        assert!(host.write_file(template, b"/data", &alloc::vec![7; FILE]));
        let below = spec(19 * MIB, rhizo_cap::OnParentEnd::Cascade);
        let kept = spec(19 * MIB, rhizo_cap::OnParentEnd::Promote);
        if at == At::Child {
            host.place(template, parents[0], below.clone(), 0)
                .expect("placed");
        }
        assert!(host.freeze(template));
        match at {
            At::TwoDomains => host.publish(template, true).expect("published"),
            At::Parent => host
                .place(template, parents[0], below.clone(), 0)
                .expect("placed"),
            At::OneDomain | At::Child => {}
        }
        let copies = [0, 1].map(|n| {
            let copy = host.spawn_from_template(template, true, true);
            let copy = copy.expect("a copy");
            if at != At::OneDomain {
                let parent = parents[n % parents.len()];
                let spec = [&below, &kept][n].clone();
                host.place(copy, parent, spec, 0).expect("placed");
            }
            copy
        });
        let counts = |host: &mut Host| copies.map(|c| host.charged_frames(c));
        let before = (counts(&mut host), free());
        for count in before.0 {
            let count = count.expect("live");
            let whole = at == At::Child;
            assert_eq!(
                count >= HOLDS,
                whole,
                "{at:?}: a copy counts {count} frames"
            );
            assert!(whole || count < 64, "{at:?}: a copy counts {count} frames");
        }
        match at {
            At::OneDomain | At::TwoDomains => assert!(host.drop_template(template)),
            At::Parent | At::Child => assert!(host.kill(parents[0])),
        }
        assert!(
            host.tree().get(template).is_none(),
            "{at:?}: the template ended"
        );
        let after = (counts(&mut host), free());
        let ends = matches!(at, At::Parent | At::Child);
        let same = [before.0[0].filter(|_| !ends), before.0[1]];
        assert_eq!(after.0, same, "{at:?}: what lives counts as before");
        assert!(after.1 >= before.1, "{at:?}: {before:?}, then {after:?}");
        for copy in copies {
            let gave = free() - after.1;
            assert!(gave < HOLDS, "{at:?}: {gave} frames back, and a copy lives");
            host.kill(copy); // `false` of one that ended with its parent
        }
        assert!(free() - after.1 >= HOLDS, "{at:?}: back with the last copy");
    }
}

/// Suspends cell `id`, has another cell take all the memory it can, and
/// resumes it.
fn resumed_beside_a_hog(host: &mut Host, id: u32, mode: Resume) -> u32 {
    let snapshot = host.suspend(id).expect("suspended");
    aside_is_free();
    refused_hog(host, &[b"hold"]);
    let back = host.resume(snapshot, mode, true, false);
    let back = back.unwrap_or_else(|_| panic!("refused what is set aside for it"));
    aside_is_free();
    back
}

/// Spec `isolation`, "Resumed beside a full machine", of a root alone and of
/// one that a fork shares its pages with.
fn a_reserved_root_resumes_beside_a_hog() {
    for mode in [Resume::Lazy, Resume::Eager] {
        for forked in [false, true] {
            let mut host = Host::new();
            let none = memory::RESERVE.frames();
            let promised = limited(&mut host, &[b"wait", b"hold"], 32);
            let root = limited(&mut host, &[b"shares", b"24", b"24"], 32);
            until_said(&mut host, root, b"filled\n");
            let copy = forked.then(|| host.fork(root, 1).expect("a copy")[0]);
            let broken = memory::BROKEN.load(Ordering::Relaxed);
            let back = resumed_beside_a_hog(&mut host, root, mode);
            if !forked {
                // Of both limits, beside the program's own pages.
                let aside = (memory::RESERVE.frames() - none) * FRAME_SIZE;
                assert!(aside <= (32 + 8) << 20, "{aside} bytes set aside");
            }
            for id in [Some(back), copy].into_iter().flatten() {
                assert!(host.write_file(id, b"/go", b""));
                until_said(&mut host, id, b"exhausted\n");
            }
            takes(&mut host, promised, 32);
            assert_eq!(memory::BROKEN.load(Ordering::Relaxed), broken);
        }
    }
}

/// Spec `cell-hierarchy`, "The other holder ends": what a resumed root shares
/// with its fork counts from the resume on, whether the fork ends before or
/// after the root touches it.
fn a_page_shared_as_it_comes_back_counts() {
    for touched in [true, false] {
        let mut host = Host::new();
        let root = limited(&mut host, &[b"shares", b"24", b"24"], 32);
        until_said(&mut host, root, b"filled\n");
        let held = host.charged_frames(root).expect("live");
        let copy = host.fork(root, 1).expect("a copy")[0];
        let snapshot = host.suspend(root).expect("suspended");
        let back = host.resume(snapshot, Resume::Lazy, true, false);
        let back = back.unwrap_or_else(|_| panic!("resumed"));
        let counts = |host: &mut Host, when: &str| {
            let now = host.counted_frames(back).expect("live");
            // A 2 MiB page counts its page table too in a family.
            assert!(now.abs_diff(held) <= 24, "{when}: {now} frames of {held}");
        };
        counts(&mut host, "resumed");
        for end in [!touched, touched] {
            if end {
                assert!(host.kill(copy));
                counts(&mut host, "the copy ended");
            } else {
                assert!(host.write_file(back, b"/go", b""));
                until_said(&mut host, back, b"exhausted\n");
                counts(&mut host, "touched");
            }
        }
        aside_is_free();
    }
}

/// The same of a copy of a template whose pages are the host's, with nothing
/// left of its limit: it counts none of the tables it shares with the
/// template, and has its own once it is suspended (design D3 of
/// `count-inherited-memory`).
fn a_full_copy_of_a_template_resumes_beside_a_hog() {
    for mode in [Resume::Lazy, Resume::Eager] {
        let mut host = Host::new();
        let promised = limited(&mut host, &[b"wait", b"hold"], 32);
        let source = limited(&mut host, &[b"shared", b"24", b"4"], 32);
        until_said(&mut host, source, b"filled\n");
        assert!(host.freeze(source));
        let copy = host
            .spawn_from_template(source, true, false)
            .expect("a copy");
        let quota = |memory| Quota {
            memory,
            ..Quota::NONE
        };
        assert!(host.set_quota(copy, quota(8 << 20)));
        assert!(host.write_file(copy, b"/go", b""));
        until_said(&mut host, copy, b"exhausted\n");
        let counts = host.charged_frames(copy).expect("live");
        assert!(host.set_quota(copy, quota((counts + 1) * FRAME_SIZE)));
        assert!(host.write_file(copy, b"/back", b""));
        let back = resumed_beside_a_hog(&mut host, copy, mode);
        until_said(&mut host, back, b"gone\n");
        takes(&mut host, promised, 32);
    }
}

/// Gives cell `id`, running or suspended, a limit of `frames`.
fn first_limit(host: &mut Host, id: u32, frames: u64) {
    let old = host.tree().get(id).expect("a cell").limits();
    let limits = rhizo_cap::Limits {
        memory: frames.saturating_mul(FRAME_SIZE),
        ..old
    };
    host.set_tree_limits(id, limits, rhizo_cap::Actor::Host)
        .expect("it fits");
}

/// Spec `isolation`, "First limit while suspended": a cell without a limit
/// that gets one as it is suspended, at what it uses, alone or sharing its
/// pages with a copy, is resumed beside a full machine with its memory.
fn a_first_limit_while_suspended() {
    // Without what the snapshot tells, more is set aside, not less.
    for (mode, forked, told) in [
        (Resume::Lazy, false, true),
        (Resume::Eager, false, true),
        (Resume::Lazy, true, true),
        (Resume::Eager, true, true),
        (Resume::Lazy, true, false),
    ] {
        let mut host = Host::new();
        let promised = limited(&mut host, &[b"wait", b"hold"], 32);
        let id = spawn(&mut host, "hog", &[b"shared", b"24", b"4"]);
        until_said(&mut host, id, b"filled\n");
        // Suspended, it holds its pages and needs no memory to run.
        let copy = forked.then(|| host.fork(id, 1).expect("a copy")[0]);
        let _copy = copy.map(|c| host.suspend(c).expect("suspended"));
        assert!(host.write_file(id, b"/go", b""));
        until_said(&mut host, id, b"exhausted\n");
        assert!(host.write_file(id, b"/back", b""));
        let snapshot = host.suspend(id).expect("suspended");
        let uses = host.charged_frames(id).expect("suspended");
        let before = memory::RESERVE.promised();
        if told {
            host.count_suspended(&snapshot);
        }
        first_limit(&mut host, id, uses);
        assert!(memory::RESERVE.promised() > before, "its page tables");
        aside_is_free();
        let hog = spawn(&mut host, "hog", &[b"hold"]);
        until_said(&mut host, hog, b"exhausted\n");
        let back = host
            .resume(snapshot, mode, true, false)
            .unwrap_or_else(|_| panic!("not resumed"));
        aside_is_free();
        until_said(&mut host, back, b"gone\n");
        aside_is_free();
        takes(&mut host, promised, 32);
    }
}

/// Spec `isolation`, "First limit beside a copy": a cell without a limit
/// that shares its pages with a copy, and gets a limit, adds nothing to what
/// is set aside as it gives back pages the copy still holds.
fn a_first_limit_while_running() {
    let mut host = Host::new();
    let promised = limited(&mut host, &[b"wait", b"hold"], 32);
    let id = spawn(&mut host, "hog", &[b"shared", b"24", b"4"]);
    until_said(&mut host, id, b"filled\n");
    // Suspended, it holds its pages and needs no memory to run.
    let copy = host.fork(id, 1).expect("a copy")[0];
    let _copy = host.suspend(copy).expect("suspended");
    first_limit(&mut host, id, 32 * (1 << 20) / FRAME_SIZE);
    aside_is_free();
    let hog = spawn(&mut host, "hog", &[b"hold"]);
    until_said(&mut host, hog, b"exhausted\n");
    for (file, said) in [(&b"/go"[..], &b"exhausted\n"[..]), (b"/back", b"gone\n")] {
        assert!(host.write_file(id, file, b""));
        until_said(&mut host, id, said);
        aside_is_free();
    }
    takes(&mut host, promised, 32);
}

/// Spec `isolation`, "First limit beside a copy": a root that gave back part
/// of what it shared, and gets its first limit as it moves below a parent,
/// counts what it holds, and the same after a further move.
fn a_first_limit_as_it_moves() {
    use rhizo_cap::Actor;
    let mut host = Host::new();
    let parents = [(); 2].map(|()| {
        let id = spawn(&mut host, "idle", &[]);
        let quota = Quota {
            memory: 32 << 20,
            sockets: 32,
            ..Quota::NONE
        };
        assert!(host.set_limits(id, quota, 4));
        id
    });
    for ends in [false, true] {
        let source = spawn(&mut host, "ballast", &[b"half", b"8", b"hold"]);
        until_said(&mut host, source, b"filled\n");
        let id = host.fork(source, 1).expect("a copy")[0];
        assert!(host.wake(id));
        until_said(&mut host, id, b"checked\n");
        if ends {
            assert!(host.kill(source));
        }
        let spec = super::hierarchy::child(16, 0);
        host.adopt(id, parents[0], spec, Actor::Host)
            .expect("it fits");
        for to in [parents[1], parents[0]] {
            aside_is_free();
            let heap = host.charged_heap(id).expect("live").div_ceil(FRAME_SIZE);
            let counts = host.charged_frames(id).expect("live") - heap;
            assert_eq!(Some(counts), host.held_frames(id), "source ended: {ends}");
            host.reparent(id, to, Actor::Host).expect("moved");
        }
        assert!(host.kill(id));
        assert!(ends || host.kill(source));
        aside_is_free();
    }
}

/// 8 MiB in frames.
const LIMIT: u64 = (8 << 20) / FRAME_SIZE;

/// How a copy of a published template gets its first memory limit.
#[derive(Debug, Clone, Copy, PartialEq)]
enum FirstLimit {
    /// Where its template is; then it becomes a root of its own.
    Before,
    /// As it becomes one.
    AsRoot,
    /// Once it is one.
    AfterRoot,
    /// Once it is one and wrote its pages.
    Written,
    /// The same, parked.
    Parked,
    /// As it becomes a child of another cell.
    AsChild,
    /// A root of its own already, as it moves below a parent.
    Moved,
    /// None yet, a root of its own.
    Never,
    /// A cell asked for it, as a child.
    Asked,
    /// A cell added it, as a module.
    Added,
}

/// A copy of a new published template that shares 256 pages with it, which
/// it writes as soon as it runs, given 8 MiB as `how` says; the template has
/// a sibling with a limit if `family`. The copy, and its parent if it has one.
fn first_limited(host: &mut Host, family: bool, how: FirstLimit) -> (u32, u32) {
    let template = spawn(host, "scoped", &[b"write", b"1", b"/work", b"wait"]);
    until_said(host, template, b"ready\n");
    super::cells::step_until(host, "the template to wait", |h| h.asleep(template));
    if family {
        first_limit(host, template, 4 * LIMIT);
        host.fork(template, 1).expect("a sibling");
    }
    assert!(host.freeze(template));
    let (id, parent) = match how {
        FirstLimit::Asked => {
            let id = asks_for_a_copy(host, template);
            (id, host.tree().get(id).expect("a cell").parent())
        }
        FirstLimit::Added => super::modules::adds_a_copy(host, template),
        _ => placed_copy(host, template, family, how),
    };
    assert!(!family || host.drop_template(template));
    aside_is_free();
    (id, parent)
}

/// A cell with 32 MiB that may have children.
fn a_parent(host: &mut Host) -> u32 {
    let parent = spawn(host, "idle", &[]);
    let quota = Quota {
        memory: 32 << 20,
        sockets: 32,
        ..Quota::NONE
    };
    assert!(host.set_limits(parent, quota, 4));
    parent
}

/// [`first_limited`], placed by the host.
fn placed_copy(host: &mut Host, template: u32, family: bool, how: FirstLimit) -> (u32, u32) {
    use rhizo_cap::{Actor, HOST, Spec};
    assert_eq!(host.publish(template, false), Ok(()));
    let id = host.spawn_from_template(template, true, true);
    let id = id.expect("a copy");
    if family {
        first_limit(host, id, u64::MAX);
    }
    if how == FirstLimit::Before {
        first_limit(host, id, LIMIT);
    }
    let mut spec = Spec::default();
    let mut parent = HOST;
    if how == FirstLimit::AsChild || how == FirstLimit::Moved {
        parent = a_parent(host);
    }
    match how {
        FirstLimit::AsRoot => spec.limits.memory = LIMIT * FRAME_SIZE,
        FirstLimit::AsChild => spec = super::hierarchy::child(8, 0),
        _ => {}
    }
    let to = if how == FirstLimit::AsChild {
        parent
    } else {
        HOST
    };
    host.place(id, to, spec, 0).expect("placed");
    match how {
        FirstLimit::Moved => host
            .adopt(id, parent, super::hierarchy::child(8, 0), Actor::Host)
            .expect("moved"),
        FirstLimit::AfterRoot => first_limit(host, id, LIMIT),
        FirstLimit::Written | FirstLimit::Parked => {
            wrote(host, id);
            if how == FirstLimit::Parked {
                super::density::park_when_waiting(host, id);
            }
            first_limit(host, id, LIMIT);
        }
        _ => {}
    }
    (id, parent)
}

/// Runs `host` until `id`, of [`first_limited`], wrote its pages.
fn wrote(host: &mut Host, id: u32) {
    super::cells::step_until(host, "the cell to write its pages", |h| {
        !h.is_parked(id) && h.held_frames(id).is_none_or(|n| n >= 256) && h.asleep(id)
    });
    assert!(host.finished(id).is_none(), "{:?}", ended(host, id));
}

/// Spec `isolation`, "A first limit wherever a cell runs": a copy of a
/// published template counts each page it writes, however it got its first
/// limit, and no page twice as it gets others; what its limit and its
/// parent's leave is set aside, and all of it comes back when it ends.
fn a_first_limit_counts_what_a_copy_writes() {
    use FirstLimit::*;
    for family in [false, true] {
        for how in [
            Before, AsRoot, AfterRoot, Written, Parked, AsChild, Moved, Asked, Added,
        ] {
            let mut host = Host::new();
            let aside = |host: &mut Host, when: &str| {
                let when = alloc::format!("{when}, {how:?}, a sibling: {family}");
                super::hierarchy::aside_is_what_is_left(host, None, &when);
            };
            let (id, parent) = first_limited(&mut host, family, how);
            if how == Parked {
                assert!(host.is_parked(id), "limited as it is");
                host.wake(id);
            }
            wrote(&mut host, id);
            let limit = host.tree().get(id).expect("live").limits().memory / FRAME_SIZE;
            for limit in [limit, limit - 256, limit] {
                first_limit(&mut host, id, limit);
                let heap = host.charged_heap(id).expect("live").div_ceil(FRAME_SIZE);
                let counts = host.charged_frames(id).expect("live") - heap;
                assert_eq!(Some(counts), host.held_frames(id), "{how:?}, {family}");
                aside(&mut host, "it wrote");
            }
            assert!(host.kill(id));
            aside(&mut host, "it ended");
            assert!(parent == rhizo_cap::HOST || host.kill(parent));
            aside(&mut host, "its parent ended");
        }
    }
}

/// What was suspended in [`a_first_limit_on_a_resumed_cell`].
#[derive(Debug, Clone, Copy, PartialEq)]
enum Was {
    /// A copy of a published template, placed as a root.
    Placed,
    /// A fork, its source alive or ended.
    Fork,
    Orphan,
    /// A cell nobody copied, resumed from its snapshot or from a file.
    Alone,
    Loaded,
}

/// A cell that filled 3 MiB, of which it writes some as it is told to.
fn filled_as(host: &mut Host, was: Was, args: &[&[u8]]) -> u32 {
    let source = spawn(host, "hog", args);
    until_said(host, source, b"filled\n");
    super::cells::step_until(host, "it to wait", |h| h.asleep(source));
    match was {
        Was::Alone | Was::Loaded => source,
        Was::Fork | Was::Orphan => {
            let id = host.fork(source, 1).expect("a copy")[0];
            assert!(was == Was::Fork || host.kill(source));
            id
        }
        Was::Placed => {
            assert!(host.freeze(source));
            assert_eq!(host.publish(source, false), Ok(()));
            let id = host
                .spawn_from_template(source, true, true)
                .expect("a copy");
            let spec = rhizo_cap::Spec::default();
            host.place(id, rhizo_cap::HOST, spec, 0).expect("placed");
            id
        }
    }
}

/// The file a cell waits for, and what it prints once it did what it says.
type Step = (&'static [u8], &'static [u8]);

/// Spec `isolation`, "A first limit on a resumed cell": it counts what the
/// cell holds, each frame once, whether its pages came back, are still to
/// come or were unmapped meanwhile, and so does the next limit; one below
/// that is refused, and the cell goes on as before.
fn a_first_limit_on_a_resumed_cell() {
    use rhizo_cap::{Actor, Error as TreeError, Limits};
    let crc = crate::arch::mem::crc32c;
    let step = |host: &mut Host, id: u32, (file, said): Step| {
        assert!(host.write_file(id, file, b""));
        until_said(host, id, said);
        super::cells::step_until(host, "it to wait", |h| !h.is_parked(id) && h.asleep(id));
    };
    let programs: [(&[&[u8]], &[Step]); 2] = [
        (
            &[b"shared", b"3", b"1"],
            &[(b"/go", b"exhausted\n"), (b"/back", b"gone\n")],
        ),
        (&[b"inherits", b"3", b"1"], &[(b"/0", b"dropped\n")]),
    ];
    for was in [Was::Placed, Was::Fork, Was::Orphan, Was::Alone, Was::Loaded] {
        for (args, steps) in programs {
            // Steps before the suspend; then those before the limit, none
            // for one that the suspended cell gets.
            for (ran, mode) in [
                (0, Resume::Lazy),
                (0, Resume::Eager),
                (1, Resume::Lazy),
                (1, Resume::Eager),
            ] {
                for limited in 0..=steps.len() - ran + 1 {
                    if was == Was::Loaded && limited == 0 {
                        continue; // a new cell, which its file does not limit
                    }
                    let what = alloc::format!("{was:?}, {args:?}, {ran}, {mode:?}, {limited}");
                    let mut host = Host::new();
                    let id = filled_as(&mut host, was, args);
                    steps[..ran].iter().for_each(|&s| step(&mut host, id, s));
                    let mut snapshot = host.suspend(id).expect("suspended");
                    // Whether 128 frames are refused, which changes nothing.
                    let limit = |host: &mut Host, id: u32| {
                        let old = host.tree().get(id).expect("a cell").limits();
                        let to = |frames| Limits {
                            memory: frames * FRAME_SIZE,
                            ..old
                        };
                        let small = host.set_tree_limits(id, to(128), Actor::Host);
                        if small.is_err() {
                            assert_eq!(small, Err(TreeError::Budget), "{what}");
                            assert_eq!(host.tree().get(id).expect("a cell").limits(), old);
                        }
                        let large = host.set_tree_limits(id, to(2048), Actor::Host);
                        assert_eq!(large, Ok(()), "{what}");
                        small.is_err()
                    };
                    let mut refused = None;
                    if limited == 0 {
                        host.count_suspended(&snapshot);
                        refused = Some(limit(&mut host, id));
                    }
                    if was == Was::Loaded {
                        let bytes = snapshot.export(&memory::DirectMap, crc);
                        let machine = crate::arch::user::MACHINE;
                        snapshot = Snapshot::from_bytes(bytes, machine, crc).expect("valid");
                    }
                    let id = host.resume(snapshot, mode, true, true).expect("resumed");
                    let counts = |host: &mut Host| {
                        let heap = host.charged_heap(id).expect("live").div_ceil(FRAME_SIZE);
                        let counts = host.charged_frames(id).expect("live") - heap;
                        assert_eq!(Some(counts), host.held_frames(id), "{what}");
                        super::hierarchy::aside_is_what_is_left(host, None, &what);
                    };
                    for (done, at) in
                        (0..).zip(core::iter::once(None).chain(steps[ran..].iter().map(Some)))
                    {
                        if let Some(&s) = at {
                            step(&mut host, id, s);
                        }
                        if done + 1 == limited {
                            refused = Some(limit(&mut host, id));
                        }
                        if done + 1 >= limited {
                            counts(&mut host);
                        }
                        // Those still to come count too.
                        if let Some(refused) = refused.take() {
                            let counts = host.counted_frames(id).expect("live");
                            assert_eq!(refused, counts > 128, "{what}: {counts}");
                        }
                    }
                    for limit in [2048 + 256, 2048] {
                        first_limit(&mut host, id, limit);
                        counts(&mut host);
                    }
                    assert!(host.kill(id));
                    super::hierarchy::aside_is_what_is_left(&mut host, None, &what);
                }
            }
        }
    }
}

/// Spec `isolation`, "A copy that writes 2 MiB pages", for one that runs:
/// beside a full machine a copy writes its parts until it is at its limit.
fn a_copy_writes_a_running_2_mib_page() {
    crate::cell::writes_a_running_page(take_all, |taken| {
        memory::with_frames(|f| taken.iter().for_each(|&p| f.free(p)));
    });
}

/// Spec `isolation`, "A first limit below what a cell holds": a copy of a
/// published template that wrote its pages is refused a limit they do not
/// fit in where it is, and writes on; as it moves below a parent it gets one,
/// keeps its pages and gets no more.
fn a_first_limit_below_what_a_cell_holds() {
    use rhizo_cap::{Actor, Error as TreeError, HOST, Limits, Spec};
    for moves in [false, true] {
        let mut host = Host::new();
        let id = first_limited(&mut host, false, FirstLimit::Never).0;
        wrote(&mut host, id);
        // It writes 256 blocks of the file next.
        assert!(host.write_file(id, b"/work", b""));
        assert!(host.write_file(id, b"/go", b""));
        let parent = a_parent(&mut host);
        let below = super::hierarchy::child(8, 0);
        let limits = Limits {
            memory: 128 * FRAME_SIZE,
            ..below.limits
        };
        match moves {
            false => {
                let old = host.tree().get(id).expect("live").limits();
                let refused = host.set_tree_limits(id, limits, Actor::Host);
                assert_eq!(refused, Err(TreeError::Budget));
                assert_eq!(host.tree().get(id).expect("live").limits(), old);
            }
            true => host
                .adopt(id, parent, Spec { limits, ..below }, Actor::Host)
                .expect("moved"),
        }
        let holds = host.held_frames(id).expect("live");
        assert!(holds >= 256, "{holds} frames");
        host.run(|h| {
            h.finished(id).is_some() || h.output(id).is_some_and(|o| o.ends_with(b"written\n"))
        });
        let ending = host.finished(id).map(|f| f.ending);
        assert_eq!(ending, moves.then_some(Ending::Exit(1)), "moves: {moves}");
        assert!(host.kill(parent));
        assert_eq!(
            host.tree().get(id).map(|n| n.parent()),
            (!moves).then_some(HOST)
        );
    }
}

/// Spec `isolation`, "First limit while parked": a parked cell counts what
/// a live one does at its first limit, alone or beside a copy, also while a
/// notice waits for it, and wakes beside a full machine.
fn a_first_limit_while_parked() {
    use rhizo_cell::signals::SIGRTMIN;
    let free = |taken: Vec<u64>| memory::with_frames(|f| taken.iter().for_each(|&p| f.free(p)));
    for forked in [false, true] {
        let mut counts = [0; 2];
        for (parked, count) in [false, true].into_iter().zip(&mut counts) {
            let mut host = Host::new();
            let id = spawn(&mut host, "hog", &[b"shared", b"24", b"4"]);
            until_said(&mut host, id, b"filled\n");
            let copy = forked.then(|| host.fork(id, 1).expect("a copy")[0]);
            let _copy = copy.map(|c| host.suspend(c).expect("suspended"));
            // A page it writes since then is its own, and counts: a whole
            // round of its wait, live or parked, so that both wrote as many.
            super::cells::step_until(&mut host, "the cell to wait", |h| h.asleep(id));
            assert!(host.wake(id));
            super::cells::step_until(&mut host, "the cell to wait again", |h| h.asleep(id));
            if parked {
                super::density::park_when_waiting(&mut host, id);
                let taken = take_all();
                assert!(Host::file_signal(id, SIGRTMIN));
                host.post_notices();
                assert!(host.is_parked(id), "the notice waits");
                free(taken);
            }
            // Set, lifted and set again, and each time told once more what it
            // has already: it counts the same.
            let limit = 32 * (1 << 20) / FRAME_SIZE;
            for frames in [limit, u64::MAX, limit] {
                first_limit(&mut host, id, frames);
                aside_is_free();
                let count = host.counted_frames(id);
                first_limit(&mut host, id, frames);
                aside_is_free();
                assert_eq!(host.counted_frames(id), count, "told again");
            }
            *count = host.counted_frames(id).expect("live");
            if !parked {
                continue;
            }
            assert!(host.is_parked(id), "looked at as it is");
            let taken = take_all();
            host.run_until(crate::cell::now_ns() + 10_000_000_000, |h| {
                h.finished(id).is_some()
            });
            let ending = host.finished(id).map(|f| f.ending);
            free(taken);
            assert_eq!(ending, Some(Ending::Signal(SIGRTMIN.into())), "woken");
        }
        // Tables that lead to nothing are not built again.
        let [live, parked] = counts;
        assert!(parked <= live && live - parked <= 4, "{parked} of {live}");
    }
}

/// Spec `isolation`, "First limit beside a copy", while its copies write and
/// end on other CPUs, if there are any: whatever they do meanwhile, nothing is
/// set aside that is not there, and the cell keeps its place, asleep or not.
fn a_first_limit_while_copies_run() {
    let mut host = Host::new();
    let promised = limited(&mut host, &[b"wait", b"hold"], 32);
    let id = spawn(&mut host, "hog", &[b"shared", b"24", b"4"]);
    until_said(&mut host, id, b"filled\n");
    let copies = host.fork(id, 3).expect("copies");
    for &copy in &copies {
        assert!(host.write_file(copy, b"/go", b""));
    }
    // Set and lifted again and again: each limit is a first one.
    let (limit, mut sets) = (32 * (1 << 20) / FRAME_SIZE, 0);
    host.run_until(crate::cell::now_ns() + 20_000_000_000, |h| {
        first_limit(h, id, if sets % 2 == 0 { limit } else { u64::MAX });
        sets += 1;
        if sets == 20 {
            assert!(h.kill(copies[0]));
        }
        sets == 41
    });
    assert_eq!(sets, 41, "in time");
    for &copy in &copies[1..] {
        assert!(host.kill(copy));
    }
    aside_is_free();
    let hog = spawn(&mut host, "hog", &[b"hold"]);
    until_said(&mut host, hog, b"exhausted\n");
    for (file, said) in [(&b"/go"[..], &b"exhausted\n"[..]), (b"/back", b"gone\n")] {
        assert!(host.write_file(id, file, b""));
        until_said(&mut host, id, said);
        aside_is_free();
    }
    takes(&mut host, promised, 32);
}

/// Spec `isolation`, "First limit beside a copy": what a cell counts from its
/// first limit on is what it holds, also after it gave some of it back,
/// whether it got the limit live or suspended, and once more after it was
/// suspended, exported and loaded.
fn what_a_first_limit_counts_comes_back() {
    let limit = 32 * (1 << 20) / FRAME_SIZE;
    let crc = crate::arch::mem::crc32c;
    let ways = [(false, false), (true, false), (false, true), (true, true)];
    let found = ways.map(|(suspended, loaded)| {
        let mut host = Host::new();
        let source = spawn(&mut host, "ballast", &[b"half", b"8", b"hold"]);
        until_said(&mut host, source, b"filled\n");
        let mut id = host.fork(source, 1).expect("a copy")[0];
        assert!(host.wake(source));
        until_said(&mut host, source, b"checked\n");
        first_limit(&mut host, source, limit); // what it shares is the host's
        assert!(host.freeze(source));
        assert!(host.drop_template(source));
        if suspended {
            let snapshot = host.suspend(id).expect("suspended");
            host.count_suspended(&snapshot);
            first_limit(&mut host, id, limit);
            id = (host.resume(snapshot, Resume::Lazy, true, false))
                .unwrap_or_else(|_| panic!("not resumed"));
        }
        first_limit(&mut host, id, limit);
        if loaded {
            let bytes = (host.suspend(id).expect("suspended")).export(&memory::DirectMap, crc);
            let s = Snapshot::from_bytes(bytes, crate::arch::user::MACHINE, crc).expect("valid");
            id = (host.resume(s, Resume::Eager, true, false))
                .unwrap_or_else(|_| panic!("not loaded"));
            first_limit(&mut host, id, limit);
        }
        aside_is_free();
        assert!(host.wake(id));
        until_said(&mut host, id, b"checked\n");
        aside_is_free();
        let heap = host.charged_heap(id).expect("live").div_ceil(FRAME_SIZE);
        let counts = host.charged_frames(id).expect("live") - heap;
        let held = host.held_frames(id).expect("live");
        assert!(host.kill(id));
        aside_is_free();
        (counts, held)
    });
    let alike = found.iter().all(|(counts, held)| counts == held);
    assert!(alike, "counted and held, {ways:?}: {found:?}");
}

/// Spec `isolation`, "First limit beside a copy": once a template and a copy
/// of it are gone, a cell counts the same as before they were there.
fn parts_count_alike_after_a_template_goes() {
    let limit = 32 * (1 << 20) / FRAME_SIZE;
    let halves = |host: &mut Host| {
        let id = spawn(host, "ballast", &[b"half", b"8", b"hold"]);
        until_said(host, id, b"filled\n");
        id
    };
    let halve = |host: &mut Host, id| {
        assert!(host.wake(id));
        until_said(host, id, b"checked\n");
    };
    let mut host = Host::new();
    let counts = |host: &mut Host| {
        let id = halves(host);
        halve(host, id);
        // Once it had a copy, its first limit looks at what it holds.
        let copy = host.fork(id, 1).expect("a copy")[0];
        assert!(host.kill(copy));
        first_limit(host, id, limit);
        let count = host.charged_frames(id).expect("live");
        assert!(host.kill(id));
        aside_is_free();
        count
    };
    let before = counts(&mut host);
    let source = halves(&mut host);
    let copy = host.fork(source, 1).expect("a copy")[0];
    halve(&mut host, source);
    assert!(host.freeze(source));
    first_limit(&mut host, source, limit);
    let limited = host.spawn_from_template(source, true, false).expect("made");
    assert!(host.kill(limited));
    assert!(host.drop_template(source));
    assert!(host.kill(copy));
    assert_eq!(counts(&mut host), before);
}

/// Spec `isolation`, "A file a copy still holds": beside a cell that took all
/// it could, a cell with a limit empties the files its copy still holds, and
/// nothing is set aside twice for it.
fn files_a_copy_still_holds_are_not_set_aside() {
    const NAMES: [&[u8]; 4] = [b"/a", b"/b", b"/c", b"/d"];
    let mut host = Host::new();
    let promised = limited(&mut host, &[b"wait", b"hold"], 32);
    let source = limited(&mut host, &[b"wait", b"hold"], 32);
    let data = alloc::vec![7; 4 << 20];
    for name in NAMES {
        assert!(host.write_file(source, name, &data));
    }
    drop(data);
    // Live: suspended, it would have file data of its own.
    let copy = host.fork(source, 1).expect("a copy")[0];
    let hog = spawn(&mut host, "hog", &[b"hold"]);
    until_said(&mut host, hog, b"exhausted\n");
    for name in NAMES {
        assert!(host.write_file(source, name, b""));
        aside_is_free();
    }
    assert!(host.finished(copy).is_none(), "it holds them");
    takes(&mut host, promised, 32);
}

/// Spec `isolation`, "Files written after a fork": beside a cell that took all
/// it could, a cell with a limit and its copy each write the file they share
/// again, or trade it for a new one, within their limits.
fn files_copies_write_are_theirs() {
    let before = memory_balance();
    for (what, took) in [
        (&b"writes"[..], &b"took 4\nexhausted\n"[..]),
        (b"blocks", b""),
    ] {
        let mut host = Host::new();
        let promised = limited(&mut host, &[b"wait", b"hold"], 32);
        let source = limited(&mut host, &[b"trades", what, b"4"], 8);
        until_said(&mut host, source, b"filled\n");
        let copy = host.fork(source, 1).expect("a copy")[0];
        let hog = spawn(&mut host, "hog", &[b"hold"]);
        until_said(&mut host, hog, b"exhausted\n");
        for id in [source, copy] {
            assert!(host.write_file(id, b"/go", b""));
        }
        for id in [source, copy] {
            until_said(&mut host, id, b"exhausted\n");
            let said = host.output(id).expect("live");
            assert!(said.ends_with(took), "{what:?}: {said:?}");
        }
        takes(&mut host, promised, 32);
    }
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// Spec `isolation`, "A cell that never forks": what it gives back is there
/// at once, however often it takes it, beside a cell that took all it could.
fn a_cell_that_never_forks_is_never_refused() {
    let mut host = Host::new();
    let id = limited(&mut host, &[b"cycles", b"12", b"8"], 16);
    let hog = spawn(&mut host, "hog", &[b"hold"]);
    until_said(&mut host, hog, b"exhausted\n");
    assert!(host.write_file(id, b"/go", b""));
    until_said(&mut host, id, b"cycled\n");
}

/// Spec `isolation`, "A copy with files is suspended": beside a cell that took
/// all it could, one of two copies is suspended and the files all three share
/// go; then it is resumed, and copied again. Nothing is set aside twice, or
/// stays so.
fn files_of_a_suspended_copy_are_its_own() {
    let before = memory::RESERVE.frames();
    let mut host = Host::new();
    let source = limited(&mut host, &[b"wait", b"hold"], 32);
    assert!(host.write_file(source, b"/a", &alloc::vec![7; 8 << 20]));
    let copies = host.fork(source, 2).expect("copies");
    let hog = spawn(&mut host, "hog", &[b"hold"]);
    until_said(&mut host, hog, b"exhausted\n");
    let snapshot = host.suspend(copies[0]).expect("suspended");
    aside_is_free();
    for id in [source, copies[1]] {
        assert!(host.write_file(id, b"/a", b""));
        aside_is_free();
    }
    for id in [source, copies[1], hog] {
        assert!(host.kill(id));
        aside_is_free();
    }
    let resumed = host.resume(snapshot, Resume::Lazy, true, false);
    let id = resumed.unwrap_or_else(|_| panic!("not resumed"));
    let next = host.fork(id, 1).expect("a copy of the copy")[0];
    for id in [id, next] {
        assert!(host.write_file(id, b"/a", b""));
        aside_is_free();
    }
    for id in [next, id] {
        assert!(host.kill(id));
    }
    assert_eq!(memory::RESERVE.frames(), before, "nothing stays set aside");
}

/// The most frames fewer that `op` left free beside those promised to cells,
/// at any time, than there were before it.
fn least_left_by<R>(op: impl FnOnce() -> R) -> (u64, R) {
    let left = memory::with_frames(|f| memory::left(f));
    memory::LEAST_LEFT.store(i64::MAX, Ordering::Relaxed);
    let done = op();
    let least = memory::LEAST_LEFT.load(Ordering::Relaxed);
    let fewer = left.expect("frames").saturating_sub(least).max(0);
    (fewer as u64, done)
}

/// Free blocks the balloon device reads a report of come back: nobody took
/// them.
fn what_a_report_holds_is_not_taken() {
    crate::balloon::paused(|| {
        memory::with_frames(|f| {
            let block = f.alloc_large().expect("a block");
            f.free_contiguous(block, rhizo_mm::frames::BLOCK_FRAMES);
        });
        let mut out = 0;
        let hold = || crate::balloon::hold_as_reported(1, || (), |n| out = n);
        let (n, ()) = least_left_by(hold);
        assert!(out > 0, "a block to report");
        assert!(n <= 1, "{n} frames taken, {out} read"); // the list of them
    });
}

/// Spec `cells`, "A cell's own part counts once": a cell with a limit writes a
/// file, is copied, writes beside what it shares, is suspended and resumed, by
/// the host and by its own calls, also without the memory for it. What comes
/// out of its limit is not promised to it as well meanwhile, nor is any of it
/// taken for granted afterwards.
fn the_cells_own_part_counts_once() {
    // What the kernel takes for itself: tables, records and its heap's pages.
    const KERNEL: u64 = 64;
    // Its limit leaves room for a snapshot of all its files besides.
    const MIB: u64 = 48;
    let data = alloc::vec![7; 8 << 20];
    let mut host = Host::new();
    let marked = || memory::RESERVE.frames() - memory::RESERVE.promised();
    let before = marked();
    let id = limited(&mut host, &[b"wait", b"write"], MIB);
    host.run(|h| h.asleep(id));
    let mut took = Vec::with_capacity(16);
    let (n, wrote) = least_left_by(|| host.write_file(id, b"/a", &data));
    assert!(wrote);
    took.push(("written", n, marked()));
    let (n, copies) = least_left_by(|| host.fork(id, 1));
    let copy = copies.expect("a copy")[0];
    // Its limit is promised to it as well from here on.
    took.push((
        "copied",
        n.saturating_sub((MIB << 20) / FRAME_SIZE),
        marked(),
    ));
    let (n, wrote) = least_left_by(|| host.write_file(copy, b"/b", &data));
    assert!(wrote);
    took.push(("written beside what it shares", n, marked()));
    let (n, snapshot) = least_left_by(|| host.suspend(copy));
    took.push(("suspended", n, marked()));
    let snapshot = snapshot.expect("suspended");
    // No memory is left for any of it, not even the kernel's reserve.
    let full = super::shares::Full::new(false);
    let refused = host.resume(snapshot, Resume::Lazy, true, false);
    let snapshot = refused.expect_err("no room for its files");
    took.push(("resume refused", 0, marked()));
    assert!(host.suspend(id).is_none(), "no room for a snapshot");
    took.push(("suspend refused", 0, marked()));
    assert!(!host.write_file(id, b"/c", &data));
    took.push(("write refused", 0, marked()));
    full.free();
    let (n, back) = least_left_by(|| host.resume(snapshot, Resume::Lazy, true, false));
    took.push(("resumed", n, marked()));
    let back = back.unwrap_or_else(|_| panic!("not resumed"));
    // Its own calls copy what it shares, and go on until its limit refuses.
    let (n, ()) = least_left_by(|| {
        assert!(host.write_file(back, b"/go", b""));
        host.run(|h| {
            h.output(back)
                .is_some_and(|o| o.windows(9).any(|w| w == b"exhausted"))
        });
    });
    took.push(("written by itself", n, marked()));
    let (n, snapshot) = least_left_by(|| host.suspend(id));
    took.push(("source suspended", n, marked()));
    let snapshot = snapshot.expect("suspended");
    let (n, id) = least_left_by(|| host.resume(snapshot, Resume::Eager, true, false));
    took.push(("source resumed", n, marked()));
    let id = id.unwrap_or_else(|_| panic!("not resumed"));
    assert!(host.kill(id) && host.kill(back));
    for (what, n, marks) in &took {
        assert_eq!(*marks, before, "{what}: nothing stays marked");
        assert!(*n <= KERNEL, "{what}: {n} frames, of {took:?}");
    }
}

/// The files of the cells below, in MiB: half in each of two.
const FILES: u64 = 24;

/// A cell with a limit that waits, with [`FILES`] MiB of files.
fn with_files(host: &mut Host) -> u32 {
    let id = limited(host, &[b"wait", b"hold"], FILES + 4);
    let data = alloc::vec![7; (FILES << 19) as usize];
    assert!(host.write_file(id, b"/a", &data) && host.write_file(id, b"/b", &data));
    id
}

/// Whether cell `id` has the files of [`with_files`].
fn has_files(host: &mut Host, id: u32) -> bool {
    let whole = |d: &[u8]| d.len() as u64 == FILES << 19 && d.iter().all(|&b| b == 7);
    let mut has = |path| matches!(host.read_file(id, path), Some(Ok(d)) if whole(&d));
    has(b"/a") && has(b"/b")
}

/// A cell that takes all it can, and the memory set aside then.
fn hog(host: &mut Host) -> (u32, u64) {
    let hog = refused_hog(host, &[b"hold"]);
    (hog, memory::RESERVE.frames())
}

/// Spec `snapshots`, "Resumed without room": refused beside a cell that took
/// all it could, with nothing changed, and resumed once that one ended.
fn a_resume_without_room_for_its_files_is_refused() {
    let before = memory_balance();
    for mode in [Resume::Lazy, Resume::Eager] {
        let mut host = Host::new();
        let id = with_files(&mut host);
        let snapshot = host.suspend(id).expect("suspended");
        let (hog, aside) = hog(&mut host);
        let refused = host.resume(snapshot, mode, true, false);
        aside_is_free();
        let snapshot = refused.expect_err("no room for its files");
        assert_eq!(memory::RESERVE.frames(), aside, "as it was");
        assert!(host.kill(hog));
        let resumed = host.resume(snapshot, mode, true, false);
        let id = resumed.unwrap_or_else(|_| panic!("room for its files"));
        aside_is_free();
        assert!(has_files(&mut host, id));
        takes(&mut host, id, FILES + 4);
        assert!(host.kill(id));
    }
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// Spec `snapshots`, "Loaded as a template without room".
fn a_template_without_room_for_its_files_is_refused() {
    let before = memory_balance();
    let mut host = Host::new();
    let id = with_files(&mut host);
    let snapshot = host.suspend(id).expect("suspended");
    let (hog, aside) = hog(&mut host);
    let refused = host.load_template(snapshot);
    aside_is_free();
    let snapshot = refused.expect_err("no room for its files");
    assert_eq!(memory::RESERVE.frames(), aside, "as it was");
    assert!(host.kill(hog));
    let template = host.load_template(snapshot);
    let template = template.unwrap_or_else(|_| panic!("room for its files"));
    let copy = host.spawn_from_template(template, true, false);
    assert!(has_files(&mut host, copy.expect("a copy")));
    host.kill(copy.expect("a copy"));
    assert!(host.drop_template(template));
    drop(host);
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// Spec `snapshots`, "Room for what a snapshot brings back": a cell whose
/// files there is no room to write goes on, and is suspended later.
fn a_suspend_without_room_for_its_files_is_refused() {
    let mut host = Host::new();
    let id = with_files(&mut host);
    let (hog, aside) = hog(&mut host);
    assert!(host.suspend(id).is_none(), "no room for its files");
    aside_is_free();
    assert_eq!(memory::RESERVE.frames(), aside, "as it was");
    assert!(host.kill(hog));
    assert!(has_files(&mut host, id));
    assert!(host.suspend(id).is_some(), "room for its files");
}

/// Spec `snapshots`, "Files of a cell with pages pending".
fn a_resumed_cell_holds_its_files_once() {
    let mut host = Host::new();
    let id = with_files(&mut host);
    let snapshot = host.suspend(id).expect("suspended");
    let crc = crate::arch::mem::crc32c;
    let bytes = snapshot.export(&memory::DirectMap, crc);
    drop(snapshot);
    let before = crate::heap::stats().pages as u64;
    let snapshot = Snapshot::from_bytes(bytes, crate::arch::user::MACHINE, crc).expect("valid");
    let resumed = host.resume(snapshot, Resume::Lazy, true, false);
    let id = resumed.unwrap_or_else(|_| panic!("room for its files"));
    assert!(host.pending_pages(id) > Some(0), "some are pending");
    let held = (crate::heap::stats().pages as u64).saturating_sub(before) * FRAME_SIZE;
    assert!(held < 1 << 20, "{held} bytes more than the file it is from");
    assert!(has_files(&mut host, id));
    takes(&mut host, id, FILES + 4);
}

/// Megabytes of memory and of `/data` that [`copy_with_data`] shares.
const DATA: u64 = 4;

/// How a copy of a cell with files got its memory limit.
#[derive(Debug, Clone, Copy)]
enum LimitedAs {
    /// Its template had it.
    Template,
    /// The host gave it to the copy.
    Copy,
    /// The host gave it to a fork of the copy.
    Fork,
}

/// A copy of a template with [`DATA`] MiB of memory and as much in `/data`,
/// limited to `limit` bytes, which has written its memory, and writes a word in
/// each page of the file once it has the file `/go`.
fn copy_with_data(host: &mut Host, how: LimitedAs, limit: u64) -> u32 {
    let source = spawn(host, "scoped", &[b"write", b"4", b"/data", b"wait"]);
    until_said(host, source, b"ready\n");
    super::cells::step_until(host, "the source to wait", |h| h.asleep(source));
    let data = alloc::vec![7; (DATA << 20) as usize];
    assert!(host.write_file(source, b"/data", &data));
    let frames = limit / FRAME_SIZE;
    if let LimitedAs::Template = how {
        first_limit(host, source, frames);
    }
    assert!(host.freeze(source));
    let copy = host.spawn_from_template(source, true, false);
    let copy = copy.expect("a copy");
    // It looks for `/go`, then sleeps a while, again and again.
    let looks = |host: &mut Host, id| {
        super::cells::step_until(host, "the copy to look for its file", |h| h.asleep(id));
    };
    looks(host, copy);
    match how {
        LimitedAs::Template => copy,
        LimitedAs::Copy => {
            first_limit(host, copy, frames);
            copy
        }
        LimitedAs::Fork => {
            let fork = host.fork(copy, 1).expect("a fork")[0];
            first_limit(host, fork, frames);
            looks(host, fork);
            fork
        }
    }
}

/// Spec `isolation`, "A copy writes the files it got": it counts the
/// blocks as it writes them, whenever it got its limit, and past the limit the
/// write is refused.
fn a_copy_counts_the_file_data_it_writes() {
    // What has no room for half the file: a copy holds its memory besides, a
    // fork shares it with the copy, and the template holds both itself.
    for (how, tight) in [
        (LimitedAs::Template, None),
        (LimitedAs::Copy, Some(DATA + DATA / 2)),
        (LimitedAs::Fork, Some(DATA / 2)),
    ] {
        for limit in [Some(4 * DATA), tight].into_iter().flatten() {
            let fits = Some(limit) != tight;
            let step = alloc::format!("{how:?}, limit {limit}");
            let mut host = Host::new();
            let id = copy_with_data(&mut host, how, limit << 20);
            let count = |h: &mut Host| h.charged_frames(id).expect("live") * FRAME_SIZE;
            let (before, free) = (count(&mut host), memory::free_bytes());
            assert!(host.write_file(id, b"/go", b""));
            if !fits {
                host.run(|h| h.finished(id).is_some());
                let said = &host.finished(id).expect("ended").output;
                assert!(!said.ends_with(b"written\n"), "{step}: it has no room");
                continue;
            }
            until_said(&mut host, id, b"written\n");
            let took = free - memory::free_bytes();
            let more = count(&mut host) - before;
            assert!(took >= DATA << 20, "{step}: {took} bytes for its copies");
            assert!(
                took <= more + SLACK,
                "{step}: {more} counted of {took} taken"
            );
            assert!(host.write_file(id, b"/data", b""));
            let less = before + more - count(&mut host);
            assert!(
                less.abs_diff(DATA << 20) <= SLACK,
                "{step}: {less} given back"
            );
        }
    }
}

/// Spec `isolation`, "A copy is suspended with file data it did not write", or
/// that it did: it counts each block once, and what it empties
/// gives back what it counted.
fn a_suspended_copy_counts_its_file_data_once() {
    for (writes, after) in [(false, false), (true, false), (false, true)] {
        let step = alloc::format!("written before: {writes}, after: {after}");
        let mut host = Host::new();
        let mut id = copy_with_data(&mut host, LimitedAs::Copy, (4 * DATA) << 20);
        let count = |h: &mut Host, id| h.charged_heap(id).expect("live");
        if writes {
            assert!(host.write_file(id, b"/go", b""));
            until_said(&mut host, id, b"written\n");
        }
        let before = count(&mut host, id);
        let snapshot = host.suspend(id).expect("suspended");
        let resumed = host.resume(snapshot, Resume::Lazy, true, false);
        id = resumed.unwrap_or_else(|_| panic!("not resumed"));
        let back = count(&mut host, id);
        assert!(
            back.abs_diff(before) <= SLACK,
            "{step}: {before}, now {back}"
        );
        if after {
            assert!(host.write_file(id, b"/go", b""));
            until_said(&mut host, id, b"written\n");
            let more = count(&mut host, id) - back;
            assert!(more.abs_diff(DATA << 20) <= SLACK, "{step}: {more} more");
        }
        let wrote = u64::from(writes || after) * (DATA << 20);
        let full = count(&mut host, id);
        assert!(host.write_file(id, b"/data", b""));
        let less = full - count(&mut host, id);
        assert!(less.abs_diff(wrote) <= SLACK, "{step}: {less} given back");
    }
}

/// Spec `snapshots`, "A copy is suspended short of memory": wherever memory
/// runs out the copy is suspended or goes on, and the kernel stays within its
/// reserve (looked at as the test ends).
fn a_copy_short_of_memory_is_suspended_or_goes_on() {
    let mut host = Host::new();
    let mut id = copy_with_data(&mut host, LimitedAs::Copy, (4 * DATA) << 20);
    let mut tried = |keep: u64| {
        let snapshot = super::fork::short_of_frames(keep as usize, || host.suspend(id));
        aside_is_free();
        let done = snapshot.is_some();
        if let Some(snapshot) = snapshot {
            let resumed = host.resume(snapshot, Resume::Lazy, true, false);
            id = resumed.unwrap_or_else(|_| panic!("not resumed"));
        }
        let data = host.read_file(id, b"/data").expect("live");
        assert_eq!(data.map(|d| d.len() as u64), Ok(DATA << 20));
        done
    };
    // About the fewest frames free with which it is suspended: the pages the
    // heap keeps idle move it by a few.
    let (mut no, mut yes) = (0, 6 * (DATA << 20) / FRAME_SIZE);
    assert!(!tried(no) && tried(yes), "refused, and done");
    while yes - no > 1 {
        let keep = (no + yes) / 2;
        match tried(keep) {
            true => yes = keep,
            false => no = keep,
        }
    }
    for keep in no.saturating_sub(8)..yes + 8 {
        tried(keep);
    }
}

/// Spec `snapshots`, "A copy at its limit is resumed": beside a cell that took
/// all it could, with no more set aside than its files take as they come
/// back but for the note of them.
fn a_note_is_no_reason_to_refuse_a_resume() {
    for mode in [Resume::Lazy, Resume::Eager] {
        let mut host = Host::new();
        let mut id = copy_with_data(&mut host, LimitedAs::Copy, (6 * DATA) << 20);
        // Names until the note takes a frame that nothing else does.
        let mut names = 0;
        let (snapshot, aside) = loop {
            let snapshot = host.suspend(id).expect("suspended");
            let (note, aside) = host.noted_and_aside(id).expect("suspended");
            assert!(note <= 1, "{note} frames");
            if note == 1 {
                break (snapshot, aside);
            }
            names += 1;
            assert!(names < 200, "its note never took a frame");
            let resumed = host.resume(snapshot, Resume::Lazy, true, false);
            id = resumed.unwrap_or_else(|_| panic!("not resumed"));
            assert!(host.write_file(id, alloc::format!("/{names}").as_bytes(), b""));
        };
        let uses = host.charged_frames(id).expect("suspended");
        let limits = host.tree().get(id).expect("a cell").limits();
        let limited = |host: &mut Host, frames: u64| {
            let memory = frames * FRAME_SIZE;
            let limits = rhizo_cap::Limits { memory, ..limits };
            host.set_tree_limits(id, limits, rhizo_cap::Actor::Host)
        };
        assert!(limited(&mut host, uses - 1).is_err(), "less than it holds");
        // What it needs, less what the kernel's reserve gives, less the note.
        let needs = (snapshot.restore_room() - (64 << 10)).div_ceil(FRAME_SIZE) - 1;
        let limit = limits.memory / FRAME_SIZE - (aside - needs);
        assert!(limited(&mut host, limit).is_ok(), "it fits");
        assert_eq!(host.noted_and_aside(id), Some((1, needs)));
        let hog = refused_hog(&mut host, &[b"hold"]);
        let resumed = host.resume(snapshot, mode, true, false);
        id = resumed.unwrap_or_else(|_| panic!("a note refused it"));
        aside_is_free();
        assert!(host.kill(hog));
        assert!(host.kill(id));
    }
}

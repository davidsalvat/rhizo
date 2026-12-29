//! Cells of an image that stays loaded (design D7 of `add-images`).

use super::cells::{ended, spawn};
use super::density::memory_balance;
use super::sharing::{NOISE, until_asleep_with};
use super::*;
use crate::cell::{Start, test_image};

const MIB: u64 = 1 << 20;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(two_commands_of_an_image_share_no_frame),
    ktest_case!(a_start_given_up_gives_all_back),
];

/// A template with the program `/bin/scoped` and 1 MiB in `/data`.
fn image(host: &mut Host) -> u32 {
    let id = spawn(host, "idle", &[]);
    host.run(|h| h.asleep(id));
    assert!(host.write_file(id, b"/bin/scoped", test_image("scoped")));
    assert!(host.write_file(id, b"/data", &alloc::vec![7; 1 << 20]));
    assert!(host.freeze(id));
    id
}

fn start(host: &mut Host, image: u32, memory: u64) -> Start {
    let argv = ["scoped", "write", "1", "/data"].map(|w| w.as_bytes().to_vec());
    let env = Vec::from([b"PATH=/no:/bin".to_vec()]);
    let files = host.image_files(image).expect("a template");
    Start::new(files, argv.to_vec(), env, memory).expect("a number")
}

/// Two commands of one image, which nobody published, run in domains of their
/// own on frames of their own. Once the image was dropped and one of them
/// ended, every write of the other to its files still copies (spec `images`,
/// "An image stays loaded").
fn two_commands_of_an_image_share_no_frame() {
    let mut host = Host::new();
    let image = image(&mut host);
    let [a, b] = [0; 2].map(|_| {
        let mut start = start(&mut host, image, u64::MAX);
        assert_eq!(start.part(u64::MAX).ok(), Some(false));
        start.finish(&mut host).expect("a cell")
    });
    for id in [a, b] {
        until_asleep_with(&mut host, id, b"ready\n");
    }
    assert_ne!(host.domain(a), host.domain(b));
    // Its headers, its code and the memory it mapped.
    for page in [0x20_0000, 0x20_1000, rhizo_cell::MMAP_BASE] {
        let [a, b] = [a, b].map(|id| host.frame_of(id, page));
        assert!(a.is_some() && b.is_some() && a != b, "{page:#x}");
    }
    assert!(host.drop_template(image));
    assert!(host.kill(b), "b ends before a writes");
    let free = memory::free_bytes();
    assert!(host.wake(a));
    until_asleep_with(&mut host, a, b"ready\nwritten\n");
    let copied = free.saturating_sub(memory::free_bytes());
    assert!((MIB..MIB + NOISE).contains(&copied), "{copied} bytes");
    assert!(host.wake(a));
    host.run(|h| h.finished(a).is_some());
    let said = "ready\nwritten\n".into();
    assert_eq!(ended(&host, a), (Ending::Exit(0), said));
}

/// A command given up after any step, as when the host that asked is gone,
/// leaves nothing behind; nor does one that takes more than its cell may,
/// which is refused before there is a cell.
fn a_start_given_up_gives_all_back() {
    let mut host = Host::new();
    let image = image(&mut host);
    drop(start(&mut host, image, u64::MAX)); // what the kernel keeps from then on
    let before = memory_balance();
    let mut large = start(&mut host, image, 2 * FRAME_SIZE);
    assert!(large.part(u64::MAX).is_err());
    drop(large);
    assert_eq!(memory_balance(), before, "refused for its limit");
    for steps in 1.. {
        let mut start = start(&mut host, image, u64::MAX);
        let left = (0..steps).all(|_| start.part(0).expect("it starts"));
        drop(start);
        assert_eq!(memory_balance(), before, "after {steps} steps");
        if !left {
            assert!(steps > 3, "two names and the pieces: {steps}");
            return;
        }
    }
}

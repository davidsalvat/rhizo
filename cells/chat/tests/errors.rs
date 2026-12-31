//! Error texts (`rhizo_chat::errors`) against the C library of the host.

use rhizo_chat::errors::{text, words};
use std::io;

/// The table holds glibc's words, so on a host with glibc each number reads
/// as the system says it, those outside the table too.
#[cfg(target_env = "gnu")]
#[test]
fn the_words_are_those_of_glibc() {
    for errno in 1..=133 {
        let system = io::Error::from_raw_os_error(errno).to_string();
        assert_eq!(format!("{} (os error {errno})", words(errno)), system);
    }
}

#[test]
fn an_error_reads_as_in_python() {
    let refused = io::Error::from_raw_os_error(111);
    assert_eq!(text(&refused), "[Errno 111] Connection refused");
    let quota = io::Error::from_raw_os_error(122);
    assert_eq!(text(&quota), "[Errno 122] Disk quota exceeded");
    assert_eq!(text(&io::Error::other("no reply")), "no reply");
}

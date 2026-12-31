//! Errors in the words Python and the C library of most Linux systems use.
//! The program is linked with musl, whose words differ for some.

use std::io;

/// Where musl's words differ, of the errors that files, sockets and the
/// kernel's replies give.
const WORDS: [(i32, &str); 20] = [
    (5, "Input/output error"),
    (12, "Cannot allocate memory"),
    (16, "Device or resource busy"),
    (18, "Invalid cross-device link"),
    (24, "Too many open files"),
    (34, "Numerical result out of range"),
    (36, "File name too long"),
    (40, "Too many levels of symbolic links"),
    (75, "Value too large for defined data type"),
    (90, "Message too long"),
    (95, "Operation not supported"),
    (98, "Address already in use"),
    (99, "Cannot assign requested address"),
    (101, "Network is unreachable"),
    (103, "Software caused connection abort"),
    (107, "Transport endpoint is not connected"),
    (108, "Cannot send after transport endpoint shutdown"),
    (110, "Connection timed out"),
    (113, "No route to host"),
    (122, "Disk quota exceeded"),
];

/// Error number `errno` in words.
pub fn words(errno: i32) -> String {
    if let Some((_, words)) = WORDS.iter().find(|(n, _)| *n == errno) {
        return (*words).into();
    }
    let mut words = io::Error::from_raw_os_error(errno).to_string();
    words.truncate(words.rfind(" (os error").unwrap_or(words.len()));
    words
}

/// `e` as Python writes an `OSError`.
pub fn text(e: &io::Error) -> String {
    match e.raw_os_error() {
        Some(n) => format!("[Errno {n}] {}", words(n)),
        None => e.to_string(),
    }
}

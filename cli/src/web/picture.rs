//! Pictures that a task made, which its answers show (design D3 of
//! `draw-answers`): known by their bytes, whatever their names say.

use super::files::{Ask, whole};

/// Most bytes of one, and most pixels of a side.
const MAX_BYTES: usize = 4 << 20;
const MAX_SIDE: u32 = 4096;

/// The type and the bytes of the picture `path` in the first of `cells` that
/// has such a file, or why it is not shown.
pub fn read(ask: Ask, cells: &[u32], path: &[u8]) -> Result<(&'static str, Vec<u8>), String> {
    let mut found = Err("it has no cell".into());
    for &cell in cells {
        found = whole(ask, cell, path, MAX_BYTES + 1);
        if found.is_ok() {
            break;
        }
    }
    let bytes = found?;
    if bytes.len() > MAX_BYTES {
        return Err("it is larger than 4 MiB".into());
    }
    let (kind, wide, high) = of(&bytes).ok_or("it is no PNG, JPEG, GIF or WebP")?;
    match wide.max(high) <= MAX_SIDE {
        true => Ok((kind, bytes)),
        false => Err(format!("it is larger than {MAX_SIDE} pixels a side")),
    }
}

/// What picture `bytes` are, and how wide and high.
fn of(bytes: &[u8]) -> Option<(&'static str, u32, u32)> {
    let little = |at: usize, n: usize| {
        let bytes = bytes.get(at..at + n)?;
        Some(
            bytes
                .iter()
                .rev()
                .fold(0, |all, b| all << 8 | u32::from(*b)),
        )
    };
    let big = |at: usize, n: usize| {
        let bytes = bytes.get(at..at + n)?;
        Some(bytes.iter().fold(0, |all, b| all << 8 | u32::from(*b)))
    };
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") {
        return Some(("image/png", big(16, 4)?, big(20, 4)?));
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some(("image/gif", little(6, 2)?, little(8, 2)?));
    }
    if bytes.starts_with(b"RIFF") && bytes.get(8..12)? == b"WEBP" {
        let (wide, high) = match bytes.get(12..16)? {
            b"VP8 " => (little(26, 2)? & 0x3fff, little(28, 2)? & 0x3fff),
            b"VP8L" => {
                let sides = little(21, 4)?;
                ((sides & 0x3fff) + 1, (sides >> 14 & 0x3fff) + 1)
            }
            b"VP8X" => (little(24, 3)? + 1, little(27, 3)? + 1),
            _ => return None,
        };
        return Some(("image/webp", wide, high));
    }
    if !bytes.starts_with(b"\xff\xd8\xff") {
        return None;
    }
    // Segments with their lengths, up to the one that says the sides.
    let mut at = 2;
    loop {
        match (big(at, 1)?, big(at + 1, 1)?) {
            (0xff, 0xff) => at += 1,
            (0xff, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf) => {
                return Some(("image/jpeg", big(at + 7, 2)?, big(at + 5, 2)?));
            }
            (0xff, _) => at += 2 + big(at + 2, 2)? as usize,
            _ => return None,
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::super::files::tests::kernel;
    use super::*;
    use rhizo_control::Request;

    /// The beginning of a PNG of these sides.
    fn png(wide: u32, high: u32) -> Vec<u8> {
        let sides = [wide.to_be_bytes(), high.to_be_bytes()].concat();
        [b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".as_slice(), &sides].concat()
    }

    /// Spec `drawn-answers`, "Pictures of the task".
    #[test]
    fn a_picture_is_known_by_its_bytes() {
        let webp =
            |kind: &[u8], rest: &[u8]| [b"RIFF\0\0\0\0WEBP", kind, b"\0\0\0\0", rest].concat();
        for (bytes, is) in [
            (png(640, 480), Some(("image/png", 640, 480))),
            (
                b"GIF89a\x80\x02\xe0\x01".to_vec(),
                Some(("image/gif", 640, 480)),
            ),
            (
                b"\xff\xd8\xff\xe0\0\x04ab\xff\xff\xc2\0\x0b\x08\x01\xe0\x02\x80".to_vec(),
                Some(("image/jpeg", 640, 480)),
            ),
            (
                webp(b"VP8 ", b"\0\0\0\x9d\x01\x2a\x80\x02\xe0\x01"),
                Some(("image/webp", 640, 480)),
            ),
            (
                webp(b"VP8L", b"\x2f\x7f\xc2\x77\0"),
                Some(("image/webp", 640, 480)),
            ),
            (
                webp(b"VP8X", b"\0\0\0\0\x7f\x02\0\xdf\x01\0"),
                Some(("image/webp", 640, 480)),
            ),
            (b"<svg onload='alert(1)'></svg>".to_vec(), None),
            (b"<!doctype html>".to_vec(), None),
            (b"\xff\xd8\xff\xe0\0\0".to_vec(), None),
            (b"\xff\xd8\xff\xe0\xff\xff".to_vec(), None),
            (Vec::new(), None),
        ] {
            assert_eq!(of(&bytes), is, "{bytes:?}");
        }
    }

    /// One cut short anywhere is none, or the same.
    #[test]
    fn a_part_of_a_picture_stops_nothing() {
        let whole = b"\xff\xd8\xff\xe0\0\x04ab\xff\xc2\0\x0b\x08\x01\xe0\x02\x80";
        for end in 0..whole.len() {
            assert_eq!(of(&whole[..end]), None);
        }
    }

    #[test]
    fn one_that_is_too_large_or_missing_is_not_shown() {
        let large = [png(9, 9), vec![0; MAX_BYTES]].concat();
        let files = [
            ("/a.png", &png(4096, 9)[..]),
            ("/wide", &png(9, 4097)),
            ("/large", &large),
        ];
        let mut cell = kernel(&files);
        let mut read = |path: &str| read(&mut cell, &[7], path.as_bytes()).map(|(kind, _)| kind);
        assert_eq!(read("/a.png"), Ok("image/png"));
        assert!(read("/wide").unwrap_err().contains("4096 pixels"));
        assert!(read("/large").unwrap_err().contains("4 MiB"));
        assert!(read("/none").is_err());
    }

    /// The tools' cell is asked first, then the agent's.
    #[test]
    fn the_first_cell_that_has_it_gives_it() {
        let mut tools = kernel(&[("/a", &png(1, 1)), ("/c", &png(4, 4))]);
        let mut agent = kernel(&[("/a", &png(2, 2)), ("/b", &png(3, 3))]);
        let ask = &mut |r: &_| match r {
            Request::ReadFile {
                cell: 8,
                path,
                at,
                len,
            } => tools(&Request::ReadFile {
                cell: 7,
                path: path.clone(),
                at: *at,
                len: *len,
            }),
            _ => agent(r),
        };
        assert_eq!(read(ask, &[8, 7], b"/a").unwrap().1, png(1, 1));
        assert_eq!(read(ask, &[8, 7], b"/b").unwrap().1, png(3, 3));
        // Nor is any other cell's shown.
        assert!(read(ask, &[7], b"/c").is_err());
    }
}

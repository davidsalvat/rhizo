//! The file with the key of a VM's broker link (design D2 of
//! `authenticate-broker-link`): 64 hexadecimal digits and a newline, for
//! its user alone.

use rhizo_accel::greet::Key;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// Bytes of the file.
const LEN: usize = 65;

/// Makes a new key and writes it to `path`.
pub fn create(path: &Path) -> Result<Key, String> {
    let key = Key(crate::keys::random()?);
    crate::private::write(path, format!("{}\n", super::hex(&key.0)).as_bytes())?;
    Ok(key)
}

/// The key in `path`; refused if its group or others can read it, or if it
/// holds anything else. No error shows what it holds.
pub fn read(path: &Path) -> Result<Key, String> {
    let cannot = |e| format!("cannot read {}: {e}", path.display());
    let file = std::fs::File::open(path).map_err(cannot)?;
    if file.metadata().map_err(cannot)?.permissions().mode() & 0o077 != 0 {
        return Err(format!(
            "{}: others can read this key; make it yours alone (chmod 600)",
            path.display()
        ));
    }
    let mut text = Vec::new();
    file.take(LEN as u64 + 1)
        .read_to_end(&mut text)
        .map_err(cannot)?;
    let mut key = [0; 32];
    let digits = text.strip_suffix(b"\n").unwrap_or(&text);
    let digit = |b: u8| (b as char).to_digit(16);
    let whole = digits.len() == 64
        && key.iter_mut().zip(digits.chunks(2)).all(|(k, d)| {
            digit(d[0])
                .zip(digit(d[1]))
                .map(|(h, l)| *k = (h << 4 | l) as u8)
                .is_some()
        });
    if !whole {
        return Err(format!("{}: not a key", path.display()));
    }
    Ok(Key(key))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Spec `control-plane`, "A key file others can read"; what `create`
    /// writes is read back.
    #[test]
    fn a_key_file_is_its_users_alone() {
        let dir = std::env::temp_dir().join(format!("rhizo-key-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("broker.key");
        let key = create(&path).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        assert_eq!(read(&path).unwrap().0, key.0);
        assert_ne!(create(&path).unwrap().0, key.0, "a new key each time");
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        let why = read(&path).unwrap_err();
        assert!(
            why.contains("others can read") && !why.contains(text.trim()),
            "{why}"
        );
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        for bad in [
            "",
            "00",
            &format!("{}g\n", &text[..63]),
            &format!("{text}0"),
        ] {
            std::fs::write(&path, bad).unwrap();
            let why = read(&path).unwrap_err();
            assert!(why.ends_with("not a key"), "{why}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

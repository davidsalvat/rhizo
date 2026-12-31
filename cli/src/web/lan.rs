//! What `rhizo web --lan` needs besides (design D5 of `add-web-chat`): the
//! address it may take, its certificate, and its password with the tries of
//! it.

use super::lock;
use crate::{keys, module, private};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// Whether `ip` is of a local network: 10/8, 172.16/12 or 192.168/16.
pub fn local(ip: Ipv4Addr) -> bool {
    ip.is_private()
}

/// Refuses to serve on `at` unless it is one of this host's `own` addresses,
/// of a local network.
pub fn may_serve(at: Ipv4Addr, own: &[Ipv4Addr]) -> Result<(), String> {
    let could: Vec<_> = own.iter().filter(|ip| local(**ip)).collect();
    if could.contains(&&at) {
        return Ok(());
    }
    let could: Vec<_> = could.iter().map(|ip| ip.to_string()).collect();
    Err(match &could[..] {
        [] => "--lan needs an address of this host in a local network, and it has none".into(),
        _ => format!(
            "--lan cannot take {at}: it takes an address of this host in a local network, \
             which are {}",
            could.join(", ")
        ),
    })
}

/// How long a certificate is valid.
const VALID: Duration = Duration::from_secs(365 * 24 * 60 * 60);
/// How long before now it begins: a device's clock may be behind.
const BEFORE: Duration = Duration::from_secs(24 * 60 * 60);

/// The certificate of the page on a local network, with its key.
pub struct Certificate {
    pub config: Arc<ServerConfig>,
    #[cfg(test)]
    pub der: Vec<u8>,
    /// Its SHA-256, as browsers show it.
    pub fingerprint: String,
}

/// The certificate in `path` for `at`, or a new one, kept there, if there is
/// none or it is not valid `now`.
pub fn certificate(path: &Path, at: Ipv4Addr, now: SystemTime) -> Result<Certificate, String> {
    if let Some(kept) = std::fs::read(path).ok().and_then(|of| kept(&of, at, now)) {
        return Ok(kept);
    }
    let failed = |e: rcgen::Error| format!("cannot make a certificate: {e}");
    let since = now
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(|_| "this host's clock is before 1970")?;
    let begin = rcgen::date_time_ymd(1970, 1, 1);
    let mut of = rcgen::CertificateParams::new([at.to_string()]).map_err(failed)?;
    of.not_before = begin + since.saturating_sub(BEFORE);
    of.not_after = begin + since + VALID;
    of.distinguished_name = rcgen::DistinguishedName::new();
    (of.distinguished_name).push(rcgen::DnType::CommonName, "rhizo web");
    of.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
    let key = rcgen::KeyPair::generate().map_err(failed)?;
    let made = of.self_signed(&key).map_err(failed)?;
    let (made, key) = (made.der().to_vec(), key.serialize_der());
    let text = json!({
        "address": at.to_string(),
        "until": (since + VALID).as_secs(),
        "certificate": module::hex(&made),
        "key": module::hex(&key),
    });
    private::write(path, text.to_string().as_bytes())?;
    ready(made, key)
}

/// The certificate that `bytes` hold, if it is for `at` and valid `now`.
fn kept(bytes: &[u8], at: Ipv4Addr, now: SystemTime) -> Option<Certificate> {
    let of: Value = serde_json::from_slice(bytes).ok()?;
    let until = SystemTime::UNIX_EPOCH + Duration::from_secs(of["until"].as_u64()?);
    if of["address"].as_str()? != at.to_string() || until <= now {
        return None;
    }
    let bytes = |name: &str| {
        let digits = of[name].as_str()?.as_bytes().chunks(2);
        let byte = |d: &[u8]| u8::from_str_radix(std::str::from_utf8(d).ok()?, 16).ok();
        digits.map(byte).collect::<Option<Vec<u8>>>()
    };
    ready(bytes("certificate")?, bytes("key")?).ok()
}

fn ready(certificate: Vec<u8>, key: Vec<u8>) -> Result<Certificate, String> {
    let digest = Sha256::digest(&certificate);
    let pairs: Vec<_> = digest.iter().map(|b| format!("{b:02X}")).collect();
    // As `rhizo proxy` does, and what that means here is in the design.
    #[allow(deprecated, reason = "ring has no post-quantum key exchange")]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    #[cfg(test)]
    let der = certificate.clone();
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .and_then(|config| {
            config.with_no_client_auth().with_single_cert(
                vec![CertificateDer::from(certificate)],
                PrivatePkcs8KeyDer::from(key).into(),
            )
        })
        .map_err(|e| format!("cannot use the certificate: {e}"))?;
    Ok(Certificate {
        config: Arc::new(config),
        #[cfg(test)]
        der,
        fingerprint: pairs.join(":"),
    })
}

/// The letters of a password: none looks like another.
const LETTERS: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";
/// Most wrong ones in [`MINUTE`] from an address, and from all.
const MAX_WRONG: usize = 5;
const MAX_ALL_WRONG: usize = 30;
const MINUTE: Duration = Duration::from_secs(60);

/// The password of one start, by its digest, and the wrong ones given of late.
pub struct Password {
    digest: super::door::Digest,
    wrong: Mutex<Wrong>,
}

#[derive(Default)]
struct Wrong {
    of_late: Vec<(Instant, Ipv4Addr)>,
    /// Some were refused since the last one looked at.
    refused: bool,
}

/// What became of a try.
#[derive(Debug, PartialEq, Eq)]
pub enum Tried {
    Right,
    Wrong,
    /// Not looked at: there were too many wrong ones. Whether it is the
    /// `first` since one was, as only that one is written down.
    Refused {
        first: bool,
    },
}

impl Password {
    /// A new one of 80 random bits, and how it is written.
    pub fn new() -> Result<(Self, String), String> {
        let random: [u8; 16] = keys::random()?;
        let letters: Vec<u8> = random.iter().map(|b| LETTERS[*b as usize % 32]).collect();
        let groups: Vec<_> = letters.chunks(4).map(String::from_utf8_lossy).collect();
        let shown = groups.join("-");
        let password = Password {
            digest: digest(&shown),
            wrong: Mutex::default(),
        };
        Ok((password, shown))
    }

    /// What `given` from `ip` is. Tries at once are looked at one by one.
    pub fn tried(&self, ip: Ipv4Addr, given: &str, now: Instant) -> Tried {
        let mut wrong = lock(&self.wrong);
        (wrong.of_late).retain(|(at, _)| now.saturating_duration_since(*at) < MINUTE);
        let of = wrong.of_late.iter().filter(|(_, by)| *by == ip).count();
        if of >= MAX_WRONG || wrong.of_late.len() >= MAX_ALL_WRONG {
            let first = !std::mem::replace(&mut wrong.refused, true);
            return Tried::Refused { first };
        }
        wrong.refused = false;
        if digest(given) == self.digest {
            return Tried::Right;
        }
        wrong.of_late.push((now, ip));
        Tried::Wrong
    }
}

/// The digest of a password however it was typed: with or without its
/// hyphens, in capitals, and with letters it does not have for the digits
/// they look like.
fn digest(password: &str) -> super::door::Digest {
    let typed = password.chars().filter(|c| c.is_alphanumeric());
    let typed = typed.map(|c| match c.to_ascii_lowercase() {
        'o' => '0',
        'i' | 'l' => '1',
        c => c,
    });
    Sha256::digest(typed.collect::<String>()).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 5);

    /// Spec `web-chat`, "Addresses refused".
    #[test]
    fn only_a_local_address_of_this_host_is_served() {
        let public = Ipv4Addr::new(203, 0, 113, 7);
        let other = Ipv4Addr::new(10, 1, 2, 3);
        let own = [public, AT, other, Ipv4Addr::new(100, 64, 0, 1)];
        assert_eq!(may_serve(AT, &own), Ok(()));
        for wrong in [
            Ipv4Addr::UNSPECIFIED,
            Ipv4Addr::LOCALHOST,
            public,
            own[3],
            Ipv4Addr::new(192, 168, 1, 6),
        ] {
            let why = may_serve(wrong, &own).unwrap_err();
            assert!(why.ends_with("which are 192.168.1.5, 10.1.2.3"), "{why}");
        }
        let none = may_serve(public, &own[..1]).unwrap_err();
        assert!(none.contains("it has none"), "{none}");
        // The ends of the ranges.
        for (ip, is) in [
            ([10, 0, 0, 0], true),
            ([10, 255, 255, 255], true),
            ([11, 0, 0, 0], false),
            ([172, 15, 255, 255], false),
            ([172, 16, 0, 0], true),
            ([172, 31, 255, 255], true),
            ([172, 32, 0, 0], false),
            ([192, 168, 0, 0], true),
            ([192, 169, 0, 0], false),
            ([169, 254, 1, 1], false),
        ] {
            assert_eq!(local(ip.into()), is, "{ip:?}");
        }
    }

    /// Spec `web-chat`, "The local network only when asked": the same from one
    /// start to the next, while it is valid and the address is the same.
    #[test]
    fn a_certificate_is_kept() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("rhizo-lan-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("web.certificate");
        let now = SystemTime::now();
        let made = |at, now| certificate(&path, at, now).unwrap().fingerprint;
        let first = made(AT, now);
        assert_eq!(first.len(), 32 * 3 - 1);
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(made(AT, now + VALID / 2), first);
        let second = made(AT, now + VALID);
        assert_ne!(second, first);
        let third = made(Ipv4Addr::new(10, 0, 0, 1), now + VALID);
        assert_ne!(third, second);
        for broken in [
            "",
            "{}",
            "[1]",
            r#"{"address":"10.0.0.1","until":99999999999}"#,
        ] {
            std::fs::write(&path, broken).unwrap();
            assert_ne!(made(Ipv4Addr::new(10, 0, 0, 1), now), third, "{broken}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A browser that trusts it finds the address it went to in it, and no
    /// other.
    #[test]
    fn a_certificate_is_for_its_address() {
        let path = std::env::temp_dir().join(format!("rhizo-lan-at-{}", std::process::id()));
        // Made and then read from the file.
        for _ in 0..2 {
            let server = certificate(&path, AT, SystemTime::now()).unwrap();
            for (at, is) in [(AT, true), (Ipv4Addr::new(192, 168, 1, 6), false)] {
                let mut roots = rustls::RootCertStore::empty();
                roots.add(server.der.clone().into()).unwrap();
                let provider = Arc::clone(server.config.crypto_provider());
                let client = rustls::ClientConfig::builder_with_provider(provider)
                    .with_safe_default_protocol_versions()
                    .unwrap()
                    .with_root_certificates(roots)
                    .with_no_client_auth();
                let name = std::net::IpAddr::from(at).into();
                let mut client = rustls::ClientConnection::new(Arc::new(client), name).unwrap();
                let mut to = rustls::ServerConnection::new(Arc::clone(&server.config)).unwrap();
                let mut took = Ok(());
                while took.is_ok() && (client.is_handshaking() || to.is_handshaking()) {
                    let (mut there, mut back) = (Vec::new(), Vec::new());
                    client.write_tls(&mut there).unwrap();
                    to.read_tls(&mut &there[..]).unwrap();
                    to.process_new_packets().unwrap();
                    to.write_tls(&mut back).unwrap();
                    client.read_tls(&mut &back[..]).unwrap();
                    took = client.process_new_packets().map(drop);
                }
                assert_eq!(took.is_ok(), is, "{at}: {took:?}");
            }
        }
        std::fs::remove_file(&path).unwrap();
    }

    /// Spec `web-chat`, "Guessing".
    #[test]
    fn tries_are_limited() {
        let (password, shown) = Password::new().unwrap();
        assert_eq!(shown.len(), 19);
        assert_ne!(Password::new().unwrap().1, shown);
        let now = Instant::now();
        let other = Ipv4Addr::new(192, 168, 1, 9);
        let typed = shown.to_uppercase().replace('-', " ").replace('0', "O");
        for right in [&shown, &typed.replace('1', "l")] {
            assert_eq!(password.tried(AT, right, now), Tried::Right);
        }
        for wrong in ["", &shown[1..], "0000", "-", "\u{e9}"] {
            assert_eq!(password.tried(AT, wrong, now), Tried::Wrong);
        }
        // The right one too, and no other address is held up.
        for first in [true, false, false] {
            assert_eq!(password.tried(AT, &shown, now), Tried::Refused { first });
        }
        assert_eq!(password.tried(other, &shown, now), Tried::Right);
        let later = now + MINUTE;
        assert_eq!(password.tried(AT, &shown, later), Tried::Right);
        // Nor do the refused ones make it longer; all together have a limit.
        for i in 0..MAX_ALL_WRONG as u8 {
            let from = Ipv4Addr::new(10, 0, 0, i);
            assert_eq!(password.tried(from, "x", later), Tried::Wrong);
        }
        let refused = Tried::Refused { first: true };
        assert_eq!(password.tried(other, &shown, later), refused);
        assert_eq!(password.tried(other, &shown, later + MINUTE), Tried::Right);
    }
}

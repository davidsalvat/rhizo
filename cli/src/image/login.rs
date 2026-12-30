//! `rhizo registry`: what a registry that is not for everybody is asked with
//! (design D5 of `add-images`). Only [`super::pull`] and the check of a login
//! read it: no process that reads an image, no VM and no log gets it.

use super::name::registry;
use super::registry::Registry;
use crate::state::Dir;
use crate::{audit, keys, module, private, proxy, shown};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::{fs, io};

/// What `rhizo registry` is to do, for a registry as [`registry`] has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Do {
    Login { at: String, user: String },
    Logout(String),
    Ls,
}

/// A user and a password or token, never shown: it has no `Debug`.
#[derive(Clone, Deserialize, Serialize)]
pub struct Credential {
    user: String,
    secret: String,
}

impl Credential {
    /// The value of an `Authorization` header.
    pub fn basic(&self) -> String {
        let both = format!("{}:{}", self.user, self.secret);
        format!("Basic {}", module::base64_encode(both.as_bytes()))
    }
}

/// By registry.
type Credentials = BTreeMap<String, Credential>;

pub fn parse(args: &[String]) -> Result<Do, String> {
    let words: Vec<_> = args.iter().map(String::as_str).collect();
    match words[..] {
        ["ls"] => Ok(Do::Ls),
        ["logout", at] => Ok(Do::Logout(registry(at)?)),
        ["login", at, "--user", user] | ["login", "--user", user, at] => {
            // The header has one between the two.
            if user.is_empty() || user.contains(':') || user.contains(char::is_control) {
                return Err("--user: a name without `:`".into());
            }
            let (at, user) = (registry(at)?, user.into());
            Ok(Do::Login { at, user })
        }
        _ => Err(
            "usage: rhizo registry login <registry> --user <name>, rhizo registry logout \
                  <registry>, or rhizo registry ls"
                .into(),
        ),
    }
}

pub fn run(dir: &Dir, what: Do) -> Result<(), String> {
    match what {
        Do::Login { at, user } => {
            let secret = keys::read_passphrase(&format!("Password or token of {user} at {at}: "))?;
            let agent = proxy::direct(&proxy::roots(&proxy::Config::default())?)?;
            login(dir, &at, Credential { user, secret }, agent)?;
            let file = file(dir);
            println!(
                "{at} is asked with it from now on; it is in {}, as it is",
                file.display()
            );
        }
        Do::Logout(at) => match change(dir, |all| all.remove(&at))? {
            Some(_) => println!("{at} is asked with nothing from now on"),
            None => return Err(format!("{at}: no login here")),
        },
        Do::Ls => {
            for (at, credential) in all(dir)? {
                println!(
                    "{}  {}",
                    shown(at.as_bytes()),
                    shown(credential.user.as_bytes())
                );
            }
        }
    }
    Ok(())
}

/// Keeps `credential` for registry `at`, if that takes it.
fn login(dir: &Dir, at: &str, credential: Credential, agent: ureq::Agent) -> Result<(), String> {
    if credential.secret.is_empty() || credential.secret.contains(char::is_control) {
        return Err("a password or token is one line of text".into());
    }
    let mut asked = Registry::new(agent, at, "", Some(credential.clone()));
    asked.check().map_err(|e| format!("{at}: {e}"))?;
    change(dir, |all| all.insert(at.into(), credential))?;
    Ok(())
}

/// What registry `at` is asked with.
pub fn of(dir: &Dir, at: &str) -> Result<Option<Credential>, String> {
    Ok(all(dir)?.remove(at))
}

fn file(dir: &Dir) -> PathBuf {
    dir.0.join("registries.json")
}

fn all(dir: &Dir) -> Result<Credentials, String> {
    let at = file(dir);
    match fs::read(&at) {
        // An error of the reader's could quote a secret.
        Ok(text) => serde_json::from_slice(&text)
            .map_err(|_| format!("{}: is not what `rhizo registry login` wrote", at.display())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Credentials::new()),
        Err(e) => Err(format!("cannot read {}: {e}", at.display())),
    }
}

/// Changes them, for their owner alone to read.
fn change<T>(dir: &Dir, how: impl FnOnce(&mut Credentials) -> T) -> Result<T, String> {
    // Two logins at once each keep the other's.
    let _held = audit::locked(&super::ask::images(dir)?.0)?;
    let mut all = all(dir)?;
    let out = how(&mut all);
    let text = serde_json::to_vec(&all).map_err(|_| "cannot be written")?;
    private::write(&file(dir), &text)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::name::Name;
    use crate::image::pull::{pull, tests::serve};
    use crate::proxy::tests::{Answer, client, temp};
    use std::os::unix::fs::PermissionsExt;
    use std::sync::{Arc, Mutex};

    const SECRET: &str = "s3cret:with one";
    /// `me:s3cret:with one`.
    const BASIC: &str = "Basic bWU6czNjcmV0OndpdGggb25l";
    type Heads = Arc<Mutex<Vec<String>>>;

    /// A host that keeps the heads of its requests and answers as `answer`
    /// says for its port, the path and the credential.
    fn host(answer: impl Fn(u16, &str, &str) -> Answer + Send + Sync + 'static) -> (u16, Heads) {
        let heads = Heads::default();
        let kept = Arc::clone(&heads);
        let port = serve(move |port, head| {
            kept.lock().unwrap().push(head.into());
            let auth = head.lines().find_map(|l| {
                l.split_once(": ")
                    .filter(|(k, _)| k.eq_ignore_ascii_case("authorization"))
            });
            answer(
                port,
                head.split(' ').nth(1).unwrap(),
                auth.map_or("", |(_, v)| v),
            )
        });
        (port, heads)
    }

    fn wants(how: String) -> Answer {
        (401, vec![("WWW-Authenticate".into(), how)], vec![])
    }

    fn found(bytes: &[u8]) -> Answer {
        (200, vec![], bytes.to_vec())
    }

    fn me(secret: &str) -> Credential {
        let [user, secret] = ["me", secret].map(String::from);
        Credential { user, secret }
    }

    fn whole(dir: &Dir) -> String {
        let mut out = String::new();
        let mut dirs = vec![dir.0.clone()];
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                match path.is_dir() {
                    true => dirs.push(path),
                    false if path.ends_with("registries.json") => {}
                    false => out += &String::from_utf8_lossy(&fs::read(path).unwrap()),
                }
            }
        }
        out
    }

    /// The registry's token service gets the credential and the registry the
    /// token it gave. Whoever holds the layers, and whatever else a manifest
    /// or a redirect names, gets neither; nor does anything the host keeps.
    #[test]
    fn a_credential_goes_to_its_registry_alone() {
        let (files, to_files) = host(|_, _, _| found(b"no layer"));
        let (service, to_service) = host(|_, _, auth| match auth {
            BASIC => found(br#"{"token":"t0ken"}"#),
            "" => found(br#"{"token":"anybody"}"#),
            _ => (401, vec![], vec![]),
        });
        let (port, to_registry) = host(move |_, path, auth| {
            let digest = format!("sha256:{}", "ab".repeat(32));
            match (auth, path) {
                ("Bearer t0ken", "/v2/") => found(b"{}"),
                ("Bearer t0ken", path) if path.contains("/blobs/") => {
                    let to = format!("https://localhost:{files}/x");
                    (307, vec![("Location".into(), to)], vec![])
                }
                ("Bearer t0ken", _) => found(
                    format!(r#"{{"config":{{"digest":"{digest}","size":8}},"layers":[]}}"#)
                        .as_bytes(),
                ),
                ("Bearer anybody", _) => (403, vec![], vec![]),
                _ => wants(format!(
                    r#"Bearer realm="https://127.0.0.1:{service}/token""#
                )),
            }
        });
        let dir = Dir(temp("login"));
        let at = format!("127.0.0.1:{port}");
        let name = Name::parse(&format!("{at}/a:1")).unwrap();
        let nobody = pull(&dir, &name, "amd64", client()).unwrap_err();
        assert_eq!(
            nobody,
            "is not there, or not for everybody: `rhizo registry login`"
        );
        let wrong = login(&dir, &at, me("wr0ng"), client()).unwrap_err();
        assert_eq!(wrong, format!("{at}: its token service answered 401"));
        assert!(
            of(&dir, &at).unwrap().is_none(),
            "kept only once it was taken"
        );
        login(&dir, &at, me(SECRET), client()).unwrap();
        let mode = fs::metadata(file(&dir)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        // Another registry's name for the same host is another registry.
        for other in ["localhost", "docker.io"] {
            assert!(of(&dir, other).unwrap().is_none());
        }

        to_service.lock().unwrap().clear();
        let why = pull(&dir, &name, "amd64", client()).unwrap_err();
        assert!(why.ends_with("is not what its digest names"), "{why}");
        let [files, service, registry] =
            [to_files, to_service, to_registry].map(|heads| heads.lock().unwrap().clone());
        let secret = &BASIC["Basic ".len()..];
        assert_eq!(files.len(), 1);
        for head in files {
            let head = head.to_lowercase();
            assert!(
                !head.contains("authorization") && !head.contains("t0ken"),
                "{head}"
            );
        }
        assert!(service.iter().all(|head| head.contains(secret)) && service.len() == 1);
        assert!(
            registry.iter().all(|head| !head.contains(secret)),
            "it takes tokens"
        );
        for text in [whole(&dir), why, wrong, nobody] {
            for kept in ["s3cret", secret, "t0ken"] {
                assert!(!text.contains(kept), "{text}");
            }
        }
        assert!(change(&dir, |all| all.remove(&at)).unwrap().is_some());
        assert!(!fs::read_to_string(file(&dir)).unwrap().contains("s3cret"));
        let _ = fs::remove_dir_all(&dir.0);
    }

    /// A registry without a token service gets the credential itself, and a
    /// host it sends on to does not, also if that asks for one.
    #[test]
    fn a_redirect_gets_no_credential() {
        let (other, to_other) = host(|_, _, _| wants("Basic realm=\"x\"".into()));
        let (port, _) = host(move |_, path, auth| match (auth, path) {
            (BASIC, "/v2/") => found(b"{}"),
            (BASIC, _) => {
                let to = format!("https://localhost:{other}/x");
                (302, vec![("Location".into(), to)], vec![])
            }
            _ => wants("Basic realm=\"x\"".into()),
        });
        let dir = Dir(temp("login-basic"));
        let at = format!("127.0.0.1:{port}");
        login(&dir, &at, me(SECRET), client()).unwrap();
        let name = Name::parse(&format!("{at}/a:1")).unwrap();
        let why = pull(&dir, &name, "amd64", client()).unwrap_err();
        assert_eq!(why, "is not there, or not for this login");
        let heads = to_other.lock().unwrap().clone();
        assert_eq!(heads.len(), 1, "not asked again");
        assert!(
            !heads[0].to_lowercase().contains("authorization"),
            "{heads:?}"
        );
        let _ = fs::remove_dir_all(&dir.0);
    }

    /// Nor does one that a token service sends on to: it is not asked at all.
    #[test]
    fn a_token_service_is_not_followed() {
        let (other, to_other) = host(|_, _, _| found(br#"{"token":"t0ken"}"#));
        let (service, to_service) = host(move |_, _, _| {
            let to = format!("https://localhost:{other}/x");
            (307, vec![("Location".into(), to)], vec![])
        });
        let (port, _) = host(move |_, _, _| {
            wants(format!(
                r#"Bearer realm="https://127.0.0.1:{service}/token""#
            ))
        });
        let dir = Dir(temp("login-service"));
        let at = format!("127.0.0.1:{port}");
        let why = login(&dir, &at, me(SECRET), client()).unwrap_err();
        assert_eq!(why, format!("{at}: its token service answered 307"));
        assert_eq!(to_service.lock().unwrap().len(), 1);
        assert!(to_other.lock().unwrap().is_empty());
        let _ = fs::remove_dir_all(&dir.0);
    }

    #[test]
    fn a_login_nobody_needs_is_refused() {
        let (port, heads) = host(|_, _, _| found(b"{}"));
        let dir = Dir(temp("login-open"));
        let at = format!("127.0.0.1:{port}");
        let why = login(&dir, &at, me(SECRET), client()).unwrap_err();
        assert_eq!(why, format!("{at}: answers everybody: it needs no login"));
        assert!(!heads.lock().unwrap()[0].contains("uthorization"));
        for secret in ["", "two\nlines"] {
            assert!(login(&dir, &at, me(secret), client()).is_err());
        }
        let words = |text: &str| parse(&text.split(' ').map(String::from).collect::<Vec<_>>());
        let login = |at: &str| Do::Login {
            at: at.into(),
            user: "me".into(),
        };
        assert_eq!(words("login GHCR.io --user me"), Ok(login("ghcr.io")));
        assert_eq!(words("login --user me docker.io"), Ok(login("docker.io")));
        assert_eq!(
            words("logout localhost:5000"),
            Ok(Do::Logout("localhost:5000".into()))
        );
        for bad in [
            "login ghcr.io",
            "login ghcr.io/a --user me",
            "login ghcr.io --user a:b",
            "login https://ghcr.io --user me",
            "logout",
        ] {
            assert!(words(bad).is_err(), "{bad}");
        }
        let _ = fs::remove_dir_all(&dir.0);
    }
}

//! What an image is called, as `docker pull` has it.

use super::saved::{Sum, start};
use std::fmt;

/// The registry of a name that gives none, and where it answers.
const DOCKER: (&str, &str) = ("docker.io", "registry-1.docker.io");

/// An image in a registry, by a tag or by its digest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Name {
    /// `host` or `host:port`, in lower case.
    pub registry: String,
    /// The repository there.
    pub path: String,
    pub at: At,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum At {
    Tag(String),
    Digest(Sum),
}

impl Name {
    /// `[registry/]path[:tag][@digest]`. A digest makes the tag idle; without
    /// either it is `latest`.
    pub fn parse(text: &str) -> Result<Self, String> {
        let bad = |why: &str| format!("`{}` names no image: {why}", start(text));
        let (rest, digest) = match text.split_once('@') {
            Some((rest, digest)) => (rest, Some(Sum::parse(digest)?)),
            None => (text, None),
        };
        // A port is before a `/`, a tag after the last.
        let (rest, tag) = match rest.rsplit_once(':') {
            Some((rest, tag)) if !tag.contains('/') => (rest, Some(tag)),
            _ => (rest, None),
        };
        if tag.is_some_and(|t| !is_tag(t)) {
            return Err(bad("its tag is none"));
        }
        let (registry, path) = match rest.split_once('/') {
            Some((host, path)) if host.contains(['.', ':']) || host == "localhost" => {
                (host.to_ascii_lowercase(), path.to_string())
            }
            Some(_) => (DOCKER.0.into(), rest.to_string()),
            None => (DOCKER.0.into(), format!("library/{rest}")),
        };
        let registry = self::registry(&registry)?;
        if path.len() > 255 || !path.split('/').all(is_part) {
            return Err(bad(
                "a repository has lower-case letters, digits and single `.`, `_`, `-` or `/` \
                 between them",
            ));
        }
        let at = match digest {
            Some(digest) => At::Digest(digest),
            None => At::Tag(tag.unwrap_or("latest").into()),
        };
        Ok(Self { registry, path, at })
    }
}

/// `text` as a [`Name::registry`].
pub fn registry(text: &str) -> Result<String, String> {
    match is_host(text) {
        true => Ok(text.to_ascii_lowercase()),
        false => Err(format!("`{}` is no registry: it is a host", start(text))),
    }
}

/// The host that answers for `registry`, with its port if it gives one.
pub fn host(registry: &str) -> &str {
    match registry == DOCKER.0 {
        true => DOCKER.1,
        false => registry,
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.registry, self.path)?;
        match &self.at {
            At::Tag(tag) => write!(f, ":{tag}"),
            At::Digest(digest) => write!(f, "@{digest}"),
        }
    }
}

fn is_tag(tag: &str) -> bool {
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    tag.len() <= 128
        && tag.bytes().next().is_some_and(word)
        && tag.bytes().all(|b| word(b) || b".-".contains(&b))
}

fn is_host(registry: &str) -> bool {
    let (host, port) = match registry.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (registry, None),
    };
    let label = |l: &str| {
        !l.is_empty()
            && !l.starts_with('-')
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    host.split('.').all(label) && port.is_none_or(is_port)
}

fn is_port(port: &str) -> bool {
    port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok_and(|p| p > 0)
}

/// Whether `part` is one of a repository's names: words of letters and digits
/// with `.`, `_`, `__` or dashes between them.
fn is_part(part: &str) -> bool {
    let word = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    let ends = [part.bytes().next(), part.bytes().last()];
    let between = part.split(|c: char| word(c as u8) && c.is_ascii());
    ends.iter().all(|b| b.is_some_and(word)) && { between }
        .all(|s| matches!(s, "" | "." | "_" | "__") || s.bytes().all(|b| b == b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_read_as_docker_reads_it() {
        let hex = "ab".repeat(32);
        let digest = format!("sha256:{hex}");
        for (text, is, host) in [
            (
                "python",
                "docker.io/library/python:latest",
                "registry-1.docker.io",
            ),
            (
                "node:22-slim",
                "docker.io/library/node:22-slim",
                "registry-1.docker.io",
            ),
            ("a/b", "docker.io/a/b:latest", "registry-1.docker.io"),
            (
                "GHCR.io/a/b__c/d--e:V_1.0",
                "ghcr.io/a/b__c/d--e:V_1.0",
                "ghcr.io",
            ),
            (
                "localhost:5000/x",
                "localhost:5000/x:latest",
                "localhost:5000",
            ),
            (
                &format!("x.io/a:1@{digest}"),
                &format!("x.io/a@{digest}"),
                "x.io",
            ),
        ] {
            let name = Name::parse(text).unwrap();
            assert_eq!(
                (name.to_string().as_str(), super::host(&name.registry)),
                (is, host)
            );
            assert_eq!(Name::parse(is), Ok(name), "what is shown can be typed");
        }
    }

    #[test]
    fn what_is_no_name_is_refused() {
        for text in [
            "",
            ":",
            "a:",
            "a:-1",
            "a:b/",
            "A",
            "a//b",
            "/a",
            "a/",
            "../a",
            "a..b",
            "a___b",
            "-a",
            "a b",
            "a?b",
            "a#b",
            "a%2f",
            "x.io/../v2",
            "x.io:/a",
            "x.io:0/a",
            "x.io:99999/a",
            "x.io:+1/a",
            "u@x.io/a",
            "x..io/a",
            "-x.io/a",
            "a\n",
            "é",
            "a@sha256:12",
            "https://x.io/a",
        ] {
            assert!(Name::parse(text).is_err(), "{text:?}");
        }
        assert!(Name::parse(&"a".repeat(256)).is_err());
        assert!(Name::parse(&format!("a:{}", "b".repeat(129))).is_err());
        // Not a registry without a repository, but one of Docker's.
        assert_eq!(Name::parse("x.io").unwrap().path, "library/x.io");
    }
}

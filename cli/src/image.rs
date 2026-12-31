//! Programs from container images (change `add-images`): what an image holds
//! is a stranger's, and only [`layers`] turns it into paths.

pub mod ask;
#[cfg(test)]
mod ask_tests;
mod layers;
pub mod login;
pub mod name;
pub mod pull;
pub mod reader;
mod registry;
pub mod run;
pub mod saved;
#[cfg(test)]
pub(crate) mod saved_tests;
mod start;
#[cfg(test)]
mod start_tests;
mod tar;
#[cfg(test)]
mod tests;

use crate::client::Client;
use crate::size;
use crate::state::Dir;
use rhizo_cell::elf::Machine;
use rhizo_control::{Body, CellInfo, Request, State};
use saved::Saved;
use std::path::Path;

/// This host's architecture, as images call it and as the kernel does.
pub fn host() -> (&'static str, Machine) {
    match std::env::consts::ARCH {
        "x86_64" => ("amd64", Machine::X86_64),
        _ => ("arm64", Machine::Aarch64),
    }
}

/// The digest of the image that `run --image` starts `given` from.
pub fn digest(dir: &Dir, given: &Path) -> Result<String, String> {
    let saved = Saved::open(&pull::found(dir, given)?, host().0)?;
    Ok(saved.digest.to_string())
}

/// The names of the images pulled.
pub fn pulled(dir: &Dir) -> Vec<String> {
    pull::pins(dir).map_or(Vec::new(), |pins| pins.into_keys().collect())
}

/// What the kernel lists an image as, before its digest.
const LISTED: &[u8] = b"sha256:";

/// The digest of the image that row `c` is, short, if it is one that stays
/// loaded.
pub fn listed(c: &CellInfo) -> Option<String> {
    let digits = c.image.strip_prefix(LISTED)?;
    let digits = String::from_utf8(digits.get(..12)?.to_vec()).ok()?;
    let is = c.state == State::Template && digits.bytes().all(|b| b.is_ascii_hexdigit());
    is.then(|| format!("sha256:{digits}"))
}

/// For a refusal for want of memory: which images are loaded, what each
/// takes and what ends it. Empty without any, or if the kernel does not say.
pub fn loaded(client: &mut Client) -> String {
    let mut held = || -> Result<String, String> {
        let Body::List(cells) = client.list(&Request::List)?.body else {
            return Err(String::new());
        };
        let mut out = String::new();
        for (c, digest) in cells.iter().filter_map(|c| Some((c, listed(c)?))) {
            let (from, cell) = (0, c.id);
            let usage = client.list(&Request::Usage { from, cell })?.body;
            let takes = match usage {
                Body::Usage(rows) if rows.len() == 1 => size(rows[0].memory as usize),
                _ => "?".into(),
            };
            out += &format!("\nan image is loaded, {digest}, {takes}: `rhizo kill {cell}` ends it");
        }
        Ok(out)
    };
    held().unwrap_or_default()
}

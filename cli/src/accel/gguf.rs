//! A model's fingerprint from its GGUF file (design D3 of
//! `add-accelerators`): the SHA-256 of the whole file stands for the
//! weights, the SHA-256 of its `tokenizer.*` entries for the tokenizer,
//! and the KV layout comes from its architecture's entries. Everything
//! read is checked: a file is never trusted to be well formed.

use crate::audit::{Sha256, sha256};
use rhizo_accel::{Dtype, Fingerprint, Layout, preimage};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

/// What a broker knows of the model it serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Model {
    pub fingerprint: Fingerprint,
    pub layout: Layout,
}

impl Model {
    /// Device bytes one token's keys and values take (`f16`).
    pub fn kv_bytes(&self) -> u64 {
        2 * u64::from(self.layout.layers)
            * u64::from(self.layout.kv_heads)
            * u64::from(self.layout.head_dim)
            * 2
    }
}

/// Reads the model in the GGUF file at `path`.
pub fn read(path: &Path) -> Result<Model, String> {
    let open = || File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()));
    let mut weights = Sha256::default();
    let mut file = open()?;
    let mut buf = vec![0; 1 << 20];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => weights.update(&buf[..n]),
            Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        }
    }
    let (layout, tokenizer) = header(BufReader::new(open()?)).map_err(|e| {
        format!(
            "{}: not a GGUF model this broker reads: {e}",
            path.display()
        )
    })?;
    Ok(Model {
        fingerprint: sha256(&preimage(&weights.finish(), &tokenizer, &layout)),
        layout,
    })
}

/// A value kept from the header: only scalars and short strings.
#[derive(Debug, Clone, PartialEq)]
enum Value {
    Int(u64),
    Float(f64),
    Text(String),
    Other,
}

/// Longest string value kept; longer ones are read through.
const TEXT_MAX: u64 = 4096;
/// Longest key.
const KEY_MAX: u64 = 1 << 16;

struct Reader<R> {
    r: R,
    /// Fed what is read while a `tokenizer.*` entry is.
    hash: Option<Sha256>,
}

impl<R: Read> Reader<R> {
    fn bytes<const N: usize>(&mut self) -> Result<[u8; N], String> {
        let mut out = [0; N];
        self.r.read_exact(&mut out).map_err(|e| e.to_string())?;
        if let Some(h) = &mut self.hash {
            h.update(&out);
        }
        Ok(out)
    }

    fn u32(&mut self) -> Result<u32, String> {
        self.bytes().map(u32::from_le_bytes)
    }

    fn u64(&mut self) -> Result<u64, String> {
        self.bytes().map(u64::from_le_bytes)
    }

    /// A string of at most `keep` bytes, or `None` once read through.
    fn string(&mut self, keep: u64) -> Result<Option<String>, String> {
        let len = self.u64()?;
        let (mut out, mut chunk, mut left) = (Vec::new(), [0u8; 256], len);
        while left > 0 {
            let n = left.min(256) as usize;
            self.r
                .read_exact(&mut chunk[..n])
                .map_err(|e| e.to_string())?;
            if let Some(h) = &mut self.hash {
                h.update(&chunk[..n]);
            }
            if len <= keep {
                out.extend_from_slice(&chunk[..n]);
            }
            left -= n as u64;
        }
        Ok(if len <= keep {
            String::from_utf8(out).ok()
        } else {
            None
        })
    }

    fn value(&mut self, ty: u32, depth: u32) -> Result<Value, String> {
        Ok(match ty {
            0 | 1 | 7 => Value::Int(u64::from(self.bytes::<1>()?[0])),
            2 | 3 => Value::Int(u64::from(u16::from_le_bytes(self.bytes()?))),
            4 | 5 => Value::Int(u64::from(self.u32()?)),
            10 | 11 => Value::Int(self.u64()?),
            6 => Value::Float(f64::from(f32::from_le_bytes(self.bytes()?))),
            12 => Value::Float(f64::from_le_bytes(self.bytes()?)),
            8 => self.string(TEXT_MAX)?.map_or(Value::Other, Value::Text),
            9 if depth == 0 => {
                let (ty, count) = (self.u32()?, self.u64()?);
                for _ in 0..count {
                    self.value(ty, depth + 1)?;
                }
                Value::Other
            }
            other => return Err(format!("unknown value type {other}")),
        })
    }
}

/// The layout and the tokenizer's digest from a GGUF header (versions 2
/// and 3).
fn header(r: impl Read) -> Result<(Layout, [u8; 32]), String> {
    let mut r = Reader { r, hash: None };
    if r.bytes::<4>()? != *b"GGUF" {
        return Err("no GGUF magic".into());
    }
    let version = r.u32()?;
    if !(2..=3).contains(&version) {
        return Err(format!("GGUF version {version}"));
    }
    let (_tensors, entries) = (r.u64()?, r.u64()?);
    let mut tokenizer = Sha256::default();
    let mut values = BTreeMap::new();
    for _ in 0..entries {
        let key = r.string(KEY_MAX)?.ok_or("a key too long")?;
        let ty = r.u32()?;
        if key.starts_with("tokenizer.") {
            let mut h = Sha256::default();
            h.update(&(key.len() as u64).to_le_bytes());
            h.update(key.as_bytes());
            h.update(&ty.to_le_bytes());
            r.hash = Some(h);
            r.value(ty, 0)?;
            tokenizer.update(&r.hash.take().map(Sha256::finish).unwrap_or_default());
        } else {
            let value = r.value(ty, 0)?;
            values.insert(key, value);
        }
    }
    let arch = match values.get("general.architecture") {
        Some(Value::Text(arch)) => arch.clone(),
        _ => return Err("no general.architecture".into()),
    };
    let int = |name: &str| match values.get(&format!("{arch}.{name}")) {
        Some(Value::Int(v)) => Ok(Some(*v)),
        None => Ok(None),
        Some(_) => Err(format!("{arch}.{name} is not one number")),
    };
    let need = |name: &str| int(name)?.ok_or_else(|| format!("no {arch}.{name}"));
    let small = |what: &str, v: u64| u16::try_from(v).map_err(|_| format!("{what} {v}"));
    let heads = need("attention.head_count")?;
    if heads == 0 {
        return Err("no attention heads".into());
    }
    let head_dim = match int("attention.key_length")? {
        Some(dim) => dim,
        None => need("embedding_length")? / heads,
    };
    let rope = match values.get(&format!("{arch}.rope.freq_base")) {
        Some(Value::Float(f)) => *f as f32,
        None => 10_000.0,
        Some(_) => return Err(format!("{arch}.rope.freq_base is not a number")),
    };
    let layout = Layout {
        layers: small("layers", need("block_count")?)?,
        kv_heads: small("KV heads", int("attention.head_count_kv")?.unwrap_or(heads))?,
        head_dim: small("head size", head_dim)?,
        // llama-server's default KV cache type.
        dtype: Dtype::F16,
        rope_theta: rope.to_bits(),
    };
    Ok((layout, tokenizer.finish()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn string(out: &mut Vec<u8>, s: &str) {
        out.extend_from_slice(&(s.len() as u64).to_le_bytes());
        out.extend_from_slice(s.as_bytes());
    }

    /// A GGUF header with `entries` (key, type, value bytes).
    fn file(entries: &[(&str, u32, Vec<u8>)]) -> Vec<u8> {
        let mut out = b"GGUF".to_vec();
        out.extend_from_slice(&3u32.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u64).to_le_bytes());
        for (key, ty, value) in entries {
            string(&mut out, key);
            out.extend_from_slice(&ty.to_le_bytes());
            out.extend_from_slice(value);
        }
        out
    }

    fn text(s: &str) -> Vec<u8> {
        let mut out = Vec::new();
        string(&mut out, s);
        out
    }

    fn tokens(words: &[&str]) -> Vec<u8> {
        let mut out = 8u32.to_le_bytes().to_vec();
        out.extend_from_slice(&(words.len() as u64).to_le_bytes());
        for w in words {
            string(&mut out, w);
        }
        out
    }

    fn llama(layers: u32, vocab: &[&str]) -> Vec<u8> {
        file(&[
            ("general.architecture", 8, text("llama")),
            ("general.name", 8, text("tiny")),
            ("llama.block_count", 4, layers.to_le_bytes().to_vec()),
            ("llama.embedding_length", 4, 64u32.to_le_bytes().to_vec()),
            ("llama.attention.head_count", 4, 8u32.to_le_bytes().to_vec()),
            (
                "llama.attention.head_count_kv",
                4,
                4u32.to_le_bytes().to_vec(),
            ),
            ("llama.rope.freq_base", 6, 500_000f32.to_le_bytes().to_vec()),
            ("tokenizer.ggml.model", 8, text("llama")),
            ("tokenizer.ggml.tokens", 9, tokens(vocab)),
        ])
    }

    #[test]
    fn accel_gguf_header_gives_the_layout() {
        let (layout, _) = header(&llama(5, &["a", "b"])[..]).unwrap();
        assert_eq!(
            layout,
            Layout {
                layers: 5,
                kv_heads: 4,
                head_dim: 8,
                dtype: Dtype::F16,
                rope_theta: 500_000f32.to_bits(),
            }
        );
    }

    #[test]
    fn accel_gguf_tokenizer_digest_covers_only_the_tokenizer() {
        let digest = |f: Vec<u8>| header(&f[..]).unwrap().1;
        let base = digest(llama(5, &["a", "b"]));
        assert_eq!(
            digest(llama(6, &["a", "b"])),
            base,
            "layers are not the tokenizer"
        );
        assert_ne!(digest(llama(5, &["a", "c"])), base);
        assert_ne!(digest(llama(5, &["a", "b", "c"])), base);
    }

    #[test]
    fn accel_gguf_refuses_what_it_cannot_read() {
        assert!(header(&b"GGML"[..]).is_err());
        let full = llama(5, &["a"]);
        for cut in 0..full.len() {
            assert!(header(&full[..cut]).is_err(), "cut at {cut}");
        }
        let no_arch = file(&[("llama.block_count", 4, 5u32.to_le_bytes().to_vec())]);
        assert!(header(&no_arch[..]).is_err());
        let big = file(&[
            ("general.architecture", 8, text("llama")),
            ("llama.block_count", 4, 70_000u32.to_le_bytes().to_vec()),
            ("llama.embedding_length", 4, 64u32.to_le_bytes().to_vec()),
            ("llama.attention.head_count", 4, 8u32.to_le_bytes().to_vec()),
        ]);
        assert!(header(&big[..]).is_err(), "layers past u16");
    }

    proptest! {
        #[test]
        fn accel_gguf_never_panics_on_damaged_headers(
            at in any::<prop::sample::Index>(),
            byte in any::<u8>(),
        ) {
            let mut f = llama(5, &["a", "b"]);
            let i = at.index(f.len());
            f[i] = byte;
            let _ = header(&f[..]);
        }

        #[test]
        fn accel_gguf_never_panics_on_any_bytes(
            bytes in prop::collection::vec(any::<u8>(), 0..256),
        ) {
            let mut f = b"GGUF\x03\0\0\0".to_vec();
            f.extend_from_slice(&bytes);
            let _ = header(&f[..]);
        }
    }
}

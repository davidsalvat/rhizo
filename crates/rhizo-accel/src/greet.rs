//! How the kernel and the accelerator broker prove to each other that they
//! hold the key made for the VM (change `authenticate-broker-link`, design
//! D1), once for each connection: `Hello`, `Challenge`, `Prove`. The key
//! itself is never sent.

use core::fmt;
use rhizo_core::random::block;

/// Bytes of the numbers each side says.
pub const NONCE_LEN: usize = 16;
/// Bytes of a proof.
pub const PROOF_LEN: usize = 32;

/// The key of one VM's broker link. It prints no bytes.
#[derive(Clone, Copy)]
pub struct Key(pub [u8; 32]);

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key")
    }
}

/// The key of the kernels that run tests and benchmarks, and of the broker
/// `xtask` starts for them: public, and in no other kernel (design D2).
pub const TEST_KEY: Key = Key(*b"rhizo test kernels' key, public.");

/// Who proves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Side {
    Kernel = 1,
    Broker = 2,
}

/// What both sides said on a connection, which its proofs are made of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Greeting {
    /// The number the kernel made at its boot.
    pub boot: [u8; NONCE_LEN],
    /// The kernel's fresh number.
    pub kernel: [u8; NONCE_LEN],
    /// The broker's.
    pub broker: [u8; NONCE_LEN],
    /// The port the kernel dialled and the broker listens on.
    pub port: u16,
}

impl Greeting {
    /// The proof that `side` holds `key`: ChaCha20's block, a
    /// pseudorandom function of its counter and nonce, chained over the
    /// greeting, 16 bytes at a time.
    pub fn proof(&self, key: &Key, side: Side) -> [u8; PROOF_LEN] {
        let [p0, p1] = self.port.to_le_bytes();
        let mut last = [0; NONCE_LEN];
        last[..4].copy_from_slice(&[crate::frame::VERSION, side as u8, p0, p1]);
        [self.boot, self.kernel, self.broker, last]
            .iter()
            .fold(key.0, |k, part| {
                let (mut counter, mut nonce) = ([0; 4], [0; 12]);
                counter.copy_from_slice(&part[..4]);
                nonce.copy_from_slice(&part[4..]);
                let mut next = [0; PROOF_LEN];
                next.copy_from_slice(&block(&k, u32::from_le_bytes(counter), &nonce)[..PROOF_LEN]);
                next
            })
    }

    /// Whether `proof` is `side`'s, in a time that does not tell where it
    /// differs.
    pub fn proves(&self, key: &Key, side: Side, proof: &[u8; PROOF_LEN]) -> bool {
        let right = self.proof(key, side);
        let diff = right.iter().zip(proof).fold(0, |d, (a, b)| d | (a ^ b));
        core::hint::black_box(diff) == 0
    }
}

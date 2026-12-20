//! MurmurHash3 x64 128-bit, bit-compatible with the Kotlin `MurmurHash3.hash128x64` and
//! `StreamingMurmurHash3`.

const C1: u64 = 0x87c3_7b91_1142_53d5;
const C2: u64 = 0x4cf5_ad43_2745_937f;
const M: u64 = 5;
const N1: u64 = 0x52dc_e729;
const N2: u64 = 0x3849_5ab5;
const BLOCK_SIZE: usize = 16;

fn mix_k1(k: u64) -> u64 {
    k.wrapping_mul(C1).rotate_left(31).wrapping_mul(C2)
}

fn mix_k2(k: u64) -> u64 {
    k.wrapping_mul(C2).rotate_left(33).wrapping_mul(C1)
}

fn fmix(mut h: u64) -> u64 {
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
    h ^= h >> 33;
    h = h.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    h ^ (h >> 33)
}

/// One 16-byte block into the running state.
fn process_block(h1: &mut u64, h2: &mut u64, block: &[u8; BLOCK_SIZE]) {
    let (k1, k2) = block.split_at(8);
    let k1 = u64::from_le_bytes(k1.try_into().unwrap());
    let k2 = u64::from_le_bytes(k2.try_into().unwrap());

    *h1 ^= mix_k1(k1);
    *h1 = h1.rotate_left(27).wrapping_add(*h2);
    *h1 = h1.wrapping_mul(M).wrapping_add(N1);

    *h2 ^= mix_k2(k2);
    *h2 = h2.rotate_left(31).wrapping_add(*h1);
    *h2 = h2.wrapping_mul(M).wrapping_add(N2);
}

/// The tail (under 16 bytes) and the finalization, for `len` bytes in all.
fn finish(mut h1: u64, mut h2: u64, tail: &[u8], len: u64) -> (u64, u64) {
    debug_assert!(tail.len() < BLOCK_SIZE);
    let little_endian = |bytes: &[u8]| {
        bytes
            .iter()
            .enumerate()
            .fold(0u64, |acc, (i, b)| acc ^ (u64::from(*b) << (8 * i)))
    };
    if tail.len() > 8 {
        h2 ^= mix_k2(little_endian(&tail[8..]));
    }
    if !tail.is_empty() {
        h1 ^= mix_k1(little_endian(&tail[..tail.len().min(8)]));
    }

    h1 ^= len;
    h2 ^= len;
    h1 = h1.wrapping_add(h2);
    h2 = h2.wrapping_add(h1);
    h1 = fmix(h1);
    h2 = fmix(h2);
    h1 = h1.wrapping_add(h2);
    h2 = h2.wrapping_add(h1);
    (h1, h2)
}

/// Returns `(h1, h2)` for `key` with the given 32-bit `seed`.
pub fn hash128_x64(key: &[u8], seed: u32) -> (u64, u64) {
    let mut h1 = u64::from(seed);
    let mut h2 = u64::from(seed);
    let (blocks, tail) = key.as_chunks::<BLOCK_SIZE>();
    for block in blocks {
        process_block(&mut h1, &mut h2, block);
    }
    finish(h1, h2, tail, key.len() as u64)
}

/// Kotlin `StreamingMurmurHash3`: the same hash as [`hash128_x64`], fed in pieces of any size.
/// Kotlin's `update(input, offset, length)` is `update(&input[offset..offset + length])`.
#[derive(Debug, Clone)]
pub struct StreamingMurmurHash3 {
    h1: u64,
    h2: u64,
    total_len: u64,
    buffer: [u8; BLOCK_SIZE],
    buffer_size: usize,
}

impl StreamingMurmurHash3 {
    pub fn new(seed: u32) -> Self {
        Self {
            h1: u64::from(seed),
            h2: u64::from(seed),
            total_len: 0,
            buffer: [0; BLOCK_SIZE],
            buffer_size: 0,
        }
    }

    pub fn update(&mut self, mut input: &[u8]) {
        self.total_len = self.total_len.wrapping_add(input.len() as u64);

        // Complete a block left over from the previous update first.
        if self.buffer_size > 0 {
            let take = (BLOCK_SIZE - self.buffer_size).min(input.len());
            self.buffer[self.buffer_size..self.buffer_size + take].copy_from_slice(&input[..take]);
            self.buffer_size += take;
            input = &input[take..];
            if self.buffer_size < BLOCK_SIZE {
                return;
            }
            process_block(&mut self.h1, &mut self.h2, &self.buffer);
            self.buffer_size = 0;
        }

        let (blocks, tail) = input.as_chunks::<BLOCK_SIZE>();
        for block in blocks {
            process_block(&mut self.h1, &mut self.h2, block);
        }
        self.buffer[..tail.len()].copy_from_slice(tail);
        self.buffer_size = tail.len();
    }

    /// `(h1, h2)` of everything passed to [`update`](Self::update).
    pub fn finish(&self) -> (u64, u64) {
        finish(
            self.h1,
            self.h2,
            &self.buffer[..self.buffer_size],
            self.total_len,
        )
    }
}

/// Ports of the Kotlin `MurmurHash3Test` cases that compare the streaming and one-shot hashes.
/// `update rejects invalid ranges` and the `asULongArray` checks have no counterpart: a Rust
/// update takes a slice, and blocks are read with `from_le_bytes`.
#[cfg(test)]
mod tests {
    use super::*;

    fn streamed(input: &[u8], seed: u32, piece: usize) -> (u64, u64) {
        let mut streaming = StreamingMurmurHash3::new(seed);
        for chunk in input.chunks(piece.max(1)) {
            streaming.update(chunk);
        }
        streaming.finish()
    }

    #[test]
    fn empty_and_single_byte_inputs() {
        let mut empty = StreamingMurmurHash3::new(42);
        empty.update(&[]);
        assert_eq!(empty.finish(), hash128_x64(&[], 42));
        assert_eq!(StreamingMurmurHash3::new(42).finish(), hash128_x64(&[], 42));
        assert_eq!(streamed(&[0x42], 0, 1), hash128_x64(&[0x42], 0));
    }

    #[test]
    fn streaming_updates_vs_single_update() {
        let input = b"Hello, World! This is a test string for MurmurHash3.";
        let one = streamed(input, 999, input.len());
        assert_eq!(one, hash128_x64(input, 999));
        assert_eq!(streamed(input, 999, 5), one);
    }

    #[test]
    fn different_seeds() {
        for seed in [0, 1, 42, 0xDEAD_BEEF, u32::MAX] {
            let input = b"Test string";
            assert_eq!(streamed(input, seed, input.len()), hash128_x64(input, seed));
        }
    }

    #[test]
    fn boundary_and_high_bit_tail_lengths() {
        for len in [15, 16, 17] {
            let input: Vec<u8> = (0..len as u8).collect();
            assert_eq!(streamed(&input, 42, len), hash128_x64(&input, 42), "{len}");
        }
        for len in 1..=31u8 {
            let input: Vec<u8> = (0..len).map(|i| 0x80 + i).collect();
            assert_eq!(
                streamed(&input, 42, input.len()),
                hash128_x64(&input, 42),
                "{len}"
            );
        }
    }

    #[test]
    fn update_from_an_offset() {
        let input = [1, 2, 3, 0x80, 0xFF];
        let mut streaming = StreamingMurmurHash3::new(42);
        streaming.update(&input[2..]);
        assert_eq!(streaming.finish(), hash128_x64(&input[2..], 42));
    }

    #[test]
    fn known_inputs() {
        for input in [
            "",
            "a",
            "abc",
            "message digest",
            "abcdefghijklmnopqrstuvwxyz",
            "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789",
        ] {
            let bytes = input.as_bytes();
            assert_eq!(
                streamed(bytes, 0, bytes.len()),
                hash128_x64(bytes, 0),
                "{input:?}"
            );
        }
    }

    #[test]
    fn large_input_in_every_piece_size() {
        // A fixed pseudo-random input instead of Kotlin's `Random.nextBytes`.
        let mut state = 0x2545_f491_4f6c_dd1du64;
        let input: Vec<u8> = (0..10_000)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state as u8
            })
            .collect();
        let expected = hash128_x64(&input, 12345);
        for piece in [1, 3, 7, 16, 17, 100, 1000] {
            assert_eq!(
                streamed(&input, 12345, piece),
                expected,
                "pieces of {piece}"
            );
        }
    }
}

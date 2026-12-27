//! Verifies that `CloudEnvelope` v2 streams a 100 MiB+ payload (encrypt + decrypt through a real
//! file) with constant O(4 MiB) heap usage and zero retained leaks.

use std::alloc::{GlobalAlloc, Layout, System};
use std::fs::File;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};

use crosspaste_crypto::cloud_envelope::{
    DEFAULT_CHUNK_SIZE_BYTES, DecryptBlobV2Options, compute_encrypted_blob_size, decrypt_blob_v2,
    encrypt_blob_v2,
};

struct TrackingAllocator;

static LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);
static PEAK_BYTES: AtomicUsize = AtomicUsize::new(0);

#[global_allocator]
static ALLOCATOR: TrackingAllocator = TrackingAllocator;

unsafe impl GlobalAlloc for TrackingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            let live = LIVE_BYTES.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK_BYTES.fetch_max(live, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE_BYTES.fetch_sub(layout.size(), Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) };
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let next = unsafe { System.realloc(ptr, layout, new_size) };
        if !next.is_null() {
            if new_size >= layout.size() {
                let live = LIVE_BYTES.fetch_add(new_size - layout.size(), Ordering::Relaxed)
                    + (new_size - layout.size());
                PEAK_BYTES.fetch_max(live, Ordering::Relaxed);
            } else {
                LIVE_BYTES.fetch_sub(layout.size() - new_size, Ordering::Relaxed);
            }
        }
        next
    }
}

fn reset_peak() -> usize {
    let live = LIVE_BYTES.load(Ordering::SeqCst);
    PEAK_BYTES.store(live, Ordering::SeqCst);
    live
}

/// Deterministic constant-memory byte generator yielding `total_bytes`.
struct DeterministicPatternReader {
    remaining: u64,
    offset: u64,
}

impl DeterministicPatternReader {
    fn new(total_bytes: u64) -> Self {
        Self {
            remaining: total_bytes,
            offset: 0,
        }
    }

    #[inline]
    fn byte_at(offset: u64) -> u8 {
        ((offset.wrapping_mul(31).wrapping_add(17)) & 0xFF) as u8
    }
}

impl Read for DeterministicPatternReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.remaining == 0 {
            return Ok(0);
        }
        let n = (buf.len() as u64).min(self.remaining) as usize;
        for (i, slot) in buf[..n].iter_mut().enumerate() {
            *slot = Self::byte_at(self.offset + i as u64);
        }
        self.offset += n as u64;
        self.remaining -= n as u64;
        Ok(n)
    }
}

/// Streaming verifier that asserts every decrypted byte matches [`DeterministicPatternReader`].
struct VerifyingPatternWriter {
    offset: u64,
}

impl VerifyingPatternWriter {
    fn new() -> Self {
        Self { offset: 0 }
    }
}

impl Write for VerifyingPatternWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        for (i, &actual) in buf.iter().enumerate() {
            let expected = DeterministicPatternReader::byte_at(self.offset + i as u64);
            assert_eq!(
                actual,
                expected,
                "byte mismatch at offset {}",
                self.offset + i as u64
            );
        }
        self.offset += buf.len() as u64;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn v2_streams_100_mib_with_constant_heap_footprint() {
    let total_plain_bytes: u64 = 100 * 1024 * 1024 + 137; // 100 MiB + 137 B -> 26 chunks of 4 MiB
    let chunk_size = DEFAULT_CHUNK_SIZE_BYTES;
    let expected_chunks = 26_u64;
    let expected_cipher_bytes = compute_encrypted_blob_size(total_plain_bytes, chunk_size).unwrap();
    let key: Vec<u8> = (0..32u8)
        .map(|i| i.wrapping_mul(17).wrapping_add(9))
        .collect();
    let account_id = "acc-100mb-bench";
    let item_id = "019b58e0-1000-7000-8000-000000000100";

    let dir = tempfile::tempdir().unwrap();
    let cipher_path = dir.path().join("blob.v2");

    // Encrypt 100 MiB + 137 B while tracking exact peak live heap delta.
    let enc_baseline = reset_peak();
    let enc_result = {
        let mut reader = DeterministicPatternReader::new(total_plain_bytes);
        let mut writer = File::create(&cipher_path).unwrap();
        encrypt_blob_v2(
            &key,
            account_id,
            item_id,
            0,
            &mut reader,
            &mut writer,
            chunk_size,
            None,
        )
        .unwrap()
    };
    let enc_peak_delta = PEAK_BYTES
        .load(Ordering::SeqCst)
        .saturating_sub(enc_baseline);
    let enc_post_delta = LIVE_BYTES
        .load(Ordering::SeqCst)
        .saturating_sub(enc_baseline);

    assert_eq!(enc_result.plaintext_bytes, total_plain_bytes);
    assert_eq!(enc_result.ciphertext_bytes, expected_cipher_bytes);
    assert_eq!(enc_result.chunk_count, expected_chunks);
    assert_eq!(enc_result.chunk_size, chunk_size);
    assert_eq!(
        std::fs::metadata(&cipher_path).unwrap().len(),
        expected_cipher_bytes
    );

    // Decrypt 100 MiB + 137 B while verifying every byte, SHA-256, and peak live heap delta.
    let dec_baseline = reset_peak();
    let mut verifier = VerifyingPatternWriter::new();
    let dec_result = {
        let mut reader = File::open(&cipher_path).unwrap();
        decrypt_blob_v2(
            &key,
            account_id,
            item_id,
            0,
            &mut reader,
            &mut verifier,
            DecryptBlobV2Options {
                expected_plaintext_sha256_hex: Some(&enc_result.plaintext_sha256_hex),
                expected_plaintext_bytes: Some(total_plain_bytes),
                ..Default::default()
            },
        )
        .unwrap()
    };
    let dec_peak_delta = PEAK_BYTES
        .load(Ordering::SeqCst)
        .saturating_sub(dec_baseline);
    let dec_post_delta = LIVE_BYTES
        .load(Ordering::SeqCst)
        .saturating_sub(dec_baseline);

    assert_eq!(dec_result.plaintext_bytes, total_plain_bytes);
    assert_eq!(verifier.offset, total_plain_bytes);
    assert_eq!(dec_result.ciphertext_bytes, expected_cipher_bytes);
    assert_eq!(dec_result.chunk_count, expected_chunks);
    assert_eq!(
        dec_result.plaintext_sha256_hex,
        enc_result.plaintext_sha256_hex
    );

    // Live heap delta must stay tightly bounded to O(4 MiB) (budget < 12 MiB << 100 MiB)
    // and release cleanly after streaming completes.
    let max_streaming_heap_delta = 12 * 1024 * 1024;
    let max_post_stream_delta = 1024 * 1024;
    assert!(
        enc_peak_delta < max_streaming_heap_delta,
        "100 MiB encrypt peak heap delta {enc_peak_delta} exceeded {max_streaming_heap_delta}"
    );
    assert!(
        dec_peak_delta < max_streaming_heap_delta,
        "100 MiB decrypt peak heap delta {dec_peak_delta} exceeded {max_streaming_heap_delta}"
    );
    assert!(
        enc_post_delta < max_post_stream_delta,
        "post-encrypt retained heap delta {enc_post_delta} exceeded {max_post_stream_delta}"
    );
    assert!(
        dec_post_delta < max_post_stream_delta,
        "post-decrypt retained heap delta {dec_post_delta} exceeded {max_post_stream_delta}"
    );
}

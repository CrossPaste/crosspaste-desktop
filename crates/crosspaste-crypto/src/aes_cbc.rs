//! AES-256-CBC with PKCS#7 padding and the IV prepended to the ciphertext.
//!
//! Both Kotlin users share this layout: `EncryptUtils` (`secure.data`) writes `IV ‖ ciphertext`
//! by hand, and cryptography-kotlin's `IvCipher` (message encryption) does the same.

use aes::Aes256;
use aes::cipher::block_padding::Pkcs7;
use aes::cipher::{BlockModeDecrypt, BlockModeEncrypt, KeyIvInit};

use crate::Error;

pub const KEY_LEN: usize = 32;
const IV_LEN: usize = 16;

pub fn encrypt(key: &[u8; KEY_LEN], plain: &[u8]) -> Vec<u8> {
    let mut iv = [0u8; IV_LEN];
    getrandom::fill(&mut iv).expect("system random source is available");
    encrypt_with_iv(key, &iv, plain)
}

pub fn encrypt_with_iv(key: &[u8; KEY_LEN], iv: &[u8; IV_LEN], plain: &[u8]) -> Vec<u8> {
    let cipher =
        cbc::Encryptor::<Aes256>::new(key.into(), iv.into()).encrypt_padded_vec::<Pkcs7>(plain);
    let mut out = Vec::with_capacity(IV_LEN + cipher.len());
    out.extend_from_slice(iv);
    out.extend_from_slice(&cipher);
    out
}

pub fn decrypt(key: &[u8; KEY_LEN], data: &[u8]) -> Result<Vec<u8>, Error> {
    let (iv, cipher) = data.split_first_chunk::<IV_LEN>().ok_or(Error::Decrypt)?;
    cbc::Decryptor::<Aes256>::new(key.into(), iv.into())
        .decrypt_padded_vec::<Pkcs7>(cipher)
        .map_err(|_| Error::Decrypt)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_all_padding_lengths() {
        let key = [7u8; KEY_LEN];
        for len in 0..=33 {
            let plain: Vec<u8> = (0..len as u8).collect();
            let data = encrypt(&key, &plain);
            assert_eq!(data.len(), IV_LEN + (len / 16 + 1) * 16);
            assert_eq!(decrypt(&key, &data).unwrap(), plain);
        }
    }

    #[test]
    fn rejects_short_input_and_wrong_key() {
        let key = [7u8; KEY_LEN];
        assert_eq!(decrypt(&key, &[0u8; 15]), Err(Error::Decrypt));
        assert_eq!(decrypt(&key, &[0u8; 16]), Err(Error::Decrypt));
        // Fixed IV: a random one would give valid padding under the wrong key about 1 in 256 runs.
        let data = encrypt_with_iv(&key, &[1u8; IV_LEN], b"secret");
        assert_eq!(decrypt(&[8u8; KEY_LEN], &data), Err(Error::Decrypt));
    }
}

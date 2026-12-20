//! Port of Kotlin `CanonicalWriter`: the deterministic binary encoder for pairing v3 security
//! payloads.
//!
//! All integers are big-endian. The encoding starts with the domain separator
//! `[u32 length][utf8 bytes]`; each field is `[u8 fieldId][u32 length][payload]`. Payloads:
//! bytes as is, strings as UTF-8, `i32` as 4 bytes, `i64` as 8 bytes, string lists as
//! `[u32 count]` followed by `[u32 length][utf8 bytes]` per element. The format is not
//! self-describing: both peers must know the schema.

pub struct CanonicalWriter {
    buf: Vec<u8>,
}

impl CanonicalWriter {
    pub fn new(domain: &str) -> Self {
        let mut buf = Vec::new();
        put_len_prefixed(&mut buf, domain.as_bytes());
        Self { buf }
    }

    pub fn bytes(mut self, id: u8, bytes: &[u8]) -> Self {
        self.buf.push(id);
        put_len_prefixed(&mut self.buf, bytes);
        self
    }

    pub fn string(self, id: u8, value: &str) -> Self {
        self.bytes(id, value.as_bytes())
    }

    pub fn int(self, id: u8, value: i32) -> Self {
        self.bytes(id, &value.to_be_bytes())
    }

    pub fn long(self, id: u8, value: i64) -> Self {
        self.bytes(id, &value.to_be_bytes())
    }

    pub fn strings<S: AsRef<str>>(self, id: u8, values: &[S]) -> Self {
        let mut payload = u32_be(values.len()).to_vec();
        for value in values {
            put_len_prefixed(&mut payload, value.as_ref().as_bytes());
        }
        self.bytes(id, &payload)
    }

    pub fn build(self) -> Vec<u8> {
        self.buf
    }
}

/// Kotlin `CanonicalWriter.u32` for a length or count.
pub(crate) fn u32_be(len: usize) -> [u8; 4] {
    u32::try_from(len)
        .expect("canonical field longer than u32::MAX")
        .to_be_bytes()
}

fn put_len_prefixed(buf: &mut Vec<u8>, bytes: &[u8]) {
    buf.extend_from_slice(&u32_be(bytes.len()));
    buf.extend_from_slice(bytes);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Structural vector built independently of the writer (Kotlin
    /// `testCanonicalEncodingGoldenVector`).
    #[test]
    fn canonical_encoding_golden_vector() {
        let encoded = CanonicalWriter::new("Test-Domain")
            .int(0, 3)
            .bytes(1, &[0x01, 0x02])
            .long(2, 7)
            .string(3, "ab")
            .strings(4, &["x", "yz"])
            .build();

        let mut expected = vec![0x00, 0x00, 0x00, 0x0B];
        expected.extend_from_slice(b"Test-Domain");
        expected.extend_from_slice(&[0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x03]);
        expected.extend_from_slice(&[0x01, 0x00, 0x00, 0x00, 0x02, 0x01, 0x02]);
        expected.extend_from_slice(&[0x02, 0x00, 0x00, 0x00, 0x08, 0, 0, 0, 0, 0, 0, 0, 0x07]);
        expected.extend_from_slice(&[0x03, 0x00, 0x00, 0x00, 0x02]);
        expected.extend_from_slice(b"ab");
        expected.extend_from_slice(&[0x04, 0x00, 0x00, 0x00, 0x0F]);
        expected.extend_from_slice(&[0x00, 0x00, 0x00, 0x02]);
        expected.extend_from_slice(&[0x00, 0x00, 0x00, 0x01]);
        expected.extend_from_slice(b"x");
        expected.extend_from_slice(&[0x00, 0x00, 0x00, 0x02]);
        expected.extend_from_slice(b"yz");

        assert_eq!(encoded, expected);
    }

    #[test]
    fn field_boundaries_are_unambiguous() {
        let a = CanonicalWriter::new("D")
            .string(0, "ab")
            .string(1, "c")
            .build();
        let b = CanonicalWriter::new("D")
            .string(0, "a")
            .string(1, "bc")
            .build();
        assert_ne!(a, b);
    }

    #[test]
    fn non_ascii_domain_and_string_lengths_are_utf8_bytes() {
        let encoded = CanonicalWriter::new("é").string(0, "日").build();
        assert_eq!(
            encoded,
            [
                &[0, 0, 0, 2][..],
                "é".as_bytes(),
                &[0, 0, 0, 0, 3],
                "日".as_bytes()
            ]
            .concat()
        );
    }

    #[test]
    fn negative_int_is_twos_complement() {
        let encoded = CanonicalWriter::new("").int(0, -1).build();
        assert_eq!(&encoded[9..], &[0xFF; 4]);
    }
}

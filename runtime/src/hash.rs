pub(crate) fn matches_hex(bytes: &[u8], expected: &str) -> bool {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    expected.len() == bytes.len() * 2
        && expected
            .as_bytes()
            .chunks_exact(2)
            .zip(bytes)
            .all(|(pair, &byte)| pair == [HEX[(byte >> 4) as usize], HEX[(byte & 15) as usize]])
}

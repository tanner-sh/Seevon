//! Source text encoding helpers for UTF-8 and legacy GBK/GB18030 repositories.
//! Raw patch export/apply must preserve original bytes; these helpers serve display decoding
//! and encoding-preserving text read/write (e.g. ACP `fs/read_text_file` & `fs/write_text_file`).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextEncoding {
    Utf8,
    Utf8Bom,
    Gb18030,
}

/// Decode a source text file into UTF-8 while recording its detected encoding.
/// Returns `None` for binary data (NUL byte) or bytes that are neither valid UTF-8 nor GB18030.
pub fn decode_source_text(bytes: &[u8]) -> Option<(String, TextEncoding)> {
    if bytes.contains(&0) {
        return None;
    }
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF])
        && let Ok(text) = std::str::from_utf8(rest)
    {
        return Some((text.to_owned(), TextEncoding::Utf8Bom));
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return Some((text.to_owned(), TextEncoding::Utf8));
    }
    let decoded = encoding_rs::GB18030.decode_without_bom_handling_and_without_replacement(bytes)?;
    Some((decoded.into_owned(), TextEncoding::Gb18030))
}

/// Encode UTF-8 text back into the original file encoding.
pub fn encode_source_text(text: &str, encoding: TextEncoding) -> Vec<u8> {
    match encoding {
        TextEncoding::Utf8 => text.as_bytes().to_vec(),
        TextEncoding::Utf8Bom => {
            let mut out = Vec::with_capacity(text.len() + 3);
            out.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
            out.extend_from_slice(text.as_bytes());
            out
        }
        TextEncoding::Gb18030 => {
            let (encoded, _, _) = encoding_rs::GB18030.encode(text);
            encoded.into_owned()
        }
    }
}

/// Decode unified diff bytes for human-readable display.
/// A single git diff can mix UTF-8 paths/headers with GBK/GB18030 source lines, so
/// when whole-buffer UTF-8 decoding fails, decode line by line (UTF-8 first, then GB18030).
pub fn decode_diff_display(bytes: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_owned();
    }
    let mut out = String::with_capacity(bytes.len());
    for line in bytes.split_inclusive(|&b| b == b'\n') {
        if let Ok(s) = std::str::from_utf8(line) {
            out.push_str(s);
        } else {
            let (decoded, _, _) = encoding_rs::GB18030.decode(line);
            out.push_str(&decoded);
        }
    }
    out
}

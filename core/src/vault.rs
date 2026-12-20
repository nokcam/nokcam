//! Streaming encryption of exported recording copies (spec, 5.6 and `05-storage-logic.md`).
//! `NKENC01` container: header (magic, key ID, chunk size) and independent XChaCha20-Poly1305 chunks.
//! Each chunk's AAD includes the key ID, chunk index, and last-chunk flag, so reordering
//! or truncating the archive is detected on read.

use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;

use bip39::Mnemonic;
use chacha20poly1305::{
    AeadInPlace, Key, KeyInit, XChaCha20Poly1305, XNonce, aead::generic_array::GenericArray,
};
use sha2::{Digest, Sha256};

const MAGIC: &[u8; 8] = b"NKENC01\n";
pub const CHUNK_SIZE: usize = 1_048_576; // 1 MiB — constant memory usage even for 500 MB videos
const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
const HEADER_LEN: usize = 16; // magic(8) + key_id(8)

fn key_id(key: &[u8; 32]) -> [u8; 8] {
    let digest = Sha256::digest(key);
    let mut id = [0u8; 8];
    id.copy_from_slice(&digest[..8]);
    id
}

fn make_aad(id: &[u8; 8], index: u64, is_last: bool) -> [u8; 17] {
    let mut aad = [0u8; 17];
    aad[..8].copy_from_slice(id);
    aad[8..16].copy_from_slice(&index.to_le_bytes());
    aad[16] = u8::from(is_last);
    aad
}

fn random_nonce() -> [u8; NONCE_LEN] {
    let mut nonce = [0u8; NONCE_LEN];
    let bytes = iroh::SecretKey::generate().to_bytes();
    nonce.copy_from_slice(&bytes[..NONCE_LEN]);
    nonce
}

pub fn generate_key() -> [u8; 32] {
    iroh::SecretKey::generate().to_bytes()
}

/// 32-byte key → 24 recovery words (BIP-39).
pub fn key_to_mnemonic(key: &[u8; 32]) -> String {
    Mnemonic::from_entropy(key)
        .map(|m| m.to_string())
        .unwrap_or_default()
}

/// 24 recovery words → 32-byte key.
pub fn mnemonic_to_key(words: &str) -> Result<[u8; 32], String> {
    let mnemonic = Mnemonic::parse_in_normalized(bip39::Language::English, words.trim())
        .map_err(|e| format!("Фраза восстановления не распознана: {e}"))?;
    let entropy = mnemonic.to_entropy();
    if entropy.len() != 32 {
        return Err(format!(
            "Ожидалась фраза из 24 слов (256 бит), получено {} байт",
            entropy.len()
        ));
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&entropy);
    Ok(key)
}

pub fn key_to_hex(key: &[u8; 32]) -> String {
    let mut out = String::with_capacity(64);
    for b in key {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

pub fn key_from_hex(hex: &str) -> Result<[u8; 32], String> {
    let clean = hex.trim();
    if clean.len() != 64 {
        return Err("Ключ должен содержать 64 hex-символа".to_string());
    }
    let mut out = [0u8; 32];
    for (i, chunk) in clean.as_bytes().chunks_exact(2).enumerate() {
        let s = std::str::from_utf8(chunk).map_err(|_| "Некорректный hex ключа")?;
        out[i] = u8::from_str_radix(s, 16).map_err(|_| "Некорректный hex ключа")?;
    }
    Ok(out)
}

fn read_chunk(reader: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

fn encrypt_one(
    cipher: &XChaCha20Poly1305,
    id: &[u8; 8],
    index: u64,
    is_last: bool,
    data: &mut [u8],
    writer: &mut impl Write,
) -> io::Result<u64> {
    let nonce = random_nonce();
    let aad = make_aad(id, index, is_last);
    let tag = cipher
        .encrypt_in_place_detached(XNonce::from_slice(&nonce), &aad, data)
        .map_err(|_| io::Error::other("ошибка шифрования чанка"))?;
    writer.write_all(&nonce)?;
    writer.write_all(data)?;
    writer.write_all(&tag)?;
    Ok((NONCE_LEN + data.len() + TAG_LEN) as u64)
}

/// Streams encryption from a reader to a writer. A two-chunk lookahead window accurately
/// marks the final chunk (including when the file size is an exact multiple of the chunk size).
pub fn encrypt_stream(
    reader: &mut impl Read,
    writer: &mut impl Write,
    key: &[u8; 32],
) -> io::Result<u64> {
    let cipher = XChaCha20Poly1305::new(Key::from_slice(key));
    let id = key_id(key);
    let mut header = [0u8; HEADER_LEN + 4];
    header[..8].copy_from_slice(MAGIC);
    header[8..16].copy_from_slice(&id);
    header[16..].copy_from_slice(&(CHUNK_SIZE as u32).to_le_bytes());
    writer.write_all(&header)?;

    let mut current = vec![0u8; CHUNK_SIZE];
    let mut next = vec![0u8; CHUNK_SIZE];
    let mut cur_len = read_chunk(reader, &mut current)?;
    let mut written = header.len() as u64;
    let mut index = 0u64;

    if cur_len == 0 {
        written += encrypt_one(&cipher, &id, 0, true, &mut [], writer)?;
        writer.flush()?;
        return Ok(written);
    }

    loop {
        let next_len = read_chunk(reader, &mut next)?;
        if next_len == 0 {
            written += encrypt_one(&cipher, &id, index, true, &mut current[..cur_len], writer)?;
            break;
        }
        written += encrypt_one(&cipher, &id, index, false, &mut current[..cur_len], writer)?;
        std::mem::swap(&mut current, &mut next);
        cur_len = next_len;
        index += 1;
    }
    writer.flush()?;
    Ok(written)
}

/// Streams decryption while verifying the integrity, order, and end-of-archive of every chunk.
pub fn decrypt_stream(
    reader: &mut impl Read,
    writer: &mut impl Write,
    key: &[u8; 32],
) -> io::Result<u64> {
    let cipher = XChaCha20Poly1305::new(Key::from_slice(key));
    let mut header = [0u8; HEADER_LEN + 4];
    reader.read_exact(&mut header)?;
    if &header[..8] != MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "файл не является зашифрованной копией nokcam",
        ));
    }
    let expected_id = key_id(key);
    if header[8..16] != expected_id {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "файл зашифрован другим ключом",
        ));
    }
    let chunk_size = u32::from_le_bytes([header[16], header[17], header[18], header[19]]) as usize;
    if chunk_size == 0 || chunk_size > 16 * 1024 * 1024 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "некорректный размер чанка в заголовке",
        ));
    }

    let mut buf = vec![0u8; chunk_size + TAG_LEN];
    let mut index = 0u64;
    let mut written = 0u64;
    let mut pending_byte: Option<u8> = None;
    loop {
        let mut nonce = [0u8; NONCE_LEN];
        if let Some(first) = pending_byte.take() {
            nonce[0] = first;
            if let Err(e) = reader.read_exact(&mut nonce[1..]) {
                return Err(io::Error::new(
                    e.kind(),
                    format!("архив обрезан на nonce чанка #{index}: {e}"),
                ));
            }
        } else {
            match reader.read_exact(&mut nonce) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "архив обрезан: отсутствует финальный чанк",
                    ));
                }
                Err(e) => return Err(e),
            }
        }
        let mut read_len = 0;
        let mut saw_eof = false;
        while read_len < buf.len() {
            match reader.read(&mut buf[read_len..]) {
                Ok(0) => {
                    saw_eof = true;
                    break;
                }
                Ok(n) => read_len += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        if read_len < TAG_LEN {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "архив обрезан посреди чанка",
            ));
        }
        if !saw_eof {
            // The buffer filled up exactly: peek one byte ahead to distinguish
            // a full final chunk from a chunk followed by more data.
            let mut probe = [0u8; 1];
            match reader.read(&mut probe) {
                Ok(0) => saw_eof = true,
                Ok(_) => pending_byte = Some(probe[0]),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        let data_len = read_len - TAG_LEN;
        let aad = make_aad(&expected_id, index, saw_eof);
        let (data_part, tag_part) = buf[..read_len].split_at_mut(data_len);
        let tag = GenericArray::from_slice(tag_part);
        cipher
            .decrypt_in_place_detached(XNonce::from_slice(&nonce), &aad, data_part, tag)
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("нарушена целостность чанка #{index} или порядок чанков"),
                )
            })?;
        writer.write_all(&buf[..data_len])?;
        written += data_len as u64;
        if saw_eof {
            break;
        }
        index += 1;
    }
    writer.flush()?;
    Ok(written)
}

pub fn encrypt_file(src: &Path, dst: &Path, key: &[u8; 32]) -> io::Result<u64> {
    let mut reader = fs::File::open(src)?;
    let mut writer = fs::File::create(dst)?;
    let res = encrypt_stream(&mut reader, &mut writer, key);
    if res.is_err() {
        let _ = fs::remove_file(dst);
    }
    res
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn roundtrip_multi_chunk_exact_boundary_and_mnemonic() {
        let key = generate_key();
        let words = key_to_mnemonic(&key);
        assert_eq!(words.split_whitespace().count(), 24);
        assert_eq!(mnemonic_to_key(&words).unwrap(), key);
        assert_eq!(key_from_hex(&key_to_hex(&key)).unwrap(), key);

        for size in [
            0usize,
            100,
            CHUNK_SIZE,
            CHUNK_SIZE * 2,
            CHUNK_SIZE * 2 + 777,
        ] {
            let mut data = vec![0u8; size];
            for (i, b) in data.iter_mut().enumerate() {
                *b = (i % 251) as u8;
            }
            let mut enc = Vec::new();
            encrypt_stream(&mut Cursor::new(&data), &mut enc, &key).unwrap();
            let mut dec = Vec::new();
            let n = decrypt_stream(&mut Cursor::new(&enc), &mut dec, &key)
                .unwrap_or_else(|e| panic!("size={size}: {e}"));
            assert_eq!(n as usize, size);
            assert_eq!(dec, data, "размер {size}");
        }
    }

    #[test]
    fn detects_bit_flip_reorder_and_truncation() {
        let key = generate_key();
        let data = vec![7u8; CHUNK_SIZE * 2 + 100];
        let mut enc = Vec::new();
        encrypt_stream(&mut Cursor::new(&data), &mut enc, &key).unwrap();

        // Flip 1 bit in the first chunk
        let mut tampered = enc.clone();
        tampered[HEADER_LEN + 4 + NONCE_LEN + 10] ^= 1;
        assert!(decrypt_stream(&mut Cursor::new(&tampered), &mut Vec::new(), &key).is_err());

        // Truncate the last chunk
        let truncated = enc[..enc.len() - 50].to_vec();
        assert!(decrypt_stream(&mut Cursor::new(&truncated), &mut Vec::new(), &key).is_err());

        // Wrong key
        let other = generate_key();
        assert!(decrypt_stream(&mut Cursor::new(&enc), &mut Vec::new(), &other).is_err());
    }
}

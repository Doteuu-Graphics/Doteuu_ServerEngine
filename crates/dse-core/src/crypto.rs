//! 백업 암호화 (M3-4, M3 명세 §8, D-054)
//!
//! 사용자가 정한 암호에서 Argon2id로 키를 만들고, 파일을 1MiB 조각마다 AES-256-GCM으로 암호화한다.
//! 조각의 nonce는 `무작위 7바이트 + 조각 번호 4바이트 + 마지막 조각 표시 1바이트`(STREAM 방식)라서
//! 조각을 빼거나 순서를 바꾸거나 뒤를 잘라 내면 복호화가 실패한다. 헤더 전체를 모든 조각의 추가 인증 데이터로 쓴다.
//!
//! ```text
//! "DSEENC1\n"
//! version u8 = 1, kdf u8 = 1 (Argon2id)
//! m_cost u32 (KiB), t_cost u32, p_cost u32   (리틀 엔디언)
//! salt [16], nonce_prefix [7], chunk_size u32
//! key_check [16]   HMAC-SHA256(키, "DSE backup key check")의 앞 16바이트 — 암호가 틀렸는지 먼저 알려 준다
//! 조각들: 암호문 + 태그 16바이트 (마지막 조각은 짧거나 비어 있을 수 있다)
//! ```

use std::{
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
};

use ring::{aead, hmac};
use serde::{Deserialize, Serialize};

use crate::{CoreError, CoreResult};

pub const MAGIC: &[u8; 8] = b"DSEENC1\n";
/// 암호화한 백업 파일 확장자 (`<이름>.dsebak.enc`)
pub const ENCRYPTED_EXT: &str = "enc";
const VERSION: u8 = 1;
const KDF_ARGON2ID: u8 = 1;
const SALT_LEN: usize = 16;
const PREFIX_LEN: usize = 7;
const CHECK_LEN: usize = 16;
const TAG_LEN: usize = 16;
const HEADER_LEN: usize = 8 + 2 + 12 + SALT_LEN + PREFIX_LEN + 4 + CHECK_LEN;
pub const CHUNK_SIZE: usize = 1024 * 1024;
/// 남의 파일이 엄청난 메모리·시간을 요구하지 못하게 막는 상한
const MAX_M_COST: u32 = 1024 * 1024;
const MAX_T_COST: u32 = 16;
const MAX_CHUNK: u32 = 16 * 1024 * 1024;
pub const MIN_PASSWORD_CHARS: usize = 8;
pub const MAX_PASSWORD_BYTES: usize = 256;

/// Argon2id 설정. 기본값은 RFC 9106의 메모리 64MiB 권장값(반복 3, 병렬 1)이다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct KdfParams {
    pub m_cost: u32,
    pub t_cost: u32,
    pub p_cost: u32,
}

impl Default for KdfParams {
    fn default() -> Self {
        Self { m_cost: 64 * 1024, t_cost: 3, p_cost: 1 }
    }
}

/// 암호에서 만든 키. 같은 소금·설정이면 어느 기기에서든 같은 키가 나온다.
#[derive(Clone, Serialize, Deserialize)]
pub struct BackupKey {
    pub params: KdfParams,
    #[serde(with = "hex_bytes")]
    pub salt: Vec<u8>,
    #[serde(with = "hex_bytes")]
    key: Vec<u8>,
}

impl std::fmt::Debug for BackupKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BackupKey").field("params", &self.params).finish_non_exhaustive()
    }
}

impl BackupKey {
    /// 새 소금으로 키를 만든다 (암호 설정)
    pub fn create(password: &str) -> CoreResult<Self> {
        validate_password(password)?;
        let mut salt = vec![0u8; SALT_LEN];
        getrandom::fill(&mut salt).map_err(|e| CoreError::Internal(format!("no randomness: {e}")))?;
        Self::derive(password, &salt, KdfParams::default())
    }

    /// 파일 헤더의 소금·설정으로 키를 다시 만든다 (다른 기기에서 복원)
    pub fn derive(password: &str, salt: &[u8], params: KdfParams) -> CoreResult<Self> {
        if params.m_cost > MAX_M_COST || params.t_cost > MAX_T_COST || params.p_cost == 0 || params.p_cost > 16 {
            return Err(CoreError::InvalidInput("unsupported key settings".into()));
        }
        let argon = argon2::Argon2::new(
            argon2::Algorithm::Argon2id,
            argon2::Version::V0x13,
            argon2::Params::new(params.m_cost, params.t_cost, params.p_cost, Some(32))
                .map_err(|e| CoreError::InvalidInput(format!("bad key settings: {e}")))?,
        );
        let mut key = vec![0u8; 32];
        argon
            .hash_password_into(password.as_bytes(), salt, &mut key)
            .map_err(|e| CoreError::Internal(format!("cannot derive key: {e}")))?;
        Ok(Self { params, salt: salt.to_vec(), key })
    }

    /// 두 키가 같은지 (상수 시간 비교)
    pub fn matches(&self, other: &BackupKey) -> bool {
        self.key.len() == other.key.len()
            && self.key.iter().zip(&other.key).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
    }

    fn check(&self) -> [u8; CHECK_LEN] {
        let tag = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, &self.key), b"DSE backup key check");
        let mut out = [0u8; CHECK_LEN];
        out.copy_from_slice(&tag.as_ref()[..CHECK_LEN]);
        out
    }

    fn aead(&self) -> aead::LessSafeKey {
        aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_256_GCM, &self.key).expect("32-byte key"))
    }
}

pub fn validate_password(password: &str) -> CoreResult<()> {
    if password.chars().count() < MIN_PASSWORD_CHARS {
        return Err(CoreError::InvalidInput(format!(
            "the password must be at least {MIN_PASSWORD_CHARS} characters"
        )));
    }
    if password.len() > MAX_PASSWORD_BYTES {
        return Err(CoreError::InvalidInput("the password is too long".into()));
    }
    Ok(())
}

/// 암호화 파일 헤더
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub params: KdfParams,
    pub salt: [u8; SALT_LEN],
    prefix: [u8; PREFIX_LEN],
    chunk_size: u32,
    check: [u8; CHECK_LEN],
}

impl Header {
    fn bytes(&self) -> [u8; HEADER_LEN] {
        let mut out = [0u8; HEADER_LEN];
        let mut w = &mut out[..];
        w.write_all(MAGIC).expect("fits");
        w.write_all(&[VERSION, KDF_ARGON2ID]).expect("fits");
        for v in [self.params.m_cost, self.params.t_cost, self.params.p_cost] {
            w.write_all(&v.to_le_bytes()).expect("fits");
        }
        w.write_all(&self.salt).expect("fits");
        w.write_all(&self.prefix).expect("fits");
        w.write_all(&self.chunk_size.to_le_bytes()).expect("fits");
        w.write_all(&self.check).expect("fits");
        out
    }

    fn parse(b: &[u8; HEADER_LEN]) -> Option<Self> {
        if &b[..8] != MAGIC || b[8] != VERSION || b[9] != KDF_ARGON2ID {
            return None;
        }
        let u32_at = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().expect("4 bytes"));
        let params = KdfParams { m_cost: u32_at(10), t_cost: u32_at(14), p_cost: u32_at(18) };
        let mut at = 22;
        let mut take = |n: usize| {
            let s = &b[at..at + n];
            at += n;
            s
        };
        let salt = take(SALT_LEN).try_into().ok()?;
        let prefix = take(PREFIX_LEN).try_into().ok()?;
        let chunk_size = u32::from_le_bytes(take(4).try_into().ok()?);
        let check = take(CHECK_LEN).try_into().ok()?;
        if chunk_size == 0 || chunk_size > MAX_CHUNK {
            return None;
        }
        Some(Self { params, salt, prefix, chunk_size, check })
    }
}

/// 파일이 이 형식으로 암호화돼 있으면 헤더를 돌려준다
pub fn read_header(path: &Path) -> CoreResult<Option<Header>> {
    let mut file = fs::File::open(path).map_err(|e| CoreError::io(path, e))?;
    let mut buf = [0u8; HEADER_LEN];
    match file.read_exact(&mut buf) {
        Ok(()) => Ok(Header::parse(&buf)),
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(None),
        Err(e) => Err(CoreError::io(path, e)),
    }
}

fn nonce(prefix: &[u8; PREFIX_LEN], counter: u32, last: bool) -> aead::Nonce {
    let mut n = [0u8; 12];
    n[..PREFIX_LEN].copy_from_slice(prefix);
    n[PREFIX_LEN..PREFIX_LEN + 4].copy_from_slice(&counter.to_be_bytes());
    n[11] = u8::from(last);
    aead::Nonce::assume_unique_for_key(n)
}

/// `src`를 암호화해 `dst`에 쓴다. 반환: 원본 바이트 수
pub fn encrypt_file(src: &Path, dst: &Path, key: &BackupKey, progress: &mut dyn FnMut(u64)) -> CoreResult<u64> {
    let mut prefix = [0u8; PREFIX_LEN];
    getrandom::fill(&mut prefix).map_err(|e| CoreError::Internal(format!("no randomness: {e}")))?;
    let header = Header {
        params: key.params,
        salt: key.salt.as_slice().try_into().map_err(|_| CoreError::Internal("bad salt".into()))?,
        prefix,
        chunk_size: CHUNK_SIZE as u32,
        check: key.check(),
    };
    let aad = header.bytes();
    let sealing = key.aead();
    let mut input = BufReader::with_capacity(CHUNK_SIZE, fs::File::open(src).map_err(|e| CoreError::io(src, e))?);
    let mut out = io::BufWriter::new(fs::File::create(dst).map_err(|e| CoreError::io(dst, e))?);
    out.write_all(&aad).map_err(|e| CoreError::io(dst, e))?;
    let mut buf = Vec::with_capacity(CHUNK_SIZE + TAG_LEN);
    let mut counter: u32 = 0;
    let mut total = 0u64;
    loop {
        buf.clear();
        (&mut input).take(CHUNK_SIZE as u64).read_to_end(&mut buf).map_err(|e| CoreError::io(src, e))?;
        // 뒤에 읽을 것이 없으면 이것이 마지막 조각이다 (빈 파일은 빈 조각 하나)
        let last = input.fill_buf().map_err(|e| CoreError::io(src, e))?.is_empty();
        total += buf.len() as u64;
        sealing
            .seal_in_place_append_tag(nonce(&prefix, counter, last), aead::Aad::from(&aad[..]), &mut buf)
            .map_err(|_| CoreError::Internal("encryption failed".into()))?;
        out.write_all(&buf).map_err(|e| CoreError::io(dst, e))?;
        progress(total);
        if last {
            break;
        }
        counter = counter
            .checked_add(1)
            .ok_or_else(|| CoreError::InvalidInput("file is too large to encrypt".into()))?;
    }
    let file = out.into_inner().map_err(|e| CoreError::io(dst, e.into_error()))?;
    file.sync_all().map_err(|e| CoreError::io(dst, e))?;
    Ok(total)
}

/// 암호화 파일을 풀어 `dst`에 쓴다. 키는 파일의 소금·설정으로 `key_for`가 만든다(암호로 만들거나 저장된 키).
/// 암호가 틀리면 `InvalidInput`, 내용이 바뀌었거나 잘렸으면 `InvalidFile`이다.
pub fn decrypt_file(
    src: &Path,
    dst: &Path,
    key_for: &dyn Fn(&Header) -> CoreResult<BackupKey>,
    progress: &mut dyn FnMut(u64),
) -> CoreResult<u64> {
    let damaged = |m: &str| CoreError::InvalidFile { path: src.to_owned(), message: m.into() };
    let mut input = BufReader::with_capacity(CHUNK_SIZE + TAG_LEN, fs::File::open(src).map_err(|e| CoreError::io(src, e))?);
    let mut aad = [0u8; HEADER_LEN];
    input.read_exact(&mut aad).map_err(|_| damaged("not an encrypted backup"))?;
    let header = Header::parse(&aad).ok_or_else(|| damaged("not an encrypted backup"))?;
    let key = key_for(&header)?;
    if key.check() != header.check {
        return Err(CoreError::InvalidInput("the backup password is wrong".into()));
    }
    let opening = key.aead();
    let mut out = io::BufWriter::new(fs::File::create(dst).map_err(|e| CoreError::io(dst, e))?);
    let step = header.chunk_size as usize + TAG_LEN;
    let mut buf = Vec::with_capacity(step);
    let mut counter: u32 = 0;
    let mut total = 0u64;
    loop {
        buf.clear();
        (&mut input).take(step as u64).read_to_end(&mut buf).map_err(|e| CoreError::io(src, e))?;
        if buf.len() < TAG_LEN {
            return Err(damaged("the encrypted backup is cut short"));
        }
        let last = input.fill_buf().map_err(|e| CoreError::io(src, e))?.is_empty();
        let plain = opening
            .open_in_place(nonce(&header.prefix, counter, last), aead::Aad::from(&aad[..]), &mut buf)
            .map_err(|_| damaged("the encrypted backup was changed or cut short"))?;
        total += plain.len() as u64;
        out.write_all(plain).map_err(|e| CoreError::io(dst, e))?;
        progress(total);
        if last {
            break;
        }
        counter = counter.checked_add(1).ok_or_else(|| damaged("too many chunks"))?;
    }
    let file = out.into_inner().map_err(|e| CoreError::io(dst, e.into_error()))?;
    file.sync_all().map_err(|e| CoreError::io(dst, e))?;
    Ok(total)
}

mod hex_bytes {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&bytes.iter().map(|b| format!("{b:02x}")).collect::<String>())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(d)?;
        if text.len() % 2 != 0 {
            return Err(D::Error::custom("odd hex length"));
        }
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).map_err(D::Error::custom))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 시험은 빠르게: 메모리 8MiB, 반복 1
    fn quick(password: &str) -> BackupKey {
        BackupKey::derive(password, &[7u8; SALT_LEN], KdfParams { m_cost: 8 * 1024, t_cost: 1, p_cost: 1 }).unwrap()
    }

    fn round_trip(len: usize) {
        let tmp = tempfile::tempdir().unwrap();
        let (src, enc, dec) = (tmp.path().join("a"), tmp.path().join("a.enc"), tmp.path().join("b"));
        let data: Vec<u8> = (0..len).map(|i| (i * 31 % 251) as u8).collect();
        fs::write(&src, &data).unwrap();
        let key = quick("correct horse");
        assert_eq!(encrypt_file(&src, &enc, &key, &mut |_| {}).unwrap(), len as u64);
        let raw = fs::read(&enc).unwrap();
        assert!(raw.starts_with(MAGIC));
        if len >= 64 {
            assert!(!raw.windows(64).any(|w| w == &data[..64]), "plain text leaked");
        }
        let got = decrypt_file(&enc, &dec, &|h| BackupKey::derive("correct horse", &h.salt, h.params), &mut |_| {}).unwrap();
        assert_eq!(got, len as u64);
        assert_eq!(fs::read(&dec).unwrap(), data);
    }

    #[test]
    fn round_trips_at_chunk_boundaries() {
        for len in [0, 1, CHUNK_SIZE - 1, CHUNK_SIZE, CHUNK_SIZE + 1, 2 * CHUNK_SIZE] {
            round_trip(len);
        }
    }

    #[test]
    fn wrong_password_and_tampering_are_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, enc, dec) = (tmp.path().join("a"), tmp.path().join("a.enc"), tmp.path().join("b"));
        fs::write(&src, vec![5u8; CHUNK_SIZE + 500]).unwrap();
        encrypt_file(&src, &enc, &quick("right password"), &mut |_| {}).unwrap();
        let open = |path: &Path, password: &'static str| {
            decrypt_file(path, &dec, &move |h| BackupKey::derive(password, &h.salt, h.params), &mut |_| {})
        };
        assert!(matches!(open(&enc, "wrong password"), Err(CoreError::InvalidInput(_))));

        let raw = fs::read(&enc).unwrap();
        // 내용 한 바이트
        let mut flipped = raw.clone();
        flipped[HEADER_LEN + 10] ^= 1;
        let bad = tmp.path().join("bad.enc");
        fs::write(&bad, &flipped).unwrap();
        assert!(matches!(open(&bad, "right password"), Err(CoreError::InvalidFile { .. })));
        // 헤더(추가 인증 데이터)
        let mut header = raw.clone();
        header[HEADER_LEN - CHECK_LEN - 1] ^= 1;
        fs::write(&bad, &header).unwrap();
        assert!(open(&bad, "right password").is_err());
        // 마지막 조각을 통째로 잘라 냄 → 앞 조각이 마지막이 아니라서 실패
        fs::write(&bad, &raw[..HEADER_LEN + CHUNK_SIZE + TAG_LEN]).unwrap();
        assert!(matches!(open(&bad, "right password"), Err(CoreError::InvalidFile { .. })));
        // 꼬리 몇 바이트
        fs::write(&bad, &raw[..raw.len() - 3]).unwrap();
        assert!(open(&bad, "right password").is_err());
        // 암호화 파일이 아님
        fs::write(&bad, b"PK\x03\x04 not encrypted").unwrap();
        assert!(matches!(open(&bad, "right password"), Err(CoreError::InvalidFile { .. })));
        assert!(read_header(&bad).unwrap().is_none());
        assert!(read_header(&enc).unwrap().is_some());
    }

    #[test]
    fn keys_are_reproducible_and_passwords_validated() {
        let a = quick("same password");
        let b = quick("same password");
        assert_eq!(a.check(), b.check());
        assert_ne!(a.check(), quick("other password").check());
        assert!(BackupKey::create("short").is_err());
        assert!(validate_password(&"x".repeat(300)).is_err());
        // 저장 형식: 키는 16진수 문자열이고 디버그 출력에는 나오지 않는다
        let json = serde_json::to_string(&a).unwrap();
        let back: BackupKey = serde_json::from_str(&json).unwrap();
        assert_eq!(back.check(), a.check());
        assert!(!format!("{a:?}").contains(&json[json.find("\"key\"").unwrap() + 7..][..16]));
        // 지나친 설정은 거부
        assert!(BackupKey::derive("password1", &[0; 16], KdfParams { m_cost: u32::MAX, t_cost: 1, p_cost: 1 }).is_err());
    }
}

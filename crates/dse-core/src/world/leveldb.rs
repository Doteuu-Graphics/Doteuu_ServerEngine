//! 베드락 월드 LevelDB 읽기 전용 집계 (M2.6-6)
//!
//! 서버가 꺼져 있을 때만 읽는다. 라이브러리 없이 필요한 만큼만 해석한다.
//!
//! - `CURRENT` → `MANIFEST-*`에서 지금 쓰는 테이블 파일과 로그 번호를 읽는다. 해석하지 못하면 폴더의 모든 파일을 읽는다.
//! - 테이블(`.ldb`): 꼬리 → 색인 블록 → 데이터 블록. BDS는 블록을 raw deflate(4) 또는 zlib(2)으로 압축한다.
//! - 로그(`.log`): 32KB 블록의 레코드를 이어 붙인 쓰기 묶음(WriteBatch).
//! - 같은 키가 여러 파일에 있으면 시퀀스 번호가 큰 쪽이 최신이다. 청크는 버전 키(태그 44, 옛 형식 118)로 센다.

use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};

use flate2::read::{DeflateDecoder, ZlibDecoder};

const TABLE_MAGIC: u64 = 0xdb47_7524_8b80_fb57;
const FOOTER: usize = 48;
const LOG_BLOCK: usize = 32 * 1024;
/// 블록 하나의 상한 (손상된 파일이 메모리를 늘리지 못하게)
const MAX_BLOCK: u64 = 64 * 1024 * 1024;
const TAG_VERSION: u8 = 44;
const TAG_VERSION_OLD: u8 = 118;

/// 청크 위치 (차원, x, z)
pub type ChunkPos = (i32, i32, i32);

/// 집계 결과: 살아 있는 청크와 읽은 양
#[derive(Debug, Default)]
pub struct Census {
    pub chunks: HashSet<ChunkPos>,
    /// 읽은 파일 수
    pub files: u64,
    /// 해석하지 못해 건너뛴 블록·레코드 수
    pub skipped: u64,
    /// 파일 목록을 MANIFEST에서 읽었는지
    pub from_manifest: bool,
}

/// 집계 중 계속할지 묻는다 (서버가 시작되면 멈춘다)
pub type KeepGoing<'a> = &'a dyn Fn() -> bool;

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
}

fn varint(buf: &[u8], at: &mut usize) -> io::Result<u64> {
    let mut result = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = *buf.get(*at).ok_or_else(|| invalid("truncated varint"))?;
        *at += 1;
        result |= u64::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            return Ok(result);
        }
    }
    Err(invalid("varint too long"))
}

fn slice<'a>(buf: &'a [u8], at: &mut usize) -> io::Result<&'a [u8]> {
    let len = varint(buf, at)? as usize;
    let end = at.checked_add(len).filter(|end| *end <= buf.len()).ok_or_else(|| invalid("truncated slice"))?;
    let out = &buf[*at..end];
    *at = end;
    Ok(out)
}

/// 청크 키면 (위치, 태그)
fn chunk_key(key: &[u8]) -> Option<(ChunkPos, u8)> {
    let int = |at: usize| i32::from_le_bytes(key[at..at + 4].try_into().expect("4 bytes"));
    match key.len() {
        9 | 10 => Some(((0, int(0), int(4)), key[8])),
        13 | 14 => Some(((int(8), int(0), int(4)), key[12])),
        _ => None,
    }
}

/// 최신 값을 고르며 청크 버전 키만 모은다
#[derive(Default)]
struct Latest {
    versions: HashMap<ChunkPos, (u64, bool)>,
}

impl Latest {
    fn see(&mut self, user_key: &[u8], seq: u64, alive: bool) {
        let Some((pos, tag)) = chunk_key(user_key) else { return };
        let is_version = matches!((user_key.len(), tag), (9 | 13, TAG_VERSION | TAG_VERSION_OLD));
        if !is_version {
            return;
        }
        let slot = self.versions.entry(pos).or_insert((0, false));
        if seq >= slot.0 {
            *slot = (seq, alive);
        }
    }
}

/// 테이블 블록 하나를 읽어 압축을 푼다
fn read_block(file: &mut File, offset: u64, size: u64) -> io::Result<Vec<u8>> {
    if size > MAX_BLOCK {
        return Err(invalid("block too large"));
    }
    let mut raw = vec![0u8; size as usize + 5];
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(&mut raw)?;
    let kind = raw[size as usize];
    raw.truncate(size as usize);
    let mut out = Vec::new();
    match kind {
        0 => return Ok(raw),
        2 => ZlibDecoder::new(&raw[..]).take(MAX_BLOCK).read_to_end(&mut out)?,
        4 => DeflateDecoder::new(&raw[..]).take(MAX_BLOCK).read_to_end(&mut out)?,
        _ => return Err(invalid("unsupported block compression")),
    };
    Ok(out)
}

/// 블록 안의 (키, 값) 항목. 키는 앞 항목과 공유하는 부분을 빼고 저장돼 있다.
fn block_entries(block: &[u8], mut each: impl FnMut(&[u8], &[u8])) -> io::Result<()> {
    if block.len() < 4 {
        return Err(invalid("short block"));
    }
    let restarts = u32::from_le_bytes(block[block.len() - 4..].try_into().expect("4 bytes")) as usize;
    let end = block
        .len()
        .checked_sub(4 + restarts.checked_mul(4).ok_or_else(|| invalid("bad restarts"))?)
        .ok_or_else(|| invalid("bad restarts"))?;
    let mut at = 0;
    let mut key: Vec<u8> = Vec::new();
    while at < end {
        let shared = varint(block, &mut at)? as usize;
        let own = varint(block, &mut at)? as usize;
        let value_len = varint(block, &mut at)? as usize;
        if shared > key.len() || at + own + value_len > end {
            return Err(invalid("bad block entry"));
        }
        key.truncate(shared);
        key.extend_from_slice(&block[at..at + own]);
        at += own;
        each(&key, &block[at..at + value_len]);
        at += value_len;
    }
    Ok(())
}

fn read_table(path: &Path, latest: &mut Latest, skipped: &mut u64, keep_going: KeepGoing) -> io::Result<()> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    if len < FOOTER as u64 {
        return Err(invalid("table too short"));
    }
    let mut footer = [0u8; FOOTER];
    file.seek(SeekFrom::Start(len - FOOTER as u64))?;
    file.read_exact(&mut footer)?;
    if u64::from_le_bytes(footer[40..].try_into().expect("8 bytes")) != TABLE_MAGIC {
        return Err(invalid("not a table file"));
    }
    let mut at = 0;
    let _meta_offset = varint(&footer, &mut at)?;
    let _meta_size = varint(&footer, &mut at)?;
    let index_offset = varint(&footer, &mut at)?;
    let index_size = varint(&footer, &mut at)?;
    let index = read_block(&mut file, index_offset, index_size)?;
    let mut handles = Vec::new();
    block_entries(&index, |_, value| {
        let mut at = 0;
        if let (Ok(offset), Ok(size)) = (varint(value, &mut at), varint(value, &mut at)) {
            handles.push((offset, size));
        }
    })?;
    for (offset, size) in handles {
        if !keep_going() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let block = match read_block(&mut file, offset, size) {
            Ok(block) => block,
            Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                *skipped += 1;
                continue;
            }
            Err(e) => return Err(e),
        };
        let parsed = block_entries(&block, |key, _| {
            if key.len() >= 8 {
                let (user, trailer) = key.split_at(key.len() - 8);
                let tag = u64::from_le_bytes(trailer.try_into().expect("8 bytes"));
                latest.see(user, tag >> 8, tag & 0xff == 1);
            }
        });
        if parsed.is_err() {
            *skipped += 1;
        }
    }
    Ok(())
}

/// LevelDB 로그 형식(MANIFEST와 `.log`)의 레코드를 이어 붙여 넘긴다
fn log_records(bytes: &[u8], skipped: &mut u64, mut each: impl FnMut(&[u8])) {
    let mut record: Vec<u8> = Vec::new();
    let mut in_record = false;
    let mut block_start = 0;
    while block_start < bytes.len() {
        let block = &bytes[block_start..(block_start + LOG_BLOCK).min(bytes.len())];
        let mut at = 0;
        while at + 7 <= block.len() {
            let len = u16::from_le_bytes([block[at + 4], block[at + 5]]) as usize;
            let kind = block[at + 6];
            if kind == 0 || at + 7 + len > block.len() {
                break;
            }
            let data = &block[at + 7..at + 7 + len];
            at += 7 + len;
            match kind {
                1 => {
                    each(data);
                    in_record = false;
                }
                2 => {
                    record.clear();
                    record.extend_from_slice(data);
                    in_record = true;
                }
                3 if in_record => record.extend_from_slice(data),
                4 if in_record => {
                    record.extend_from_slice(data);
                    each(&record);
                    in_record = false;
                }
                _ => {
                    *skipped += 1;
                    in_record = false;
                }
            }
        }
        block_start += LOG_BLOCK;
    }
}

/// 쓰기 묶음: 시퀀스(8) 개수(4) 그리고 (종류, 키, 값) 반복
fn read_batch(batch: &[u8], latest: &mut Latest) -> io::Result<()> {
    if batch.len() < 12 {
        return Err(invalid("short batch"));
    }
    let seq = u64::from_le_bytes(batch[..8].try_into().expect("8 bytes"));
    let count = u32::from_le_bytes(batch[8..12].try_into().expect("4 bytes"));
    let mut at = 12;
    for index in 0..u64::from(count) {
        let kind = *batch.get(at).ok_or_else(|| invalid("truncated batch"))?;
        at += 1;
        let key = slice(batch, &mut at)?;
        match kind {
            1 => {
                slice(batch, &mut at)?;
                latest.see(key, seq + index, true);
            }
            0 => latest.see(key, seq + index, false),
            _ => return Err(invalid("bad batch entry")),
        }
    }
    Ok(())
}

struct Manifest {
    tables: Vec<u64>,
    log_number: u64,
}

/// MANIFEST의 버전 변경을 차례로 적용해 지금 쓰는 파일을 구한다
fn read_manifest(db: &Path) -> io::Result<Manifest> {
    let current = std::fs::read_to_string(db.join("CURRENT"))?;
    let name = current.trim();
    if !name.starts_with("MANIFEST-") || name.contains(['/', '\\']) {
        return Err(invalid("bad CURRENT"));
    }
    let bytes = std::fs::read(db.join(name))?;
    let mut live: HashSet<(u32, u64)> = HashSet::new();
    let mut log_number = 0;
    let mut error = None;
    let mut skipped = 0;
    log_records(&bytes, &mut skipped, |edit| {
        if error.is_some() {
            return;
        }
        let mut at = 0;
        let mut apply = || -> io::Result<()> {
            while at < edit.len() {
                match varint(edit, &mut at)? {
                    1 => {
                        slice(edit, &mut at)?;
                    }
                    2 => log_number = varint(edit, &mut at)?,
                    3 | 4 | 9 => {
                        varint(edit, &mut at)?;
                    }
                    5 => {
                        varint(edit, &mut at)?;
                        slice(edit, &mut at)?;
                    }
                    6 => {
                        let level = varint(edit, &mut at)? as u32;
                        let number = varint(edit, &mut at)?;
                        live.remove(&(level, number));
                    }
                    7 => {
                        let level = varint(edit, &mut at)? as u32;
                        let number = varint(edit, &mut at)?;
                        varint(edit, &mut at)?;
                        slice(edit, &mut at)?;
                        slice(edit, &mut at)?;
                        live.insert((level, number));
                    }
                    _ => return Err(invalid("unknown manifest field")),
                }
            }
            Ok(())
        };
        if let Err(e) = apply() {
            error = Some(e);
        }
    });
    if let Some(e) = error {
        return Err(e);
    }
    let mut tables: Vec<u64> = live.into_iter().map(|(_, n)| n).collect();
    tables.sort_unstable();
    Ok(Manifest { tables, log_number })
}

fn file_number(name: &str, ext: &str) -> Option<u64> {
    name.strip_suffix(ext)?.parse().ok()
}

/// 월드의 `db` 폴더에서 살아 있는 청크를 센다. 서버가 꺼져 있을 때 호출한다.
pub fn census(db: &Path, keep_going: KeepGoing) -> io::Result<Census> {
    let mut names: Vec<String> = std::fs::read_dir(db)?
        .flatten()
        .filter_map(|e| e.file_name().to_str().map(str::to_owned))
        .collect();
    names.sort();
    let manifest = read_manifest(db).ok();
    let mut out = Census { from_manifest: manifest.is_some(), ..Census::default() };
    let mut latest = Latest::default();
    let tables: Vec<String> = match &manifest {
        Some(m) => m
            .tables
            .iter()
            .filter_map(|n| {
                ["ldb", "sst"].iter().map(|ext| format!("{n:06}.{ext}")).find(|name| names.contains(name))
            })
            .collect(),
        None => names.iter().filter(|n| n.ends_with(".ldb") || n.ends_with(".sst")).cloned().collect(),
    };
    for name in tables {
        match read_table(&db.join(&name), &mut latest, &mut out.skipped, keep_going) {
            Ok(()) => out.files += 1,
            // 해석할 수 없는 파일은 건너뛰고 수를 알린다
            Err(e) if e.kind() == io::ErrorKind::InvalidData => out.skipped += 1,
            Err(e) => return Err(e),
        }
    }
    let min_log = manifest.as_ref().map_or(0, |m| m.log_number);
    for name in names.iter().filter(|n| file_number(n, ".log").is_some_and(|n| n >= min_log)) {
        if !keep_going() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let bytes = std::fs::read(db.join(name))?;
        let mut batches = Vec::new();
        log_records(&bytes, &mut out.skipped, |batch| batches.push(batch.to_vec()));
        for batch in batches {
            if read_batch(&batch, &mut latest).is_err() {
                out.skipped += 1;
            }
        }
        out.files += 1;
    }
    out.chunks = latest.versions.into_iter().filter(|(_, (_, alive))| *alive).map(|(pos, _)| pos).collect();
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::Write;

    use flate2::{Compression, write::DeflateEncoder};

    use super::*;

    fn put_varint(out: &mut Vec<u8>, mut v: u64) {
        while v >= 0x80 {
            out.push((v as u8) | 0x80);
            v >>= 7;
        }
        out.push(v as u8);
    }

    fn put_slice(out: &mut Vec<u8>, s: &[u8]) {
        put_varint(out, s.len() as u64);
        out.extend_from_slice(s);
    }

    pub(crate) fn chunk_version_key(dim: i32, x: i32, z: i32) -> Vec<u8> {
        let mut key = Vec::new();
        key.extend_from_slice(&x.to_le_bytes());
        key.extend_from_slice(&z.to_le_bytes());
        if dim != 0 {
            key.extend_from_slice(&dim.to_le_bytes());
        }
        key.push(TAG_VERSION);
        key
    }

    fn internal(user: &[u8], seq: u64, alive: bool) -> Vec<u8> {
        let mut key = user.to_vec();
        key.extend_from_slice(&((seq << 8) | u64::from(alive)).to_le_bytes());
        key
    }

    /// 블록: 공유 없이 항목을 늘어놓고 재시작 지점 하나
    fn block(entries: &[(Vec<u8>, Vec<u8>)]) -> Vec<u8> {
        let mut out = Vec::new();
        for (k, v) in entries {
            put_varint(&mut out, 0);
            put_varint(&mut out, k.len() as u64);
            put_varint(&mut out, v.len() as u64);
            out.extend_from_slice(k);
            out.extend_from_slice(v);
        }
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out
    }

    fn put_block(file: &mut Vec<u8>, contents: &[u8], raw_deflate: bool) -> (u64, u64) {
        let offset = file.len() as u64;
        let body = if raw_deflate {
            let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
            enc.write_all(contents).unwrap();
            enc.finish().unwrap()
        } else {
            contents.to_vec()
        };
        file.extend_from_slice(&body);
        file.push(if raw_deflate { 4 } else { 0 });
        file.extend_from_slice(&[0; 4]);
        (offset, body.len() as u64)
    }

    pub(crate) fn write_table(path: &Path, entries: &[(Vec<u8>, u64, bool)]) {
        let rows: Vec<(Vec<u8>, Vec<u8>)> = entries.iter().map(|(k, s, a)| (internal(k, *s, *a), b"value".to_vec())).collect();
        let mut file = Vec::new();
        // 데이터 블록 두 개로 나눠 색인을 확인한다
        let half = rows.len() / 2;
        let mut handles = Vec::new();
        for part in [&rows[..half], &rows[half..]] {
            let (o, s) = put_block(&mut file, &block(part), true);
            let mut handle = Vec::new();
            put_varint(&mut handle, o);
            put_varint(&mut handle, s);
            handles.push((part.last().map_or(b"k".to_vec(), |r| r.0.clone()), handle));
        }
        let (mo, ms) = put_block(&mut file, &block(&[]), false);
        let (io, is) = put_block(&mut file, &block(&handles), true);
        let mut footer = Vec::new();
        for v in [mo, ms, io, is] {
            put_varint(&mut footer, v);
        }
        footer.resize(40, 0);
        footer.extend_from_slice(&TABLE_MAGIC.to_le_bytes());
        file.extend_from_slice(&footer);
        std::fs::write(path, file).unwrap();
    }

    fn log_file(records: &[Vec<u8>]) -> Vec<u8> {
        let mut out = Vec::new();
        for r in records {
            out.extend_from_slice(&[0; 4]);
            out.extend_from_slice(&(r.len() as u16).to_le_bytes());
            out.push(1);
            out.extend_from_slice(r);
        }
        out
    }

    pub(crate) fn write_manifest(db: &Path, tables: &[(u32, u64)], deleted: &[(u32, u64)], log_number: u64) {
        let mut edit = Vec::new();
        put_varint(&mut edit, 1);
        put_slice(&mut edit, b"leveldb.BytewiseComparator");
        put_varint(&mut edit, 2);
        put_varint(&mut edit, log_number);
        for (level, n) in tables {
            put_varint(&mut edit, 7);
            put_varint(&mut edit, u64::from(*level));
            put_varint(&mut edit, *n);
            put_varint(&mut edit, 100);
            put_slice(&mut edit, b"a");
            put_slice(&mut edit, b"z");
        }
        let mut second = Vec::new();
        for (level, n) in deleted {
            put_varint(&mut second, 6);
            put_varint(&mut second, u64::from(*level));
            put_varint(&mut second, *n);
        }
        std::fs::write(db.join("MANIFEST-000009"), log_file(&[edit, second])).unwrap();
        std::fs::write(db.join("CURRENT"), "MANIFEST-000009\n").unwrap();
    }

    pub(crate) fn write_log(path: &Path, seq: u64, puts: &[(Vec<u8>, bool)]) {
        let mut batch = Vec::new();
        batch.extend_from_slice(&seq.to_le_bytes());
        batch.extend_from_slice(&(puts.len() as u32).to_le_bytes());
        for (key, alive) in puts {
            batch.push(u8::from(*alive));
            put_slice(&mut batch, key);
            if *alive {
                put_slice(&mut batch, b"v");
            }
        }
        std::fs::write(path, log_file(&[batch])).unwrap();
    }

    #[test]
    fn counts_the_latest_chunks_across_tables_and_log() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path();
        let a = chunk_version_key(0, 1, 2);
        let b = chunk_version_key(1, -3, 4);
        let c = chunk_version_key(2, 5, -6);
        let gone = chunk_version_key(0, 9, 9);
        let mut subchunk = chunk_version_key(0, 7, 7);
        subchunk[8] = 47;
        subchunk.push(0);
        write_table(&db.join("000005.ldb"), &[(a.clone(), 1, true), (gone.clone(), 2, true), (subchunk, 3, true)]);
        write_table(&db.join("000007.ldb"), &[(b.clone(), 10, true), (gone.clone(), 11, false)]);
        // 지워진 옛 파일: 세면 안 된다
        write_table(&db.join("000003.ldb"), &[(chunk_version_key(0, 100, 100), 1, true)]);
        write_manifest(db, &[(1, 3), (1, 5), (0, 7)], &[(1, 3)], 12);
        write_log(&db.join("000012.log"), 20, &[(c.clone(), true), (a.clone(), false), (a.clone(), true)]);
        // 로그 번호보다 오래된 로그는 이미 테이블에 들어갔다
        write_log(&db.join("000004.log"), 1, &[(chunk_version_key(0, 50, 50), true)]);

        let census = census(db, &|| true).unwrap();
        assert!(census.from_manifest);
        let mut chunks: Vec<_> = census.chunks.into_iter().collect();
        chunks.sort();
        assert_eq!(chunks, [(0, 1, 2), (1, -3, 4), (2, 5, -6)]);
        assert_eq!(census.files, 3);
        assert_eq!(census.skipped, 0);
    }

    #[test]
    fn without_a_manifest_every_file_is_read_and_damage_is_counted() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path();
        write_table(&db.join("000005.ldb"), &[(chunk_version_key(0, 1, 1), 1, true), (chunk_version_key(0, 2, 2), 2, true)]);
        std::fs::write(db.join("000006.ldb"), b"not a table at all, far too short?").unwrap();
        let census = census(db, &|| true).unwrap();
        assert!(!census.from_manifest);
        assert_eq!(census.chunks.len(), 2);
        assert_eq!((census.files, census.skipped), (1, 1));
        assert!(super::census(db, &|| false).is_err(), "stops when asked");
    }

    /// 실제 월드 확인용. `DSE_WORLD_DB=<db 폴더> cargo test -p dse-core --lib real_world_census -- --ignored --nocapture`
    #[test]
    #[ignore = "needs a real world"]
    fn real_world_census() {
        let db = std::env::var("DSE_WORLD_DB").expect("DSE_WORLD_DB");
        let start = std::time::Instant::now();
        let census = census(Path::new(&db), &|| true).unwrap();
        let mut by_dim: HashMap<i32, usize> = HashMap::new();
        for (dim, _, _) in &census.chunks {
            *by_dim.entry(*dim).or_default() += 1;
        }
        println!(
            "chunks {:?}, files {}, skipped {}, manifest {}, in {:?}",
            by_dim,
            census.files,
            census.skipped,
            census.from_manifest,
            start.elapsed()
        );
    }
}

//! 월드 폴더 읽기 (M2.6-6): 용량·구성, `level.dat` 정보, 생성된 청크 집계
//!
//! 모두 읽기 전용이다. 청크 집계는 서버가 꺼져 있을 때만 한다 ([`leveldb`]).

pub mod datapacks;
pub mod leveldb;

use std::{
    collections::{BTreeMap, HashMap},
    hash::{DefaultHasher, Hash, Hasher},
    io,
    path::Path,
};

use serde::Serialize;

/// `level.dat`에서 읽은 값. 없는 값은 비워 둔다.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LevelInfo {
    pub level_name: Option<String>,
    /// 64비트라 자바스크립트 숫자로는 정확히 담기지 않아 글자로 보낸다
    pub seed: Option<String>,
    pub spawn: Option<[i32; 3]>,
    /// 마지막 저장 (유닉스 초)
    pub last_played: Option<i64>,
    /// 크리에이티브로 연 적이 있는지 (업적에 영향)
    pub loaded_in_creative: Option<bool>,
    pub commands_enabled: Option<bool>,
}

/// 리틀 엔디언 NBT에서 이름이 맞는 태그의 값 위치. 최상위 태그 이름은 월드마다 하나뿐이다.
fn nbt_value<'a>(bytes: &'a [u8], kind: u8, name: &str) -> Option<&'a [u8]> {
    let mut marker = vec![kind];
    marker.extend_from_slice(&u16::try_from(name.len()).ok()?.to_le_bytes());
    marker.extend_from_slice(name.as_bytes());
    let at = bytes.windows(marker.len()).position(|w| w == marker)? + marker.len();
    bytes.get(at..)
}

fn nbt_byte(bytes: &[u8], name: &str) -> Option<bool> {
    nbt_value(bytes, 1, name).and_then(|v| v.first()).map(|b| *b != 0)
}

fn nbt_int(bytes: &[u8], name: &str) -> Option<i32> {
    Some(i32::from_le_bytes(nbt_value(bytes, 3, name)?.get(..4)?.try_into().ok()?))
}

fn nbt_long(bytes: &[u8], name: &str) -> Option<i64> {
    Some(i64::from_le_bytes(nbt_value(bytes, 4, name)?.get(..8)?.try_into().ok()?))
}

fn nbt_string(bytes: &[u8], name: &str) -> Option<String> {
    let value = nbt_value(bytes, 8, name)?;
    let len = u16::from_le_bytes(value.get(..2)?.try_into().ok()?) as usize;
    let text = String::from_utf8_lossy(value.get(2..2 + len)?).into_owned();
    Some(text.chars().filter(|c| !c.is_control()).take(100).collect())
}

/// `level.dat`의 앞 8바이트(버전, 길이) 뒤가 NBT다
pub fn read_level(world: &Path) -> io::Result<LevelInfo> {
    let bytes = std::fs::read(world.join("level.dat"))?;
    if bytes.len() > 4 * 1024 * 1024 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "level.dat is too large"));
    }
    let spawn = match (nbt_int(&bytes, "SpawnX"), nbt_int(&bytes, "SpawnY"), nbt_int(&bytes, "SpawnZ")) {
        (Some(x), Some(y), Some(z)) => Some([x, y, z]),
        _ => None,
    };
    Ok(LevelInfo {
        level_name: nbt_string(&bytes, "LevelName"),
        seed: nbt_long(&bytes, "RandomSeed").map(|s| s.to_string()),
        spawn,
        last_played: nbt_long(&bytes, "LastPlayed"),
        loaded_in_creative: nbt_byte(&bytes, "hasBeenLoadedInCreative"),
        commands_enabled: nbt_byte(&bytes, "commandsEnabled"),
    })
}

/// 월드 폴더 용량과 구성
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldDisk {
    pub total_bytes: u64,
    pub files: u64,
    /// 지형·개체 데이터 (`db`)
    pub db_bytes: u64,
    /// 월드에 넣은 행동·리소스 팩
    pub pack_bytes: u64,
    /// `level.dat` 등 나머지
    pub other_bytes: u64,
}

fn tree(dir: &Path, files: &mut u64) -> io::Result<u64> {
    let mut bytes = 0;
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            bytes += tree(&entry.path(), files)?;
        } else if kind.is_file() {
            *files += 1;
            bytes += entry.metadata()?.len();
        }
    }
    Ok(bytes)
}

/// 파일 정보만 읽는다 (내용은 읽지 않는다)
pub fn disk_usage(world: &Path) -> io::Result<WorldDisk> {
    let mut disk = WorldDisk::default();
    for entry in std::fs::read_dir(world)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let name = entry.file_name();
        let bytes = if kind.is_dir() {
            tree(&entry.path(), &mut disk.files)?
        } else if kind.is_file() {
            disk.files += 1;
            entry.metadata()?.len()
        } else {
            continue;
        };
        match name.to_str() {
            Some("db") => disk.db_bytes += bytes,
            Some("behavior_packs" | "resource_packs") => disk.pack_bytes += bytes,
            _ => disk.other_bytes += bytes,
        }
        disk.total_bytes += bytes;
    }
    Ok(disk)
}

/// `db` 폴더가 바뀌었는지 알아보는 값 (파일 이름·크기·수정 시각)
pub fn db_signature(db: &Path) -> io::Result<u64> {
    let mut files: Vec<(String, u64, Option<std::time::SystemTime>)> = std::fs::read_dir(db)?
        .flatten()
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            Some((e.file_name().to_string_lossy().into_owned(), meta.len(), meta.modified().ok()))
        })
        .collect();
    files.sort();
    let mut hasher = DefaultHasher::new();
    files.hash(&mut hasher);
    Ok(hasher.finish())
}

/// 지도에 그릴 칸의 최대 수 (차원마다)
const MAX_CELLS: usize = 6_000;

/// 차원 하나의 생성된 청크
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DimensionChunks {
    /// `overworld`, `nether`, `the_end`
    pub id: &'static str,
    pub chunks: u64,
    /// 청크 좌표 범위 `[최소 x, 최소 z, 최대 x, 최대 z]`
    pub bounds: Option<[i32; 4]>,
    /// 지도 칸 한 변의 청크 수 (1, 2, 4, …)
    pub cell: i32,
    /// 지도 칸 `[칸 x, 칸 z, 그 안의 청크 수]`. 칸 x × `cell` = 청크 x
    pub cells: Vec<[i32; 3]>,
}

/// 생성된 청크 집계 결과
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChunkSummary {
    pub total: u64,
    pub dimensions: Vec<DimensionChunks>,
    /// 해석하지 못해 건너뛴 블록·파일 수
    pub skipped: u64,
    /// 집계 시각 (유닉스 초)
    pub counted_at: u64,
    pub took_ms: u64,
}

fn dimension_id(dim: i32) -> Option<&'static str> {
    match dim {
        0 => Some("overworld"),
        1 => Some("nether"),
        2 => Some("the_end"),
        _ => None,
    }
}

/// 청크를 차원별로 나누고 지도 칸으로 묶는다. 칸이 너무 많으면 칸을 두 배씩 키운다.
pub fn summarize(census: &leveldb::Census, counted_at: u64, took_ms: u64) -> ChunkSummary {
    let mut by_dim: BTreeMap<i32, Vec<(i32, i32)>> = BTreeMap::new();
    for (dim, x, z) in &census.chunks {
        if dimension_id(*dim).is_some() {
            by_dim.entry(*dim).or_default().push((*x, *z));
        }
    }
    let dimensions = by_dim
        .into_iter()
        .filter_map(|(dim, chunks)| {
            let id = dimension_id(dim)?;
            let bounds = chunks.iter().fold(None, |acc: Option<[i32; 4]>, (x, z)| {
                Some(match acc {
                    None => [*x, *z, *x, *z],
                    Some([a, b, c, d]) => [a.min(*x), b.min(*z), c.max(*x), d.max(*z)],
                })
            });
            let mut cell = 1i32;
            let cells = loop {
                let mut counts: HashMap<(i32, i32), i32> = HashMap::new();
                for (x, z) in &chunks {
                    *counts.entry((x.div_euclid(cell), z.div_euclid(cell))).or_default() += 1;
                }
                if counts.len() <= MAX_CELLS || cell >= 1 << 16 {
                    let mut cells: Vec<[i32; 3]> = counts.into_iter().map(|((x, z), n)| [x, z, n]).collect();
                    cells.sort_unstable();
                    break cells;
                }
                cell *= 2;
            };
            Some(DimensionChunks { id, chunks: chunks.len() as u64, bounds, cell, cells })
        })
        .collect::<Vec<_>>();
    ChunkSummary {
        total: dimensions.iter().map(|d| d.chunks).sum(),
        dimensions,
        skipped: census.skipped,
        counted_at,
        took_ms,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nbt_entry(out: &mut Vec<u8>, kind: u8, name: &str, value: &[u8]) {
        out.push(kind);
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(value);
    }

    #[test]
    fn reads_level_dat_values() {
        let tmp = tempfile::tempdir().unwrap();
        let mut nbt = vec![10, 0, 0];
        nbt_entry(&mut nbt, 4, "RandomSeed", &(-1_234_567_890_123i64).to_le_bytes());
        nbt_entry(&mut nbt, 3, "SpawnX", &12i32.to_le_bytes());
        nbt_entry(&mut nbt, 3, "SpawnY", &32_767i32.to_le_bytes());
        nbt_entry(&mut nbt, 3, "SpawnZ", &(-40i32).to_le_bytes());
        nbt_entry(&mut nbt, 4, "LastPlayed", &1_795_489_445i64.to_le_bytes());
        nbt_entry(&mut nbt, 1, "hasBeenLoadedInCreative", &[0]);
        nbt_entry(&mut nbt, 1, "commandsEnabled", &[1]);
        let name = "도트 월드";
        let mut text = (name.len() as u16).to_le_bytes().to_vec();
        text.extend_from_slice(name.as_bytes());
        nbt_entry(&mut nbt, 8, "LevelName", &text);
        nbt.push(0);
        let mut file = 10u32.to_le_bytes().to_vec();
        file.extend_from_slice(&(nbt.len() as u32).to_le_bytes());
        file.extend_from_slice(&nbt);
        std::fs::write(tmp.path().join("level.dat"), file).unwrap();

        let info = read_level(tmp.path()).unwrap();
        assert_eq!(info.seed.as_deref(), Some("-1234567890123"));
        assert_eq!(info.spawn, Some([12, 32_767, -40]));
        assert_eq!(info.last_played, Some(1_795_489_445));
        assert_eq!(info.loaded_in_creative, Some(false));
        assert_eq!(info.commands_enabled, Some(true));
        assert_eq!(info.level_name.as_deref(), Some("도트 월드"));
    }

    #[test]
    fn disk_usage_splits_world_parts() {
        let tmp = tempfile::tempdir().unwrap();
        let w = tmp.path();
        std::fs::create_dir_all(w.join("db")).unwrap();
        std::fs::create_dir_all(w.join("behavior_packs").join("p")).unwrap();
        std::fs::write(w.join("db").join("000001.ldb"), vec![0; 100]).unwrap();
        std::fs::write(w.join("behavior_packs").join("p").join("manifest.json"), vec![0; 10]).unwrap();
        std::fs::write(w.join("level.dat"), vec![0; 5]).unwrap();
        let disk = disk_usage(w).unwrap();
        assert_eq!(disk, WorldDisk { total_bytes: 115, files: 3, db_bytes: 100, pack_bytes: 10, other_bytes: 5 });
        let before = db_signature(&w.join("db")).unwrap();
        std::fs::write(w.join("db").join("000002.log"), b"x").unwrap();
        assert_ne!(before, db_signature(&w.join("db")).unwrap());
    }

    #[test]
    fn chunks_are_grouped_into_cells_when_there_are_many() {
        let mut census = leveldb::Census::default();
        for x in -50..50 {
            for z in -50..50 {
                census.chunks.insert((0, x, z));
            }
        }
        census.chunks.insert((1, 3, 4));
        census.chunks.insert((7, 0, 0));
        let summary = summarize(&census, 1, 2);
        assert_eq!(summary.total, 10_001);
        let overworld = &summary.dimensions[0];
        assert_eq!(overworld.id, "overworld");
        assert_eq!(overworld.bounds, Some([-50, -50, 49, 49]));
        assert_eq!(overworld.cell, 2);
        assert_eq!(overworld.cells.iter().map(|c| c[2] as u64).sum::<u64>(), 10_000);
        assert!(overworld.cells.len() <= MAX_CELLS);
        let nether = &summary.dimensions[1];
        assert_eq!((nether.id, nether.cell, nether.cells.clone()), ("nether", 1, vec![[3, 4, 1]]));
    }
}

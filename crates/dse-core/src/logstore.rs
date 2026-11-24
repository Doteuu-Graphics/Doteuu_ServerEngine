//! 내구 로그 저장소 (M2.6-1, D-031)
//!
//! `<로그 폴더>/<종류>/<첫 기록 시각>.log`에 줄 단위로 추가한다. 한 줄은 `CRC32 JSON` 형식이라 메모장으로도 읽힌다.
//!
//! - 출력 읽기 작업은 큐에 넣기만 한다. 전용 스레드가 묶어서 쓰고 곧바로 디스크에 내린다.
//! - 조용할 때는 한 건도 바로 내리고, 바쁠 때는 최소 50ms 간격으로 묶는다. 할 일이 없으면 잠든다.
//! - 큐가 차면 서버 로그부터 버리고 누락 수를 기록한다. 관리 로그는 버리지 않는다.
//! - 시작할 때 마지막의 잘리거나 손상된 줄을 잘라 낸다.
//! - 다 찬 파일은 낮은 우선순위로 압축하고, 보관 기간과 용량을 넘으면 오래된 파일부터 지운다.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, Once, mpsc},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use flate2::{Compression, read::MultiGzDecoder, write::GzEncoder};
use serde::{Deserialize, Serialize};

use crate::{runtime::console::ConsoleStream, util::BackgroundPriority};

const LOG_EXT: &str = ".log";
const GZ_EXT: &str = ".log.gz";
const TMP_EXT: &str = ".log.gz.tmp";
/// 시작할 때 손상 여부를 살피는 파일 끝부분
const REPAIR_WINDOW: u64 = 256 * 1024;
/// 읽을 때 한 줄의 상한. 손상된 파일이 메모리를 늘리지 못하게 한다.
const MAX_READ_LINE: u64 = 256 * 1024;
const COPY_CHUNK: usize = 64 * 1024;
/// 쓰지 않는 파일 핸들을 닫기까지의 시간. 핸들이 없으면 스레드는 시간 제한 없이 잠든다.
const HANDLE_IDLE: Duration = Duration::from_secs(30);
const CLOSE_WAIT: Duration = Duration::from_secs(5);
const ITEM_OVERHEAD: usize = 128;
const WRITER_STACK: usize = 256 * 1024;
pub const MAX_LOG_PAGE: usize = 500;

/// 로그 종류
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogKind {
    /// BDS 표준 출력과 엔진 안내
    Server,
    /// 사람과 에이전트가 엔진으로 한 작업
    Admin,
    /// 수집 애드온이 보낸 플레이어 활동
    Activity,
}

const KINDS: [LogKind; 3] = [LogKind::Server, LogKind::Admin, LogKind::Activity];

impl LogKind {
    fn folder(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Admin => "admin",
            Self::Activity => "activity",
        }
    }
}

/// 저장되는 한 줄. 파일 크기를 줄이려고 짧은 이름을 쓴다.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LogEntry {
    /// 기록 시각 (유닉스 마이크로초). 로그 안에서 항상 증가해 조회 위치로도 쓴다.
    pub t: u64,
    /// 서버 로그는 출력 종류, 관리 로그는 작업 이름
    pub s: String,
    /// 작업한 주체
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    /// 서버 출력. 플레이어 입력이 섞일 수 있는 신뢰할 수 없는 데이터다.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub m: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub d: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogPage {
    /// 오래된 것부터
    pub entries: Vec<LogEntry>,
    /// 더 오래된 기록을 읽을 때 `before`로 넘길 값
    pub next_before: Option<u64>,
    /// 체크섬이 맞지 않아 건너뛴 줄 수
    pub damaged: u64,
    /// 항목에 플레이어가 입력한 내용이 섞일 수 있다
    pub untrusted: bool,
    /// 한 번에 훑는 한도에 걸려 이 시각보다 오래된 기록은 아직 찾지 않았다. `next_before`로 이어서 찾는다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub searched_to: Option<u64>,
}

/// 저장 한도
#[derive(Debug, Clone, Copy)]
pub struct LogLimits {
    pub segment_bytes: u64,
    pub max_age: Duration,
    /// 로그 폴더 하나의 전체 크기
    pub max_bytes: u64,
    pub min_flush: Duration,
    pub queue_bytes: usize,
}

impl Default for LogLimits {
    fn default() -> Self {
        Self {
            segment_bytes: 16 * 1024 * 1024,
            max_age: Duration::from_secs(30 * 86_400),
            max_bytes: 2 * 1024 * 1024 * 1024,
            min_flush: Duration::from_millis(50),
            queue_bytes: 4 * 1024 * 1024,
        }
    }
}

fn unix_micros() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_micros() as u64)
}

fn encode(entry: &LogEntry) -> Vec<u8> {
    let json = serde_json::to_vec(entry).expect("log entry serializes");
    let mut line = Vec::with_capacity(json.len() + 10);
    write!(line, "{:08x} ", crc32fast::hash(&json)).expect("write to vec");
    line.extend_from_slice(&json);
    line.push(b'\n');
    line
}

/// 줄바꿈을 뺀 한 줄을 읽는다. 체크섬이 다르면 `None`.
fn decode(line: &[u8]) -> Option<LogEntry> {
    if line.len() < 10 || line[8] != b' ' {
        return None;
    }
    let stored = u32::from_str_radix(std::str::from_utf8(&line[..8]).ok()?, 16).ok()?;
    let json = &line[9..];
    if crc32fast::hash(json) != stored {
        return None;
    }
    serde_json::from_slice(json).ok()
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Segment {
    first_t: u64,
    path: PathBuf,
    compressed: bool,
}

/// 시간순 조각 목록. 압축본이 완성된 뒤 원본이 남아 있으면 압축본을 쓴다.
fn list_segments(dir: &Path) -> io::Result<Vec<Segment>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut found: Vec<Segment> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let (stem, compressed) = if let Some(stem) = name.strip_suffix(GZ_EXT) {
            (stem, true)
        } else if let Some(stem) = name.strip_suffix(LOG_EXT) {
            (stem, false)
        } else {
            continue;
        };
        let Ok(first_t) = stem.parse::<u64>() else { continue };
        found.push(Segment { first_t, path: entry.path(), compressed });
    }
    found.sort_by_key(|s| (s.first_t, !s.compressed));
    found.dedup_by_key(|s| s.first_t);
    Ok(found)
}

/// 끝에서부터 체크섬이 맞는 마지막 줄을 찾아 그 뒤를 잘라 낸다. (파일 길이, 마지막 시각)
fn repair_tail(path: &Path) -> io::Result<(u64, Option<u64>)> {
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    let len = file.metadata()?.len();
    let start = len.saturating_sub(REPAIR_WINDOW);
    file.seek(SeekFrom::Start(start))?;
    let mut tail = Vec::with_capacity((len - start) as usize);
    file.read_to_end(&mut tail)?;

    // 창이 줄 중간에서 시작하면 첫 줄바꿈 다음부터 본다
    let first = if start == 0 {
        0
    } else {
        tail.iter().position(|b| *b == b'\n').map_or(tail.len(), |at| at + 1)
    };
    let mut end = tail.len();
    let mut keep = first;
    let mut last_t = None;
    while end > first {
        // 줄바꿈으로 끝나지 않는 조각은 쓰다 끊긴 줄이다
        let Some(newline) = tail[first..end].iter().rposition(|b| *b == b'\n').map(|at| at + first) else {
            break;
        };
        let line_start = tail[first..newline]
            .iter()
            .rposition(|b| *b == b'\n')
            .map_or(first, |at| at + first + 1);
        if let Some(entry) = decode(&tail[line_start..newline]) {
            keep = newline + 1;
            last_t = Some(entry.t);
            break;
        }
        end = line_start;
    }
    let valid = start + keep as u64;
    if valid < len {
        file.set_len(valid)?;
        file.sync_data()?;
    }
    Ok((valid, last_t))
}

/// 쓰는 중인 파일 하나
struct ActiveFile {
    dir: PathBuf,
    file: Option<File>,
    len: u64,
    last_t: u64,
    buf: Vec<u8>,
}

impl ActiveFile {
    /// 로그 폴더의 부모(서버 폴더)가 없으면 삭제 중이므로 `None`
    fn open(root: &Path, kind: LogKind, limits: &LogLimits) -> io::Result<Option<Self>> {
        if !root.parent().is_some_and(Path::is_dir) {
            return Ok(None);
        }
        let dir = root.join(kind.folder());
        fs::create_dir_all(&dir)?;
        let segments = list_segments(&dir)?;
        let mut last_t = segments.last().map_or(0, |s| s.first_t);
        let mut len = 0;
        let mut file = None;
        if let Some(active) = segments.last().filter(|s| !s.compressed) {
            let (valid, tail_t) = repair_tail(&active.path)?;
            last_t = last_t.max(tail_t.unwrap_or(0));
            if valid < limits.segment_bytes {
                file = Some(OpenOptions::new().append(true).open(&active.path)?);
                len = valid;
            }
        }
        Ok(Some(Self { dir, file, len, last_t, buf: Vec::new() }))
    }

    /// 버퍼에 넣는다. 파일을 넘겼으면 true.
    fn append(&mut self, mut entry: LogEntry, limits: &LogLimits) -> io::Result<bool> {
        entry.t = entry.t.max(self.last_t + 1);
        self.last_t = entry.t;
        let line = encode(&entry);
        let mut rotated = false;
        if self.file.is_some() && self.len + (self.buf.len() + line.len()) as u64 > limits.segment_bytes {
            self.commit()?;
            self.file = None;
            rotated = true;
        }
        if self.file.is_none() {
            let path = self.dir.join(format!("{:020}{LOG_EXT}", entry.t));
            self.file = Some(OpenOptions::new().create_new(true).append(true).open(path)?);
            self.len = 0;
            sync_dir(&self.dir);
        }
        self.buf.extend_from_slice(&line);
        Ok(rotated)
    }

    /// 버퍼를 쓰고 저장 장치까지 내린다
    fn commit(&mut self) -> io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let file = self.file.as_mut().ok_or_else(|| io::Error::other("log file is not open"))?;
        file.write_all(&self.buf)?;
        file.sync_data()?;
        self.len += self.buf.len() as u64;
        self.buf.clear();
        Ok(())
    }
}

#[cfg(unix)]
fn sync_dir(dir: &Path) {
    if let Ok(handle) = File::open(dir) {
        let _ = handle.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_dir(_dir: &Path) {}

struct Item {
    root: Arc<Path>,
    kind: LogKind,
    entry: LogEntry,
}

#[derive(Default)]
struct Queue {
    items: VecDeque<Item>,
    bytes: usize,
    dropped: HashMap<Arc<Path>, u64>,
    flushes: Vec<mpsc::SyncSender<()>>,
    closes: Vec<(PathBuf, mpsc::SyncSender<()>)>,
    stop: bool,
    dead: bool,
}

impl Queue {
    fn has_work(&self) -> bool {
        !self.items.is_empty() || !self.dropped.is_empty() || !self.flushes.is_empty() || !self.closes.is_empty()
    }
}

#[derive(Default)]
struct Maintenance {
    pending: HashSet<Arc<Path>>,
    running: bool,
    current: Option<Arc<Path>>,
    /// 삭제 중이라 건드리면 안 되는 로그 폴더
    blocked: HashSet<PathBuf>,
}

struct Shared {
    limits: LogLimits,
    queue: Mutex<Queue>,
    wake: Condvar,
    maintenance: Mutex<Maintenance>,
    maintenance_idle: Condvar,
}

/// 엔진 전체의 로그 저장소. 쓰기 스레드는 처음 기록할 때 만든다.
pub struct LogStore {
    shared: Arc<Shared>,
    started: Once,
}

impl std::fmt::Debug for LogStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LogStore")
    }
}

impl Default for LogStore {
    fn default() -> Self {
        Self::with_limits(LogLimits::default())
    }
}

impl Drop for LogStore {
    fn drop(&mut self) {
        self.shared.queue.lock().expect("log queue").stop = true;
        self.shared.wake.notify_all();
    }
}

impl LogStore {
    pub fn with_limits(limits: LogLimits) -> Self {
        Self {
            shared: Arc::new(Shared {
                limits,
                queue: Mutex::default(),
                wake: Condvar::new(),
                maintenance: Mutex::default(),
                maintenance_idle: Condvar::new(),
            }),
            started: Once::new(),
        }
    }

    fn ensure_writer(&self) {
        self.started.call_once(|| {
            let shared = Arc::clone(&self.shared);
            let spawned = std::thread::Builder::new()
                .name("dse-log-writer".into())
                .stack_size(WRITER_STACK)
                .spawn(move || run_writer(&shared));
            if let Err(e) = spawned {
                tracing::warn!("cannot start log writer: {e}");
                self.shared.queue.lock().expect("log queue").dead = true;
            }
        });
    }

    /// 큐에 넣기만 하고 바로 돌아온다. 디스크를 기다리지 않는다.
    fn push(&self, root: &Arc<Path>, kind: LogKind, entry: LogEntry) {
        self.ensure_writer();
        let size = ITEM_OVERHEAD + entry.m.as_ref().map_or(0, String::len);
        let mut queue = self.shared.queue.lock().expect("log queue");
        if queue.dead {
            return;
        }
        if kind != LogKind::Admin && queue.bytes + size > self.shared.limits.queue_bytes {
            *queue.dropped.entry(Arc::clone(root)).or_insert(0) += 1;
            return;
        }
        let was_idle = !queue.has_work();
        queue.bytes += size;
        queue.items.push_back(Item { root: Arc::clone(root), kind, entry });
        drop(queue);
        if was_idle {
            self.shared.wake.notify_one();
        }
    }

    /// 지금까지 넣은 기록이 디스크에 내려갈 때까지 기다린다
    pub fn flush(&self) {
        if !self.started.is_completed() {
            return;
        }
        let (done, wait) = mpsc::sync_channel(1);
        {
            let mut queue = self.shared.queue.lock().expect("log queue");
            if queue.dead {
                return;
            }
            queue.flushes.push(done);
        }
        self.shared.wake.notify_one();
        let _ = wait.recv_timeout(CLOSE_WAIT);
    }

    /// 서버 삭제 전에 호출한다. 기록을 내리고 파일을 닫아 폴더를 옮길 수 있게 한다.
    pub fn close_dir(&self, root: &Path) {
        {
            let mut state = self.shared.maintenance.lock().expect("log maintenance");
            state.blocked.insert(root.to_owned());
            state.pending.retain(|p| p.as_ref() != root);
            let end = Instant::now() + CLOSE_WAIT;
            while state.current.as_deref() == Some(root) {
                let left = end.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                state = self.shared.maintenance_idle.wait_timeout(state, left).expect("log maintenance").0;
            }
        }
        if !self.started.is_completed() {
            return;
        }
        let (done, wait) = mpsc::sync_channel(1);
        {
            let mut queue = self.shared.queue.lock().expect("log queue");
            if queue.dead {
                return;
            }
            queue.closes.push((root.to_owned(), done));
        }
        self.shared.wake.notify_one();
        let _ = wait.recv_timeout(CLOSE_WAIT);
    }

    /// 삭제가 실패했거나 끝난 뒤 정리 작업을 다시 허용한다
    pub fn release_dir(&self, root: &Path) {
        self.shared.maintenance.lock().expect("log maintenance").blocked.remove(root);
    }

    /// 새 기록부터 오래된 순서로 한 쪽을 읽는다. 디스크를 읽으므로 블로킹 스레드에서 호출한다.
    pub fn read_page(&self, root: &Path, kind: LogKind, before: Option<u64>, limit: usize) -> io::Result<LogPage> {
        self.scan(root, kind, &LogScan { before, since: None, limit, keep: &|_| true, needle: None, budget: u64::MAX })
    }

    /// 조건(검색어·기간·훑는 한도)에 맞는 기록을 최근 쪽부터 한 쪽 읽는다
    pub fn scan(&self, root: &Path, kind: LogKind, scan: &LogScan) -> io::Result<LogPage> {
        self.flush();
        read_page(&root.join(kind.folder()), kind, scan)
    }

    /// 기간의 맞는 기록을 오래된 것부터 모두 넘긴다. 디스크를 읽으므로 블로킹 스레드에서 호출한다.
    pub fn export(
        &self,
        root: &Path,
        kind: LogKind,
        range: &LogRange,
        out: &mut dyn FnMut(&LogEntry) -> io::Result<bool>,
    ) -> io::Result<ExportStats> {
        self.flush();
        export_dir(&root.join(kind.folder()), range, out)
    }

    /// 조건에 맞는 기록만 모아 한 쪽을 읽는다. `since`(마이크로초)보다 오래된 파일은 열지 않는다.
    pub fn read_filtered(
        &self,
        root: &Path,
        kind: LogKind,
        before: Option<u64>,
        limit: usize,
        since: Option<u64>,
        keep: &dyn Fn(&LogEntry) -> bool,
    ) -> io::Result<LogPage> {
        self.scan(root, kind, &LogScan { before, since, limit, keep, needle: None, budget: u64::MAX })
    }
}

/// 활동·관리 기록을 저장하기 전에 보는 함수. `false`를 돌려주면 저장하지 않는다.
/// 이벤트 메뉴의 "기록"·"화면 표시" 설정과 실시간 전송이 여기에 걸린다.
pub type LogTap = Arc<dyn Fn(LogKind, &LogEntry) -> bool + Send + Sync>;

/// 저장하기로 한 기록을 실시간으로 보는 함수 (로그 메뉴의 실시간 따라가기)
pub type LogWatch = Arc<dyn Fn(LogKind, &LogEntry) + Send + Sync>;

/// 서버 하나(또는 엔진 전체)의 로그에 쓰는 손잡이
#[derive(Clone)]
pub struct LogSink {
    store: Arc<LogStore>,
    root: Arc<Path>,
    tap: Option<LogTap>,
    watch: Option<LogWatch>,
}

impl std::fmt::Debug for LogSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LogSink").field("root", &self.root).finish_non_exhaustive()
    }
}

impl LogSink {
    pub fn new(store: Arc<LogStore>, root: PathBuf) -> Self {
        Self { store, root: Arc::from(root), tap: None, watch: None }
    }

    pub fn with_tap(mut self, tap: LogTap) -> Self {
        self.tap = Some(tap);
        self
    }

    pub fn with_watch(mut self, watch: LogWatch) -> Self {
        self.watch = Some(watch);
        self
    }

    fn push_event(&self, kind: LogKind, entry: LogEntry) {
        if self.tap.as_ref().is_none_or(|tap| tap(kind, &entry)) {
            self.keep(kind, entry);
        }
    }

    fn keep(&self, kind: LogKind, entry: LogEntry) {
        if let Some(watch) = &self.watch {
            watch(kind, &entry);
        }
        self.store.push(&self.root, kind, entry);
    }

    pub fn server_line(&self, stream: ConsoleStream, text: &str) {
        let source = match stream {
            ConsoleStream::Stdout => "stdout",
            ConsoleStream::Stderr => "stderr",
            ConsoleStream::Engine => "engine",
            ConsoleStream::Command => "command",
        };
        self.keep(
            LogKind::Server,
            LogEntry { t: unix_micros(), s: source.to_owned(), by: None, m: Some(text.to_owned()), d: None },
        );
    }

    /// 플레이어·서버 활동 (수집 애드온과 엔진). 값은 호출하는 쪽에서 검증했다.
    pub fn activity(&self, kind: &str, player: Option<String>, detail: Option<serde_json::Value>) {
        self.push_event(
            LogKind::Activity,
            LogEntry { t: unix_micros(), s: kind.to_owned(), by: player, m: None, d: detail },
        );
    }

    pub fn admin(&self, action: &str, by: &str, detail: Option<serde_json::Value>) {
        self.push_event(
            LogKind::Admin,
            LogEntry { t: unix_micros(), s: action.to_owned(), by: Some(by.to_owned()), m: None, d: detail },
        );
    }
}

fn run_writer(shared: &Arc<Shared>) {
    let limits = shared.limits;
    let mut files: HashMap<(Arc<Path>, LogKind), ActiveFile> = HashMap::new();
    let mut seen: HashSet<Arc<Path>> = HashSet::new();
    let mut last_flush: Option<Instant> = None;
    loop {
        let mut queue = shared.queue.lock().expect("log queue");
        while !queue.has_work() {
            if queue.stop {
                return;
            }
            if files.is_empty() {
                queue = shared.wake.wait(queue).expect("log queue");
            } else {
                let (next, waited) = shared.wake.wait_timeout(queue, HANDLE_IDLE).expect("log queue");
                queue = next;
                if waited.timed_out() && !queue.has_work() {
                    files.clear();
                }
            }
        }
        // 바쁠 때는 간격을 두어 그사이 쌓인 기록을 한 번의 플러시로 묶는다
        if queue.flushes.is_empty() && queue.closes.is_empty() && !queue.stop {
            let wait = last_flush.map_or(Duration::ZERO, |at| limits.min_flush.saturating_sub(at.elapsed()));
            if !wait.is_zero() {
                drop(queue);
                std::thread::sleep(wait);
                queue = shared.queue.lock().expect("log queue");
            }
        }
        let items = std::mem::take(&mut queue.items);
        let dropped = std::mem::take(&mut queue.dropped);
        let flushes = std::mem::take(&mut queue.flushes);
        let closes = std::mem::take(&mut queue.closes);
        queue.bytes = 0;
        drop(queue);

        let mut touched: HashSet<(Arc<Path>, LogKind)> = HashSet::new();
        let mut rotated: HashSet<Arc<Path>> = HashSet::new();
        let notices = dropped.into_iter().map(|(root, count)| Item {
            root,
            kind: LogKind::Server,
            entry: LogEntry {
                t: unix_micros(),
                s: "dropped".to_owned(),
                by: None,
                m: None,
                d: Some(serde_json::json!({ "count": count })),
            },
        });
        for item in items.into_iter().chain(notices) {
            let key = (Arc::clone(&item.root), item.kind);
            if !files.contains_key(&key) {
                match ActiveFile::open(&item.root, item.kind, &limits) {
                    Ok(Some(file)) => {
                        files.insert(key.clone(), file);
                    }
                    Ok(None) => continue,
                    Err(e) => {
                        tracing::warn!("cannot open log: {e}");
                        continue;
                    }
                }
                // 지난 실행에서 끝내지 못한 압축과 보관 정리를 이어서 한다
                if seen.insert(Arc::clone(&item.root)) {
                    rotated.insert(Arc::clone(&item.root));
                }
            }
            let file = files.get_mut(&key).expect("opened above");
            match file.append(item.entry, &limits) {
                Ok(true) => {
                    rotated.insert(Arc::clone(&item.root));
                    touched.insert(key);
                }
                Ok(false) => {
                    touched.insert(key);
                }
                Err(e) => {
                    tracing::warn!("cannot write log: {e}");
                    // 다음에 열 때 끝부분을 복구한다
                    files.remove(&key);
                }
            }
        }
        for key in touched {
            if let Some(file) = files.get_mut(&key)
                && let Err(e) = file.commit()
            {
                tracing::warn!("cannot flush log: {e}");
                files.remove(&key);
            }
        }
        last_flush = Some(Instant::now());
        for root in rotated {
            schedule_maintenance(shared, root);
        }
        for (root, done) in closes {
            files.retain(|(path, _), _| path.as_ref() != root);
            seen.retain(|path| path.as_ref() != root);
            let _ = done.send(());
        }
        for done in flushes {
            let _ = done.send(());
        }
    }
}

fn schedule_maintenance(shared: &Arc<Shared>, root: Arc<Path>) {
    let mut state = shared.maintenance.lock().expect("log maintenance");
    if state.blocked.contains(root.as_ref()) {
        return;
    }
    state.pending.insert(root);
    if state.running {
        return;
    }
    state.running = true;
    drop(state);
    let worker = Arc::clone(shared);
    let spawned = std::thread::Builder::new()
        .name("dse-log-maintenance".into())
        .stack_size(WRITER_STACK)
        .spawn(move || run_maintenance(&worker));
    if let Err(e) = spawned {
        tracing::warn!("cannot start log maintenance: {e}");
        shared.maintenance.lock().expect("log maintenance").running = false;
    }
}

/// 할 일이 끝나면 스레드도 끝난다
fn run_maintenance(shared: &Arc<Shared>) {
    let _low = BackgroundPriority::enter();
    loop {
        let root = {
            let mut state = shared.maintenance.lock().expect("log maintenance");
            let Some(next) = state.pending.iter().next().cloned() else {
                state.running = false;
                shared.maintenance_idle.notify_all();
                return;
            };
            state.pending.remove(&next);
            state.current = Some(Arc::clone(&next));
            next
        };
        if let Err(e) = maintain(shared, &root)
            && e.kind() != io::ErrorKind::Interrupted
        {
            tracing::warn!("log maintenance failed: {e}");
        }
        shared.maintenance.lock().expect("log maintenance").current = None;
        shared.maintenance_idle.notify_all();
    }
}

fn is_blocked(shared: &Shared, root: &Path) -> bool {
    shared.maintenance.lock().expect("log maintenance").blocked.contains(root)
}

fn maintain(shared: &Shared, root: &Path) -> io::Result<()> {
    for kind in KINDS {
        let dir = root.join(kind.folder());
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().ends_with(TMP_EXT) {
                let _ = fs::remove_file(entry.path());
            }
        }
        // 압축이 끝났는데 지워지지 못한 원본
        let compressed: HashSet<PathBuf> = fs::read_dir(&dir)?
            .flatten()
            .filter_map(|e| {
                let name = e.file_name();
                let stem = name.to_str()?.strip_suffix(GZ_EXT)?.to_owned();
                Some(dir.join(format!("{stem}{LOG_EXT}")))
            })
            .collect();
        for path in compressed {
            if path.is_file() {
                fs::remove_file(path)?;
            }
        }
        let segments = list_segments(&dir)?;
        // 마지막 조각은 쓰는 중이다
        for segment in segments.iter().rev().skip(1).filter(|s| !s.compressed) {
            if is_blocked(shared, root) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            compress(shared, root, &segment.path)?;
        }
    }
    apply_retention(root, &shared.limits, SystemTime::now())
}

fn compress(shared: &Shared, root: &Path, path: &Path) -> io::Result<()> {
    let stem = path
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_suffix(LOG_EXT))
        .ok_or_else(|| io::Error::other("bad log file name"))?;
    let parent = path.parent().ok_or_else(|| io::Error::other("bad log path"))?;
    let tmp = parent.join(format!("{stem}{TMP_EXT}"));
    let done = parent.join(format!("{stem}{GZ_EXT}"));
    let result = (|| {
        let mut source = File::open(path)?;
        let modified = source.metadata()?.modified()?;
        let mut encoder = GzEncoder::new(File::create(&tmp)?, Compression::new(6));
        let mut chunk = vec![0u8; COPY_CHUNK];
        loop {
            if is_blocked(shared, root) {
                return Err(io::Error::from(io::ErrorKind::Interrupted));
            }
            let read = source.read(&mut chunk)?;
            if read == 0 {
                break;
            }
            encoder.write_all(&chunk[..read])?;
        }
        let file = encoder.finish()?;
        file.sync_all()?;
        // 보관 기간은 기록 시각 기준이다
        file.set_modified(modified)?;
        Ok(())
    })();
    if let Err(e) = result {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    fs::rename(&tmp, &done)?;
    sync_dir(parent);
    fs::remove_file(path)
}

/// 기간을 넘긴 파일과 용량을 넘긴 오래된 파일을 지운다. 쓰는 중인 파일은 지우지 않고, 관리 로그는 마지막까지 남긴다.
fn apply_retention(root: &Path, limits: &LogLimits, now: SystemTime) -> io::Result<()> {
    let mut total = 0u64;
    let mut removable: Vec<(bool, SystemTime, u64, PathBuf)> = Vec::new();
    for kind in KINDS {
        let segments = list_segments(&root.join(kind.folder()))?;
        let last = segments.len().saturating_sub(1);
        for (index, segment) in segments.into_iter().enumerate() {
            let meta = fs::metadata(&segment.path)?;
            total += meta.len();
            if index != last {
                removable.push((kind == LogKind::Admin, meta.modified()?, meta.len(), segment.path));
            }
        }
    }
    removable.sort_by_key(|(admin, modified, _, _)| (*admin, *modified));
    let expired = |modified: SystemTime| now.duration_since(modified).is_ok_and(|age| age > limits.max_age);
    let mut remaining = Vec::new();
    for (admin, modified, size, path) in removable {
        if expired(modified) {
            fs::remove_file(&path)?;
            total -= size;
        } else {
            remaining.push((admin, modified, size, path));
        }
    }
    for (_, _, size, path) in remaining {
        if total <= limits.max_bytes {
            break;
        }
        fs::remove_file(&path)?;
        total -= size;
    }
    Ok(())
}

fn segment_reader(segment: &Segment) -> io::Result<Box<dyn BufRead>> {
    let file = File::open(&segment.path)?;
    Ok(if segment.compressed {
        Box::new(BufReader::new(MultiGzDecoder::new(file)))
    } else {
        Box::new(BufReader::new(file))
    })
}

/// 거꾸로 읽을 때 한 번에 읽는 크기
const SCAN_CHUNK: u64 = 64 * 1024;
/// 이분 탐색을 그만두는 구간 크기. 남은 구간은 줄 단위로 훑는다.
const PROBE_SPAN: u64 = 64 * 1024;
/// 검색 한 번이 훑는 기본 한도 (압축을 푼 크기). 넘으면 거기까지 찾은 결과를 돌려주고 이어서 찾게 한다.
pub const DEFAULT_SCAN_BUDGET: u64 = 64 * 1024 * 1024;

/// 최근 쪽부터 한 쪽을 읽는 조건
pub struct LogScan<'a> {
    /// 이 시각(마이크로초)보다 오래된 기록만
    pub before: Option<u64>,
    /// 이 시각 이후 기록만. 더 오래된 파일은 열지 않는다.
    pub since: Option<u64>,
    pub limit: usize,
    pub keep: &'a dyn Fn(&LogEntry) -> bool,
    /// 줄 원문(ASCII만 소문자로 바꿈)에 이 바이트열이 없으면 풀어 보지 않고 건너뛴다.
    /// `keep`이 받아들이는 기록의 원문에는 반드시 들어 있어야 한다.
    pub needle: Option<&'a [u8]>,
    /// 훑을 최대 바이트 (압축을 푼 크기)
    pub budget: u64,
}

/// 줄 앞부분에서 시각만 빨리 읽는다 (`xxxxxxxx {"t":123,...`). 체크섬은 보지 않는다.
fn peek_t(line: &[u8]) -> Option<u64> {
    let rest = line.get(9..)?.strip_prefix(b"{\"t\":")?;
    let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 || digits > 20 {
        return None;
    }
    std::str::from_utf8(&rest[..digits]).ok()?.parse().ok()
}

/// `needle`은 ASCII 소문자. 줄의 ASCII만 소문자로 바꿔 비교한다.
fn contains_folded(hay: &[u8], needle: &[u8]) -> bool {
    let Some((&first, rest)) = needle.split_first() else { return true };
    if hay.len() < needle.len() {
        return false;
    }
    (0..=hay.len() - needle.len()).any(|at| {
        hay[at].to_ascii_lowercase() == first
            && hay[at + 1..at + needle.len()].iter().zip(rest).all(|(a, b)| a.to_ascii_lowercase() == *b)
    })
}

enum Seen {
    /// `before` 이후 기록
    TooNew,
    /// `since` 이전 기록
    TooOld,
    Skipped(u64),
    Damaged,
    Hit(LogEntry),
}

fn examine(keep: &dyn Fn(&LogEntry) -> bool, needle: Option<&[u8]>, before: u64, since: u64, line: &[u8]) -> Seen {
    if let Some(t) = peek_t(line) {
        if t >= before {
            return Seen::TooNew;
        }
        if t >= since
            && let Some(needle) = needle
            && !contains_folded(line, needle)
        {
            return Seen::Skipped(t);
        }
    }
    let Some(entry) = decode(line) else { return Seen::Damaged };
    if entry.t >= before {
        Seen::TooNew
    } else if entry.t < since {
        Seen::TooOld
    } else if keep(&entry) {
        Seen::Hit(entry)
    } else {
        Seen::Skipped(entry.t)
    }
}

/// 앞에서부터 한 줄씩(줄바꿈 제외) 넘긴다. `each`가 false를 돌려주면 멈춘다. 잘리거나 너무 긴 줄 수를 돌려준다.
fn read_lines(reader: &mut dyn BufRead, each: &mut dyn FnMut(&[u8]) -> io::Result<bool>) -> io::Result<u64> {
    let mut broken = 0;
    let mut line = Vec::new();
    loop {
        line.clear();
        match Read::take(&mut *reader, MAX_READ_LINE).read_until(b'\n', &mut line) {
            Ok(0) => break,
            Ok(_) => {}
            // 끝이 잘린 압축본은 읽은 데까지만 쓴다
            Err(_) => {
                broken += 1;
                break;
            }
        }
        if line.last() != Some(&b'\n') {
            broken += 1;
            if line.len() as u64 == MAX_READ_LINE {
                let mut rest = Vec::new();
                loop {
                    rest.clear();
                    let more_of_line = Read::take(&mut *reader, MAX_READ_LINE).read_until(b'\n', &mut rest)?;
                    if more_of_line == 0 || rest.last() == Some(&b'\n') {
                        break;
                    }
                }
            }
            continue;
        }
        if !each(&line[..line.len() - 1])? {
            break;
        }
    }
    Ok(broken)
}

/// `target` 앞뒤의 줄 경계를 이분 탐색으로 찾는다. `lo` 앞의 줄은 모두 `target`보다 오래됐고,
/// `hi`부터의 줄은 모두 `target` 이상이다. 시각은 파일 안에서 항상 증가한다.
fn bounds_of(file: &mut File, len: u64, target: u64) -> io::Result<(u64, u64)> {
    let (mut lo, mut hi) = (0u64, len);
    let mut window = Vec::new();
    while hi - lo > PROBE_SPAN {
        let mid = lo + (hi - lo) / 2;
        let read_to = hi.min(mid + SCAN_CHUNK);
        window.resize((read_to - mid) as usize, 0);
        file.seek(SeekFrom::Start(mid))?;
        file.read_exact(&mut window)?;
        // mid가 걸친 줄은 건너뛰고 다음 줄부터 체크섬이 맞는 첫 줄을 찾는다
        let mut probe = None;
        let mut at = window.iter().position(|b| *b == b'\n').map(|p| p + 1);
        while let Some(start) = at {
            let Some(len) = window[start..].iter().position(|b| *b == b'\n') else { break };
            if let Some(entry) = decode(&window[start..start + len]) {
                probe = Some((mid + start as u64, mid + (start + len + 1) as u64, entry.t));
                break;
            }
            at = Some(start + len + 1);
        }
        match probe {
            Some((_, end, t)) if t < target => lo = end,
            Some((start, _, _)) => hi = start,
            // 구간 끝까지 읽을 수 있는 줄이 없다
            None if read_to == hi => hi = mid,
            // 손상이 길게 이어진다. 남은 구간은 줄 단위로 훑는다.
            None => break,
        }
    }
    Ok((lo, hi))
}

/// 파일을 끝에서부터 한 줄씩 읽는다 (줄바꿈 제외)
struct ReverseLines {
    file: File,
    /// 아직 읽지 않은 앞부분의 끝
    pos: u64,
    /// `buf[..stop]`이 아직 돌려주지 않은 부분. 비어 있지 않으면 항상 줄바꿈으로 끝난다.
    buf: Vec<u8>,
    stop: usize,
    /// 디스크에서 읽은 바이트
    read: u64,
    /// 너무 길어 건너뛴 줄
    oversized: u64,
    /// 너무 긴 줄의 앞부분을 버리는 중
    skipping: bool,
}

impl ReverseLines {
    /// `end` 앞의 마지막 줄바꿈까지만 읽는다. 그 뒤는 쓰는 중인 조각이다.
    fn new(file: File, end: u64) -> Self {
        Self { file, pos: end, buf: Vec::new(), stop: 0, read: 0, oversized: 0, skipping: true }
    }

    fn read_chunk(&mut self) -> io::Result<Vec<u8>> {
        let start = self.pos.saturating_sub(SCAN_CHUNK);
        let mut chunk = vec![0; (self.pos - start) as usize];
        self.file.seek(SeekFrom::Start(start))?;
        self.file.read_exact(&mut chunk)?;
        self.read += chunk.len() as u64;
        self.pos = start;
        Ok(chunk)
    }

    fn next_line(&mut self) -> io::Result<Option<&[u8]>> {
        loop {
            if self.stop > 0 {
                let body_end = self.stop - 1;
                if let Some(nl) = self.buf[..body_end].iter().rposition(|b| *b == b'\n') {
                    self.stop = nl + 1;
                    return Ok(Some(&self.buf[nl + 1..body_end]));
                }
                if self.pos == 0 {
                    self.stop = 0;
                    return Ok(Some(&self.buf[..body_end]));
                }
                if body_end as u64 > MAX_READ_LINE {
                    self.oversized += 1;
                    self.stop = 0;
                    self.skipping = true;
                }
            }
            if self.pos == 0 {
                return Ok(None);
            }
            let mut chunk = self.read_chunk()?;
            if self.skipping {
                // 끝 조각(또는 너무 긴 줄의 앞부분)은 다음 줄바꿈까지 버린다
                let Some(nl) = chunk.iter().rposition(|b| *b == b'\n') else { continue };
                chunk.truncate(nl + 1);
                self.skipping = false;
            } else {
                chunk.extend_from_slice(&self.buf[..self.stop]);
            }
            self.stop = chunk.len();
            self.buf = chunk;
        }
    }
}

enum End {
    /// 파일을 다 읽었다
    Exhausted,
    /// 필요한 만큼 모았다
    Full,
    /// 기간의 시작에 닿았다
    Old,
    /// 훑는 한도에 걸렸다. 이 시각보다 오래된 기록은 아직 보지 않았다.
    Budget(u64),
}

struct Collect<'s, 'a> {
    scan: &'s LogScan<'a>,
    before: u64,
    since: u64,
    /// 다음 쪽이 있는지 알려고 하나 더 모은다
    want: usize,
    /// 최근 것이 앞
    found: Vec<LogEntry>,
    damaged: u64,
    scanned: u64,
}

impl Collect<'_, '_> {
    fn seen(&self, line: &[u8]) -> Seen {
        examine(self.scan.keep, self.scan.needle, self.before, self.since, line)
    }

    /// 압축하지 않은 파일은 끝에서부터 읽어, 최근 기록은 파일 크기와 상관없이 빨리 읽는다
    fn plain(&mut self, path: &Path) -> io::Result<End> {
        let mut file = File::open(path)?;
        let len = file.metadata()?.len();
        let end = if self.before == u64::MAX || len <= PROBE_SPAN { len } else { bounds_of(&mut file, len, self.before)?.1 };
        let mut lines = ReverseLines::new(file, end);
        let base = self.scanned;
        let mut oldest = None;
        let result = loop {
            let Some(line) = lines.next_line()? else { break End::Exhausted };
            match self.seen(line) {
                Seen::TooNew => {}
                Seen::TooOld => break End::Old,
                Seen::Damaged => self.damaged += 1,
                Seen::Skipped(t) => oldest = Some(t),
                Seen::Hit(entry) => {
                    oldest = Some(entry.t);
                    self.found.push(entry);
                    if self.found.len() >= self.want {
                        break End::Full;
                    }
                }
            }
            if base + lines.read >= self.scan.budget
                && let Some(t) = oldest
            {
                break End::Budget(t);
            }
        };
        self.scanned = base + lines.read;
        self.damaged += lines.oversized;
        Ok(result)
    }

    /// 압축본은 처음부터 풀어 읽고 맞는 기록 중 최근 것만 남긴다
    fn compressed(&mut self, segment: &Segment) -> io::Result<End> {
        let need = self.want - self.found.len();
        let mut window: VecDeque<LogEntry> = VecDeque::with_capacity(need.min(64));
        let mut reader = segment_reader(segment)?;
        let (mut bytes, mut damaged) = (0u64, 0u64);
        let broken = read_lines(&mut *reader, &mut |line| {
            bytes += line.len() as u64 + 1;
            match self.seen(line) {
                // 뒤는 모두 더 최근이다
                Seen::TooNew => return Ok(false),
                Seen::Damaged => damaged += 1,
                Seen::Hit(entry) => {
                    if window.len() == need {
                        window.pop_front();
                    }
                    window.push_back(entry);
                }
                Seen::TooOld | Seen::Skipped(_) => {}
            }
            Ok(true)
        })?;
        self.scanned += bytes;
        self.damaged += damaged + broken;
        self.found.extend(window.into_iter().rev());
        Ok(if self.found.len() >= self.want { End::Full } else { End::Exhausted })
    }
}

fn read_page(dir: &Path, kind: LogKind, scan: &LogScan) -> io::Result<LogPage> {
    let limit = scan.limit.clamp(1, MAX_LOG_PAGE);
    let mut collect = Collect {
        scan,
        before: scan.before.unwrap_or(u64::MAX),
        since: scan.since.unwrap_or(0),
        want: limit + 1,
        found: Vec::new(),
        damaged: 0,
        scanned: 0,
    };
    let segments = list_segments(dir)?;
    let older: Vec<&Segment> = segments.iter().rev().filter(|s| s.first_t < collect.before).collect();
    let mut searched_to = None;
    for (index, segment) in older.iter().enumerate() {
        let end = if segment.compressed { collect.compressed(segment)? } else { collect.plain(&segment.path)? };
        match end {
            End::Full | End::Old => break,
            End::Budget(t) => {
                searched_to = Some(t);
                break;
            }
            End::Exhausted => {}
        }
        // 이 파일이 기간의 시작보다 먼저 시작했으면 더 오래된 파일에는 맞는 기록이 없다
        if segment.first_t <= collect.since {
            break;
        }
        if collect.scanned >= scan.budget && index + 1 < older.len() {
            searched_to = Some(segment.first_t);
            break;
        }
    }
    let mut entries = collect.found;
    let more = entries.len() > limit;
    entries.truncate(limit);
    entries.reverse();
    if more {
        searched_to = None;
    }
    Ok(LogPage {
        next_before: if more { entries.first().map(|e| e.t) } else { searched_to },
        entries,
        damaged: collect.damaged,
        untrusted: kind != LogKind::Admin,
        searched_to,
    })
}

/// 내보내기 조건: `[since, until)` 기간에서 `keep`이 받아들이는 기록
pub struct LogRange<'a> {
    pub since: Option<u64>,
    pub until: Option<u64>,
    pub keep: &'a dyn Fn(&LogEntry) -> bool,
    /// [`LogScan::needle`]과 같다
    pub needle: Option<&'a [u8]>,
}

/// 내보내기 결과
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExportStats {
    pub entries: u64,
    pub damaged: u64,
}

/// 오래된 것부터 조건에 맞는 기록을 모두 넘긴다. `out`이 false를 돌려주면 멈춘다.
fn export_dir(dir: &Path, range: &LogRange, out: &mut dyn FnMut(&LogEntry) -> io::Result<bool>) -> io::Result<ExportStats> {
    let since = range.since.unwrap_or(0);
    let until = range.until.unwrap_or(u64::MAX);
    let segments = list_segments(dir)?;
    let mut stats = ExportStats::default();
    for (index, segment) in segments.iter().enumerate() {
        // 다음 파일이 기간 시작 전에 시작하면 이 파일의 기록은 모두 기간 밖이다
        if segments.get(index + 1).is_some_and(|next| next.first_t <= since) {
            continue;
        }
        if segment.first_t >= until {
            break;
        }
        let mut reader: Box<dyn BufRead> = if segment.compressed {
            segment_reader(segment)?
        } else {
            let mut file = File::open(&segment.path)?;
            let len = file.metadata()?.len();
            let start = if since == 0 || len <= PROBE_SPAN { 0 } else { bounds_of(&mut file, len, since)?.0 };
            file.seek(SeekFrom::Start(start))?;
            Box::new(BufReader::new(file.take(len - start)))
        };
        let mut stop = false;
        let broken = read_lines(&mut *reader, &mut |line| match examine(range.keep, range.needle, until, since, line) {
            Seen::TooNew => {
                stop = true;
                Ok(false)
            }
            Seen::Damaged => {
                stats.damaged += 1;
                Ok(true)
            }
            Seen::Hit(entry) => {
                stats.entries += 1;
                if out(&entry)? {
                    Ok(true)
                } else {
                    stop = true;
                    Ok(false)
                }
            }
            Seen::TooOld | Seen::Skipped(_) => Ok(true),
        })?;
        stats.damaged += broken;
        if stop {
            break;
        }
    }
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(limits: LogLimits) -> (tempfile::TempDir, Arc<LogStore>, LogSink, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let instance = tmp.path().join("instance");
        fs::create_dir_all(&instance).unwrap();
        let root = instance.join("logs");
        let store = Arc::new(LogStore::with_limits(limits));
        let sink = LogSink::new(Arc::clone(&store), root.clone());
        (tmp, store, sink, root)
    }

    fn fast() -> LogLimits {
        LogLimits { min_flush: Duration::from_millis(1), ..LogLimits::default() }
    }

    fn plain_scan(before: Option<u64>, limit: usize) -> LogScan<'static> {
        LogScan { before, since: None, limit, keep: &|_| true, needle: None, budget: u64::MAX }
    }

    fn texts(page: &LogPage) -> Vec<&str> {
        page.entries.iter().filter_map(|e| e.m.as_deref()).collect()
    }

    fn active_file(root: &Path) -> PathBuf {
        list_segments(&root.join("server")).unwrap().last().unwrap().path.clone()
    }

    /// 압축과 보관 정리가 끝날 때까지 기다린다
    fn wait_maintenance(store: &LogStore) {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            {
                let state = store.shared.maintenance.lock().unwrap();
                if !state.running && state.pending.is_empty() {
                    return;
                }
            }
            assert!(Instant::now() < end, "maintenance did not finish");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn line_format_is_readable_and_checked() {
        let entry = LogEntry { t: 5, s: "stdout".into(), by: None, m: Some("한글 \"따옴표\"\n줄바꿈".into()), d: None };
        let line = encode(&entry);
        assert_eq!(line.iter().filter(|b| **b == b'\n').count(), 1);
        assert!(String::from_utf8_lossy(&line).contains("한글"));
        assert_eq!(decode(&line[..line.len() - 1]), Some(entry));
        let mut broken = line[..line.len() - 1].to_vec();
        let last = broken.len() - 3;
        broken[last] ^= 1;
        assert_eq!(decode(&broken), None);
        assert_eq!(decode(b"short"), None);
    }

    #[test]
    fn records_are_durable_ordered_and_paged() {
        let (_tmp, store, sink, root) = fixture(fast());
        for i in 0..25 {
            sink.server_line(ConsoleStream::Stdout, &format!("line {i}"));
        }
        sink.admin("player.ban", "local", Some(serde_json::json!({ "name": "Steve" })));

        let page = store.read_page(&root, LogKind::Server, None, 10).unwrap();
        assert_eq!(texts(&page), (15..25).map(|i| format!("line {i}")).collect::<Vec<_>>());
        assert!(page.untrusted);
        assert!(page.entries.windows(2).all(|w| w[0].t < w[1].t));
        let older = store.read_page(&root, LogKind::Server, page.next_before, 10).unwrap();
        assert_eq!(texts(&older)[0], "line 5");
        let oldest = store.read_page(&root, LogKind::Server, older.next_before, 10).unwrap();
        assert_eq!(oldest.entries.len(), 5);
        assert_eq!(oldest.next_before, None);

        let admin = store.read_page(&root, LogKind::Admin, None, 10).unwrap();
        assert_eq!(admin.entries[0].s, "player.ban");
        assert_eq!(admin.entries[0].by.as_deref(), Some("local"));
        assert!(!admin.untrusted);
    }

    #[test]
    fn torn_and_corrupt_tail_is_repaired() {
        let (_tmp, store, sink, root) = fixture(fast());
        for i in 0..5 {
            sink.server_line(ConsoleStream::Stdout, &format!("line {i}"));
        }
        store.flush();
        let path = active_file(&root);
        drop(sink);
        drop(store);
        std::thread::sleep(Duration::from_millis(30));

        // 체크섬이 틀린 완전한 줄 + 쓰다 끊긴 줄
        let good_len = fs::metadata(&path).unwrap().len();
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(b"00000000 {\"t\":9,\"s\":\"stdout\"}\n").unwrap();
        file.write_all(b"1234abcd {\"t\":10,\"s\":\"std").unwrap();
        drop(file);

        let store = Arc::new(LogStore::with_limits(fast()));
        let sink = LogSink::new(Arc::clone(&store), root.clone());
        sink.server_line(ConsoleStream::Stdout, "after crash");
        let page = store.read_page(&root, LogKind::Server, None, 50).unwrap();
        assert_eq!(texts(&page), ["line 0", "line 1", "line 2", "line 3", "line 4", "after crash"]);
        assert_eq!(page.damaged, 0);
        assert!(fs::metadata(&path).unwrap().len() > good_len);
    }

    #[test]
    fn damage_in_the_middle_only_skips_that_line() {
        let (_tmp, store, sink, root) = fixture(fast());
        for i in 0..3 {
            sink.server_line(ConsoleStream::Stdout, &format!("line {i}"));
        }
        store.flush();
        let path = active_file(&root);
        let mut bytes = fs::read(&path).unwrap();
        let second = bytes.iter().position(|b| *b == b'\n').unwrap() + 20;
        bytes[second] ^= 1;
        fs::write(&path, bytes).unwrap();
        let page = read_page(&root.join("server"), LogKind::Server, &plain_scan(None, 10)).unwrap();
        assert_eq!(texts(&page), ["line 0", "line 2"]);
        assert_eq!(page.damaged, 1);
    }

    #[test]
    fn full_segments_rotate_compress_and_stay_readable() {
        let limits = LogLimits { segment_bytes: 2_000, ..fast() };
        let (_tmp, store, sink, root) = fixture(limits);
        for i in 0..200 {
            sink.server_line(ConsoleStream::Stdout, &format!("repeated log line number {i}"));
        }
        store.flush();
        wait_maintenance(&store);
        let segments = list_segments(&root.join("server")).unwrap();
        assert!(segments.len() > 3);
        assert!(segments[..segments.len() - 1].iter().all(|s| s.compressed));
        assert!(!segments.last().unwrap().compressed);

        let mut all = Vec::new();
        let mut before = None;
        loop {
            let page = store.read_page(&root, LogKind::Server, before, 37).unwrap();
            let mut chunk: Vec<String> = texts(&page).into_iter().map(str::to_owned).collect();
            chunk.append(&mut all);
            all = chunk;
            before = page.next_before;
            if before.is_none() {
                break;
            }
        }
        assert_eq!(all.len(), 200);
        assert_eq!(all[0], "repeated log line number 0");
        assert_eq!(all[199], "repeated log line number 199");
    }

    #[test]
    fn retention_removes_old_files_but_keeps_active_and_admin_longest() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("logs");
        let server = root.join("server");
        let admin = root.join("admin");
        fs::create_dir_all(&server).unwrap();
        fs::create_dir_all(&admin).unwrap();
        let now = SystemTime::now();
        let day = Duration::from_secs(86_400);
        let write = |dir: &Path, stem: u64, age: Duration, size: usize| {
            let path = dir.join(format!("{stem:020}{GZ_EXT}"));
            let file = File::create(&path).unwrap();
            file.set_len(size as u64).unwrap();
            file.set_modified(now - age).unwrap();
            path
        };
        let expired = write(&server, 1, day * 40, 10);
        let old_server = write(&server, 2, day * 5, 100);
        let new_server = write(&server, 3, day * 2, 100);
        let active = write(&server, 4, day * 50, 100);
        let old_admin = write(&admin, 1, day * 6, 100);
        let active_admin = write(&admin, 2, Duration::ZERO, 10);

        let limits = LogLimits { max_age: day * 30, max_bytes: 320, ..LogLimits::default() };
        apply_retention(&root, &limits, now).unwrap();
        assert!(!expired.exists());
        assert!(!old_server.exists(), "oldest server log goes first");
        assert!(new_server.exists());
        assert!(active.exists(), "file being written is never removed");
        assert!(old_admin.exists(), "admin logs are removed last");
        assert!(active_admin.exists());
    }

    #[test]
    fn full_queue_drops_server_lines_but_not_admin_and_records_it() {
        let limits = LogLimits { queue_bytes: ITEM_OVERHEAD * 3, min_flush: Duration::from_millis(1), ..LogLimits::default() };
        let (_tmp, store, sink, root) = fixture(limits);
        store.ensure_writer();
        {
            let mut queue = store.shared.queue.lock().unwrap();
            let key: Arc<Path> = Arc::clone(&sink.root);
            queue.bytes = limits.queue_bytes;
            *queue.dropped.entry(key).or_insert(0) += 7;
        }
        store.shared.wake.notify_one();
        sink.admin("server.stop", "local", None);
        let page = store.read_page(&root, LogKind::Server, None, 10).unwrap();
        let notice = page.entries.iter().find(|e| e.s == "dropped").expect("drop notice");
        assert_eq!(notice.d.as_ref().unwrap()["count"], 7);
        let admin = store.read_page(&root, LogKind::Admin, None, 10).unwrap();
        assert_eq!(admin.entries.len(), 1);
    }

    #[test]
    fn push_never_grows_past_the_limit() {
        let limits = LogLimits { queue_bytes: 1_000, ..LogLimits::default() };
        let store = LogStore::with_limits(limits);
        let root: Arc<Path> = Arc::from(PathBuf::from("does-not-exist/logs"));
        store.started.call_once(|| {});
        for i in 0..100 {
            store.push(
                &root,
                LogKind::Server,
                LogEntry { t: i, s: "stdout".into(), by: None, m: Some("x".repeat(100)), d: None },
            );
        }
        store.push(&root, LogKind::Admin, LogEntry { t: 1, s: "a".into(), by: None, m: None, d: None });
        let queue = store.shared.queue.lock().unwrap();
        assert_eq!(queue.items.iter().filter(|i| i.kind == LogKind::Server).count(), 4);
        assert_eq!(queue.items.iter().filter(|i| i.kind == LogKind::Admin).count(), 1);
        assert_eq!(queue.dropped[&root], 96);
    }

    #[test]
    fn deleted_server_is_not_recreated_and_handles_close() {
        let (tmp, store, sink, root) = fixture(fast());
        sink.server_line(ConsoleStream::Stdout, "before");
        store.flush();
        let instance = root.parent().unwrap().to_owned();
        store.close_dir(&root);
        let moved = tmp.path().join("moved");
        fs::rename(&instance, &moved).expect("no open file blocks the move");
        sink.server_line(ConsoleStream::Stdout, "after");
        store.flush();
        assert!(!instance.exists());
        store.release_dir(&root);
    }

    /// 실측용. `cargo test --release -p dse-core --lib log_store_cost -- --ignored --nocapture`
    #[test]
    #[ignore = "measurement"]
    fn log_store_cost() {
        let (_tmp, store, sink, root) = fixture(LogLimits::default());
        sink.server_line(ConsoleStream::Stdout, "first");
        store.flush();

        let mut single = Vec::new();
        for i in 0..200 {
            let start = Instant::now();
            sink.server_line(ConsoleStream::Stdout, &format!("quiet line {i}"));
            store.flush();
            single.push(start.elapsed());
            std::thread::sleep(Duration::from_millis(55));
        }
        single.sort();
        println!(
            "single durable write: median {:?}, p99 {:?}",
            single[single.len() / 2],
            single[single.len() * 99 / 100]
        );

        const BURST: u32 = 100_000;
        let text = "[2026-11-24 12:00:00:000 INFO] a typical bedrock server log line for measurement";
        let start = Instant::now();
        for _ in 0..BURST {
            sink.server_line(ConsoleStream::Stdout, text);
        }
        let queued = start.elapsed();
        store.flush();
        let total = start.elapsed();
        let dropped = store.read_page(&root, LogKind::Server, None, 500).unwrap();
        let notices: u64 = dropped
            .entries
            .iter()
            .filter(|e| e.s == "dropped")
            .filter_map(|e| e.d.as_ref()?.get("count")?.as_u64())
            .sum();
        println!(
            "enqueue: {:.0} ns/line, {BURST} lines durable in {total:?}, dropped in last page {notices}",
            queued.as_nanos() as f64 / f64::from(BURST)
        );
    }

    /// 쪽을 넘기며 모두 읽는다 (오래된 것부터)
    fn read_all(scan: &dyn Fn(Option<u64>) -> LogPage) -> Vec<LogEntry> {
        let mut all: Vec<LogEntry> = Vec::new();
        let mut before = None;
        loop {
            let mut page = scan(before);
            page.entries.append(&mut all);
            all = page.entries;
            before = page.next_before;
            if before.is_none() {
                return all;
            }
        }
    }

    #[test]
    fn reading_backwards_matches_every_line_of_a_large_file() {
        let (_tmp, store, sink, root) = fixture(fast());
        // 줄 길이를 바꿔 덩어리 경계가 줄 중간에 걸리게 한다
        for i in 0..6_000 {
            sink.server_line(ConsoleStream::Stdout, &format!("line {i} {}", "가나다".repeat(i % 40)));
        }
        store.flush();
        assert!(fs::metadata(active_file(&root)).unwrap().len() > 4 * SCAN_CHUNK);
        let all = read_all(&|before| store.read_page(&root, LogKind::Server, before, 333).unwrap());
        assert_eq!(all.len(), 6_000);
        for (i, entry) in all.iter().enumerate() {
            assert!(entry.m.as_deref().unwrap().starts_with(&format!("line {i} ")));
        }
        // 중간 시각에서 시작해도 이분 탐색이 정확한 위치를 찾는다
        let middle = all[3_210].t;
        let page = store.read_page(&root, LogKind::Server, Some(middle), 5).unwrap();
        assert_eq!(page.entries.last().unwrap().t, all[3_209].t);
        assert_eq!(page.entries.len(), 5);
    }

    #[test]
    fn search_skips_non_matching_lines_and_stops_at_the_budget() {
        let limits = LogLimits { segment_bytes: 64 * 1024, ..fast() };
        let (_tmp, store, sink, root) = fixture(limits);
        for i in 0..3_000 {
            let text = if i % 500 == 7 { format!("Player connected: Alex_{i}") } else { format!("noise line {i}") };
            sink.server_line(ConsoleStream::Stdout, &text);
        }
        store.flush();
        wait_maintenance(&store);
        let needle = b"alex".to_vec();
        let keep = |e: &LogEntry| e.m.as_deref().is_some_and(|m| m.to_lowercase().contains("alex"));
        let search = |before, budget| {
            store
                .scan(&root, LogKind::Server, &LogScan { before, since: None, limit: 50, keep: &keep, needle: Some(&needle), budget })
                .unwrap()
        };
        let page = search(None, u64::MAX);
        assert_eq!(texts(&page), ["Player connected: Alex_7", "Player connected: Alex_507", "Player connected: Alex_1007", "Player connected: Alex_1507", "Player connected: Alex_2007", "Player connected: Alex_2507"]);
        assert_eq!(page.searched_to, None);
        assert_eq!(page.next_before, None);

        // 작은 한도로 찾으면 이어서 찾을 위치를 돌려주고, 이어 찾은 결과를 합치면 같다
        let found = read_all(&|before| {
            let page = search(before, 20 * 1024);
            if page.next_before.is_some() {
                assert!(page.searched_to.is_some());
            }
            page
        });
        assert_eq!(found.len(), 6);
        assert!(found.windows(2).all(|w| w[0].t < w[1].t));
    }

    #[test]
    fn export_streams_the_period_in_order() {
        let limits = LogLimits { segment_bytes: 8 * 1024, ..fast() };
        let (_tmp, store, sink, root) = fixture(limits);
        for i in 0..1_000 {
            sink.server_line(ConsoleStream::Stdout, &format!("export line {i}"));
        }
        store.flush();
        wait_maintenance(&store);
        let all = read_all(&|before| store.read_page(&root, LogKind::Server, before, 500).unwrap());
        let (since, until) = (all[123].t, all[877].t);
        let mut out = Vec::new();
        let stats = store
            .export(&root, LogKind::Server, &LogRange { since: Some(since), until: Some(until), keep: &|_| true, needle: None }, &mut |e| {
                out.push(e.m.clone().unwrap());
                Ok(true)
            })
            .unwrap();
        assert_eq!(stats.entries, 754);
        assert_eq!(out.first().unwrap(), "export line 123");
        assert_eq!(out.last().unwrap(), "export line 876");

        // 받는 쪽이 멈추면 더 읽지 않는다
        let mut taken = 0;
        let stats = store
            .export(&root, LogKind::Server, &LogRange { since: None, until: None, keep: &|_| true, needle: Some(b"line 9") }, &mut |_| {
                taken += 1;
                Ok(taken < 3)
            })
            .unwrap();
        assert_eq!((taken, stats.entries), (3, 3));
    }

    #[test]
    fn overly_long_and_torn_lines_are_skipped_backwards() {
        let (_tmp, store, sink, root) = fixture(fast());
        sink.server_line(ConsoleStream::Stdout, "before");
        store.flush();
        let path = active_file(&root);
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(&vec![b'x'; (MAX_READ_LINE + 3 * SCAN_CHUNK) as usize]).unwrap();
        file.write_all(b"\n").unwrap();
        drop(file);
        // 다음 줄은 정상 기록, 마지막 조각은 쓰는 중인 줄처럼 둔다
        let good = encode(&LogEntry { t: u64::MAX / 2, s: "stdout".into(), by: None, m: Some("after".into()), d: None });
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(&good).unwrap();
        file.write_all(b"1234abcd {\"t\":").unwrap();
        drop(file);
        let page = read_page(&root.join("server"), LogKind::Server, &plain_scan(None, 10)).unwrap();
        assert_eq!(texts(&page), ["before", "after"]);
        assert_eq!(page.damaged, 1);
    }

    #[test]
    fn peek_and_fold_helpers() {
        let line = encode(&LogEntry { t: 1_234_567, s: "stdout".into(), by: None, m: Some("Hello 세계".into()), d: None });
        let body = &line[..line.len() - 1];
        assert_eq!(peek_t(body), Some(1_234_567));
        assert_eq!(peek_t(b"00000000 {\"s\":1}"), None);
        assert!(contains_folded(body, b"hello"));
        assert!(contains_folded(body, "세계".as_bytes()));
        assert!(!contains_folded(body, b"bye"));
        assert!(contains_folded(b"", b""));
    }

    /// 큰 로그 실측용. `cargo test --release -p dse-core --lib large_log_reads -- --ignored --nocapture`
    #[test]
    #[ignore = "measurement"]
    fn large_log_reads() {
        let (_tmp, store, sink, root) = fixture(LogLimits::default());
        let text = "[2026-11-24 12:00:00:000 INFO] Player connected: Steve, xuid: 2535400000000000, a typical line";
        let start = Instant::now();
        for i in 0..800_000u32 {
            if i == 123_456 {
                sink.server_line(ConsoleStream::Stdout, "a rare needle line");
            }
            sink.server_line(ConsoleStream::Stdout, text);
            if i % 10_000 == 0 {
                store.flush();
            }
        }
        store.flush();
        wait_maintenance(&store);
        let dir = root.join("server");
        let segments = list_segments(&dir).unwrap();
        let total: u64 = segments.iter().map(|s| fs::metadata(&s.path).unwrap().len()).sum();
        let active = segments.last().unwrap();
        println!(
            "wrote in {:?}: {} files, {:.1} MB on disk, active {:.1} MB",
            start.elapsed(),
            segments.len(),
            total as f64 / 1e6,
            fs::metadata(&active.path).unwrap().len() as f64 / 1e6
        );
        let time = |label: &str, f: &dyn Fn() -> usize| {
            let mut runs: Vec<Duration> = (0..5)
                .map(|_| {
                    let at = Instant::now();
                    let n = f();
                    assert!(n > 0, "{label} found nothing");
                    at.elapsed()
                })
                .collect();
            runs.sort();
            println!("{label}: median {:?}", runs[2]);
        };
        time("latest 200 lines", &|| store.read_page(&root, LogKind::Server, None, 200).unwrap().entries.len());
        let latest = store.read_page(&root, LogKind::Server, None, 200).unwrap();
        let mid_active = (active.first_t + latest.entries[0].t) / 2;
        time("200 lines from the middle of the active file", &|| {
            store.read_page(&root, LogKind::Server, Some(mid_active), 200).unwrap().entries.len()
        });
        // 압축본의 끝부분: 파일 하나를 모두 풀어야 한다
        let older = active.first_t;
        time("200 lines from a compressed file", &|| {
            store.read_page(&root, LogKind::Server, Some(older), 200).unwrap().entries.len()
        });
        time("whole active file forward (old way of reading the latest page)", &|| {
            let mut n = 0;
            let mut reader = segment_reader(active).unwrap();
            read_lines(&mut *reader, &mut |line| {
                n += usize::from(decode(line).is_some());
                Ok(true)
            })
            .unwrap();
            n
        });
        let needle = b"rare needle".to_vec();
        let keep = |e: &LogEntry| e.m.as_deref().is_some_and(|m| m.contains("rare needle"));
        time("search one budget (64 MB)", &|| {
            let scan = LogScan { before: None, since: None, limit: 200, keep: &keep, needle: Some(&needle), budget: DEFAULT_SCAN_BUDGET };
            let page = store.scan(&root, LogKind::Server, &scan).unwrap();
            usize::from(page.searched_to.is_some()) + page.entries.len()
        });
        time("search everything", &|| {
            let scan = LogScan { before: None, since: None, limit: 200, keep: &keep, needle: Some(&needle), budget: u64::MAX };
            store.scan(&root, LogKind::Server, &scan).unwrap().entries.len()
        });
        time("export everything as JSON lines", &|| {
            let mut bytes = 0;
            let stats = store
                .export(&root, LogKind::Server, &LogRange { since: None, until: None, keep: &|_| true, needle: None }, &mut |e| {
                    bytes += serde_json::to_vec(e).unwrap().len();
                    Ok(true)
                })
                .unwrap();
            stats.entries as usize
        });
    }

    #[test]
    fn clock_going_backwards_keeps_order() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("instance").join("logs");
        fs::create_dir_all(root.parent().unwrap()).unwrap();
        let limits = LogLimits::default();
        let mut file = ActiveFile::open(&root, LogKind::Server, &limits).unwrap().unwrap();
        for t in [100, 50, 50, 200] {
            file.append(LogEntry { t, s: "stdout".into(), by: None, m: None, d: None }, &limits).unwrap();
        }
        file.commit().unwrap();
        let page = read_page(&root.join("server"), LogKind::Server, &plain_scan(None, 10)).unwrap();
        assert_eq!(page.entries.iter().map(|e| e.t).collect::<Vec<_>>(), [100, 101, 102, 200]);
    }
}

// 엔진 API 클라이언트. 데스크톱 창과 원격 브라우저가 똑같이 사용한다.

const TOKEN_KEY = 'dse.token';
/** 다른 기기에서 로그인한 세션. "로그인 유지"면 localStorage, 아니면 이 탭에만 둔다 */
const SESSION_KEY = 'dse.session';
let token: string | null = null;
let session = false;

/**
 * 엔진이 URL 조각(#token=...)으로 넘겨준 로컬 토큰을 읽어 보관하고 주소창에서 지운다.
 * 조각(#)은 서버로 전송되지 않으므로 서버 로그에 남지 않는다.
 */
export function captureTokenFromUrl(): void {
  const params = new URLSearchParams(location.hash.slice(1));
  const fromUrl = params.get('token');
  if (fromUrl) {
    token = fromUrl;
    try {
      sessionStorage.setItem(TOKEN_KEY, fromUrl);
    } catch {
      /* 저장소를 못 써도 이번 페이지 동안은 메모리 값으로 동작 */
    }
    history.replaceState(null, '', location.pathname + location.search);
    return;
  }
  try {
    token = sessionStorage.getItem(TOKEN_KEY);
    if (!token) {
      token = sessionStorage.getItem(SESSION_KEY) ?? localStorage.getItem(SESSION_KEY);
      session = token !== null;
    }
  } catch {
    token = null;
  }
}

// 이 모듈을 처음 불러올 때 바로 토큰을 읽는다. (다른 모듈이 import 시점에 연결을 시작해도 토큰이 준비돼 있도록)
captureTokenFromUrl();

/** 로그인 화면을 보여야 하는지: 원격 입구인데 아직 로그인하지 않았을 때 */
export async function needsLogin(): Promise<boolean> {
  if (token) return false;
  try {
    const res = await fetch('/api/v1/health');
    return ((await res.json()) as { login?: boolean }).login === true;
  } catch {
    return false;
  }
}

function forgetSession() {
  token = null;
  session = false;
  try {
    sessionStorage.removeItem(SESSION_KEY);
    localStorage.removeItem(SESSION_KEY);
  } catch {
    /* 저장소를 못 쓰면 지울 것도 없다 */
  }
}

/** 비밀번호로 로그인한다. 성공하면 화면을 새로 연다. */
export async function login(password: string, remember: boolean): Promise<void> {
  const res = await fetch('/api/v1/auth/login', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ password, remember }),
  });
  const body = (await res.json().catch(() => ({}))) as { token?: string; error?: string; message?: string; retryAfterSecs?: number };
  if (!res.ok || !body.token) {
    throw new ApiError(res.status, body.error ?? null, body.message ?? `${res.status}`, body.retryAfterSecs ?? null);
  }
  (remember ? localStorage : sessionStorage).setItem(SESSION_KEY, body.token);
  location.reload();
}

export async function logout(): Promise<void> {
  await request<void>('/auth/logout', { method: 'POST' }).catch(() => undefined);
  forgetSession();
  location.reload();
}

export class ApiError extends Error {
  constructor(
    readonly status: number,
    readonly code: string | null,
    message: string,
    /** 로그인을 여러 번 틀렸을 때 기다릴 시간 (초) */
    readonly retryAfterSecs: number | null = null,
  ) {
    super(message);
  }
}

async function request<T>(path: string, init: RequestInit = {}): Promise<T> {
  const headers = new Headers(init.headers);
  if (init.body && !headers.has('Content-Type')) headers.set('Content-Type', 'application/json');
  const res = await send(path, { ...init, headers });
  if (res.status === 204) return undefined as T;
  return (await res.json()) as T;
}

/** 인증을 붙여 보내고, 실패하면 `ApiError`를 던진다 */
async function send(path: string, init: RequestInit = {}): Promise<Response> {
  const headers = new Headers(init.headers);
  if (token) headers.set('Authorization', `Bearer ${token}`);
  const res = await fetch(`/api/v1${path}`, { ...init, headers });
  // 로그인이 끝났거나 이 기기를 내보냈다: 로그인 화면으로
  if (res.status === 401 && session) {
    forgetSession();
    location.reload();
  }
  if (!res.ok) {
    let code: string | null = null;
    let message = `${res.status} ${res.statusText}`;
    try {
      const body = await res.json();
      code = body.error ?? null;
      message = body.message ?? message;
    } catch {
      /* 본문이 JSON이 아님 */
    }
    throw new ApiError(res.status, code, message);
  }
  return res;
}

const post = <T>(path: string, body?: unknown) =>
  request<T>(path, { method: 'POST', body: body === undefined ? undefined : JSON.stringify(body) });

const put = <T>(path: string, body: unknown) =>
  request<T>(path, { method: 'PUT', body: JSON.stringify(body) });

// ---- 타입 (추후 Rust 타입에서 자동 생성 예정) ----

export type ThemePreference = 'system' | 'light' | 'dark';

export type ServerListView = 'list' | 'card' | 'icon';
export type PlayerListView = 'list' | 'gallery' | 'table';
/** 데스크톱 앱 창을 닫았을 때 */
export type CloseAction = 'whenRunning' | 'tray' | 'quit';

export interface UiPreferences {
  theme: ThemePreference;
  serverView: ServerListView;
  playerView: PlayerListView;
  closeAction: CloseAction;
}

export interface EngineInfo {
  name: string;
  version: string;
  os: string;
  arch: string;
  uptimeSecs: number;
  dataRoot: string;
  dataRootMode: 'portable' | 'installed' | 'custom';
  instanceCount: number;
  canOpenFolder: boolean;
  /** 다른 기기에서 로그인해 보고 있는지 */
  remoteUser: boolean;
  /** 다른 기기의 접속을 허용해 두었는지 */
  remoteEnabled: boolean;
}

export interface RemoteSession {
  id: string;
  device: string;
  createdAt: string;
  lastUsedAt: string;
  current: boolean;
}

export interface RemoteAccess {
  enabled: boolean;
  port: number;
  internet: boolean;
  passwordSet: boolean;
  listening: boolean;
  error: string | null;
  addresses: { url: string; kind: 'lan' | 'tailscale' }[];
  sessions: RemoteSession[];
  /** 이 기기의 화면에서만 바꿀 수 있다 */
  canChange: boolean;
  minPasswordChars: number;
}

export interface RenamedInstance {
  instance: InstanceSummary;
  restartRequired: boolean;
}

export interface DeletedInstance {
  worldCopy: { path: string; bytes: number } | null;
  cleanupPending: boolean;
}

export type ServerKind = 'bedrock' | 'java';
export type JavaSoftware = 'vanilla' | 'paper' | 'velocity' | 'fabric' | 'neoforge' | 'forge';
/** 모드 로더 서버 (mods 폴더, 공식 설치 파일로 설치) */
export type ModLoader = 'fabric' | 'neoforge' | 'forge';

export function isModLoader(s: JavaSoftware | null | undefined): s is ModLoader {
  return s === 'fabric' || s === 'neoforge' || s === 'forge';
}

export interface NetworkMember {
  id: string;
  name: string;
  role: 'proxy' | 'server';
  key?: string;
}

export interface NetworkView {
  id: string;
  name: string;
  proxy: string | null;
  servers: [string, string][];
}

// ---- 배포 연결 (M7, docs/specs/M7_MANIFEST.md) ----
export interface PublisherLink {
  distribution: string;
  server: string;
  target?: string;
  channel?: string;
  trustedHosts?: string[];
  applied?: { key: string; version: string; at: string };
}
export interface DistReference {
  url: string;
  size: number;
}
export interface DistServer {
  id: string;
  name: string;
  edition: string;
  defaultChannel?: string;
  channels: {
    id: string;
    name: string;
    serverManifest?: DistReference;
    targets: { id: string; name: string; role?: string; serverManifest: DistReference }[];
  }[];
}
export interface ManifestCheck {
  link: PublisherLink;
  manifestId: string;
  manifestVersion: string;
  manifestKey: string;
  upToDate: boolean;
  fetch: { path: string; name?: string; size: number; archive: boolean; source: string }[];
  keep: number;
  remove: string[];
  leftChanged: string[];
  /** 이름·판으로 본 바뀜: 추가, 업데이트(v1 → v2), 다시 맞춤, 치움 */
  changes: { kind: 'added' | 'updated' | 'repaired' | 'removed'; path: string; name: string; from?: string; to?: string }[];
  /** 치운 파일을 보관하는 적용 횟수 */
  keptApplies: number;
  unknownHosts: string[];
  /** 읽기 전용 토큰을 넣어야 받을 수 있는 비공개 저장소 */
  privateRepos: string[];
  warnings: string[];
  /** 퍼블리셔로 보낸 뒤 서버에서 바뀌었는데 이번 적용이 덮을 설정 파일 */
  changedAfterSending: string[];
  /** Bedrock: 지금 월드에서 켤 팩 (MANIFEST_V1 §5.2) */
  packs?: { kind: 'behavior' | 'resource'; uuid: string; version?: [number, number, number]; path: string }[];
  /** Bedrock: server.properties `texturepack-required`로 둘 값 */
  requireClientPacks?: boolean;
}

/** 비공개 저장소에 보낸 설정 파일 (Core H-008) */
/** 지금 보내면 올라갈 것 */
export interface ConfigsPreview {
  files: number;
  /** 마지막으로 보낸 뒤 새로 생기거나 바뀐 것 */
  changed: string[];
  removed: number;
  left: SentConfigs['left'];
}

export interface SentConfigs {
  repo: string;
  sentAt: string;
  files: number;
  changed: number;
  removed: number;
  /** 보내지 않은 파일과 이유: secret, engine, encoding, large */
  left: { path: string; reason: string }[];
}

export interface PluginEntry {
  file: string;
  enabled: boolean;
  name?: string;
  version?: string;
  description?: string;
  authors: string[];
  kind?: 'paper' | 'bukkit' | 'velocity' | 'fabric' | 'neoforge' | 'forge';
  size: number;
  /** 배포 연결로 들어온 파일 */
  managed: boolean;
  /** 클라이언트 전용 모드 (서버에서는 쓸모없거나 시작을 막는다) */
  clientOnly: boolean;
}
export interface DatapackEntry {
  id: string;
  name: string;
  description: string | null;
  size: number;
  /** 파일로 있는 자리. 모드 안에 든 팩이면 없다 */
  place: 'world' | 'global' | null;
  enabled: boolean;
  required: boolean;
  needsRestart: boolean;
  restartPending: boolean;
  together: string[];
  switch: string | null;
  unlockedBy: string[];
}

export interface DatapacksView {
  packs: DatapackEntry[];
  running: boolean;
  busy: boolean;
  noWorld: boolean;
  restartPending: boolean;
}

export interface PluginsView {
  plugins: PluginEntry[];
  running: boolean;
  /** 보여 주는 폴더: plugins, 모드 서버는 mods */
  folder: 'plugins' | 'mods';
}

export interface CreateNetworkRequest {
  name: string;
  servers: { name: string; key: string; memoryMb?: number }[];
  /** 서버 종류 (없으면 Paper). 모드 서버는 모두 같은 게임·로더 판이고 전달 모드가 들어간다 */
  software?: 'paper' | 'fabric' | 'neoforge' | 'forge';
  version?: string;
  /** 모드 서버의 로더 판 (없으면 권하는 판) */
  loader?: string;
  external: boolean;
  proxyPort?: number;
  geyser: boolean;
  gamemode: GameMode;
  difficulty: Difficulty;
  acceptEula: boolean;
}
export type InstanceStatus = 'stopped' | 'starting' | 'running' | 'stopping' | 'crashed';

export interface InstanceSummary {
  id: string;
  name: string;
  kind: ServerKind;
  sourceType: 'vanilla' | 'custom';
  version: string | null;
  /** 자바 서버 소프트웨어 (베드락은 없음) */
  software?: JavaSoftware;
  build?: string;
  /** 속한 네트워크 (M6-d) */
  network?: NetworkMember;
  /** 연결한 배포 (M7) */
  publisher?: PublisherLink;
  createdAt: string;
  status: InstanceStatus;
  pid: number | null;
  startedAt: string | null;
  lastExitCode: number | null;
  playersOnline: number;
  recovery: RecoveryStatus | null;
}

export interface RecoveryStatus {
  state: 'waiting' | 'gaveUp';
  attempt: number;
  maxAttempts: number;
  retryAt: string | null;
  /** 서버 출력이라 신뢰할 수 없는 데이터 */
  lastLines: string[];
}

export interface RunSettings {
  restartOnCrash: boolean;
  maxRestarts: number;
}

export type WeatherKind = 'clear' | 'rain' | 'thunder';
export type PlayerGameMode = GameMode | 'spectator';
export type RuleGroup = 'cycle' | 'survival' | 'world' | 'display';
export type RuleValue = boolean | number;

export interface RuleState {
  key: string;
  group: RuleGroup;
  value: RuleValue;
  min?: number;
  max?: number;
}

export interface TuningState {
  daytime: number;
  day: number;
  weather: WeatherKind;
  difficulty: string;
  defaultGameMode: string;
  maxPlayers: number | null;
  spawn: { x: number; y: number | null; z: number } | null;
  rules: RuleState[];
  onlinePlayers: string[];
}

export interface TuningResult {
  state: TuningState;
  restartRequired: boolean;
}

export type TuningAction =
  | { action: 'time'; ticks: number }
  | { action: 'weather'; kind: WeatherKind; minutes: number | null }
  | { action: 'rule'; key: string; value: RuleValue }
  | { action: 'difficulty'; value: Difficulty }
  | { action: 'gameMode'; mode: PlayerGameMode; player: string | null }
  | { action: 'defaultGameMode'; mode: GameMode }
  | { action: 'spawn'; x: number; y: number; z: number }
  | { action: 'maxPlayers'; value: number }
  | { action: 'announce'; text: string }
  | { action: 'title'; text: string };

export type PermissionLevel = 'visitor' | 'member' | 'operator';

export interface PlayerEntry {
  name: string | null;
  xuid: string | null;
  online: boolean;
  allowlisted: boolean;
  permission: PermissionLevel;
  customPermission: boolean;
  firstSeen: string | null;
  lastSeen: string | null;
  onlineSince: string | null;
  playSeconds: number;
  sessionCount: number;
  skin: PlayerSkin | null;
  ban: BanInfo | null;
}

export interface BanInfo {
  /** 관리자가 적은 사유 */
  reason: string | null;
  bannedAt: string;
  /** 없으면 영구 */
  expiresAt: string | null;
}

export interface BanRequest {
  name: string | null;
  xuid: string | null;
  reason: string | null;
  durationMinutes: number | null;
}

export type SkinModel = 'classic' | 'slim';

export interface PlayerSkin {
  source: 'upload' | 'geyser' | 'mcApi';
  model: SkinModel;
  /** 내용이 바뀌면 달라지는 값 */
  version: string;
}

export interface CollectorStatus {
  enabled: boolean;
  categories: string[];
  catalog: { id: string; defaultOn: boolean }[];
  installed: boolean;
  active: boolean;
  restartRequired: boolean;
  received: number;
  rejected: number;
  dropped: number;
}

/** 이벤트 메뉴 항목. 플레이어 이름과 세부 값은 게임에서 온 신뢰할 수 없는 데이터다. */
export interface EventItem {
  /** 유닉스 마이크로초 */
  t: number;
  category: string;
  kind: string;
  by?: string;
  detail?: Record<string, unknown>;
  admin: boolean;
}

export interface EventPage {
  events: EventItem[];
  nextBefore: number | null;
  damaged: number;
}

export interface EventCategoryState {
  id: string;
  source: 'engine' | 'collector';
  record: boolean;
  show: boolean;
  recordLocked: boolean;
  defaultRecord: boolean;
  defaultShow: boolean;
}

export interface EventSettingsView {
  categories: EventCategoryState[];
  collectorEnabled: boolean;
}

export interface DiscordWebhookView {
  id: string;
  name: string;
  /** 가린 주소 */
  url: string;
  categories: string[];
  enabled: boolean;
  broken: 'notFound' | 'unauthorized' | null;
  sent: number;
  dropped: number;
  lastError: string | null;
}

export type LogKind = 'server' | 'activity' | 'admin';

/** 저장된 로그 한 줄. 서버 출력과 플레이어 이름은 신뢰할 수 없는 데이터다. */
export interface LogEntry {
  /** 유닉스 마이크로초 */
  t: number;
  /** 서버 로그는 출력 종류, 활동은 이벤트 종류, 관리는 작업 이름 */
  s: string;
  by?: string;
  m?: string;
  d?: Record<string, unknown>;
}

export interface LogPage {
  /** 오래된 것부터 */
  entries: LogEntry[];
  nextBefore: number | null;
  damaged: number;
  untrusted: boolean;
  /** 한 번에 훑는 한도에 걸려 이 시각보다 오래된 기록은 아직 찾지 않았다 */
  searchedTo?: number;
}

export interface LogQuery {
  kind: LogKind;
  before?: number | null;
  since?: number | null;
  until?: number | null;
  limit?: number;
  q?: string;
  player?: string;
  /** 쉼표로 구분, 점으로 끝나면 앞부분이 같은 종류 */
  action?: string;
  /** 서버 로그 분류 (쉼표로 구분): chat, connection, death, command, advancement, server, problem, other */
  topic?: string;
  x?: number | null;
  z?: number | null;
  radius?: number | null;
}

export type ExportFormat = 'text' | 'jsonl';

export type DimensionId = 'overworld' | 'nether' | 'the_end';

export interface WorldDisk {
  totalBytes: number;
  files: number;
  dbBytes: number;
  packBytes: number;
  otherBytes: number;
}

export interface LevelInfo {
  levelName: string | null;
  /** 64비트라 글자로 온다 */
  seed: string | null;
  spawn: [number, number, number] | null;
  /** 유닉스 초 */
  lastPlayed: number | null;
  loadedInCreative: boolean | null;
  commandsEnabled: boolean | null;
}

export interface DimensionChunks {
  id: DimensionId;
  chunks: number;
  /** 청크 좌표 [최소 x, 최소 z, 최대 x, 최대 z] */
  bounds: [number, number, number, number] | null;
  /** 지도 칸 한 변의 청크 수 */
  cell: number;
  /** [칸 x, 칸 z, 청크 수] */
  cells: [number, number, number][];
}

export interface ChunkSummary {
  total: number;
  dimensions: DimensionChunks[];
  skipped: number;
  /** 유닉스 초 */
  countedAt: number;
  tookMs: number;
}

export interface WorldView {
  levelName: string;
  exists: boolean;
  running: boolean;
  disk: WorldDisk | null;
  level: LevelInfo | null;
  chunks: ChunkSummary | null;
  chunksStale: boolean;
  counting: boolean;
}

/** 수집 애드온이 1초마다 보내는 현재 상태 (불러온 청크만). 이름은 게임에서 온 값이다. */
export interface WorldSnapshot {
  players: { name: string; w: number; x: number; y: number; z: number }[];
  types: string[];
  /** [차원, 종류, 수] */
  counts: [number, number, number][];
  /** [차원, 종류, x, z] */
  entities: [number, number, number, number][];
  /** [차원, 청크 x, 청크 z] */
  loaded: [number, number, number][];
  truncated: boolean;
  /** 서버가 불러온 청크를 알려 주는지 */
  loadedSupported: boolean;
  /** 서버 틱 번호 (틱 속도 계산용) */
  tick: number | null;
  tookMs: number;
}

export interface EventQuery {
  before?: number | null;
  since?: number | null;
  limit?: number;
  categories?: string[];
  player?: string;
}

export type SkinProvider = 'none' | 'geyser' | 'mcApi';

export interface SkinSettings {
  provider: SkinProvider;
}

export interface PlayersView {
  players: PlayerEntry[];
  online: number;
  allowlistEnabled: boolean;
  defaultPermission: PermissionLevel;
  running: boolean;
  skinLookup: boolean;
}

export interface PlayerSession {
  joinedAt: string;
  leftAt: string | null;
  /** 서버나 PC가 갑자기 꺼져 끝난 시각을 모른다 */
  interrupted: boolean;
  seconds: number | null;
}

export type EffectKind =
  | 'speed'
  | 'haste'
  | 'strength'
  | 'jump_boost'
  | 'regeneration'
  | 'resistance'
  | 'fire_resistance'
  | 'water_breathing'
  | 'invisibility'
  | 'night_vision'
  | 'saturation'
  | 'slow_falling'
  | 'slowness'
  | 'weakness'
  | 'poison'
  | 'levitation'
  | 'blindness';

export type PlayerAction =
  | { action: 'teleport'; x: number; y: number; z: number }
  | { action: 'teleportTo'; target: string }
  | { action: 'effect'; effect: EffectKind; seconds: number; amplifier: number }
  | { action: 'clearEffects' }
  | { action: 'experience'; amount: number; levels: boolean }
  | { action: 'give'; item: string; count: number }
  | { action: 'clearInventory' }
  | { action: 'kill' };

export type PlayerActionRequest = PlayerAction & { player: string; confirmName?: string };

export interface ProcessStats {
  cpuPercent: number;
  memoryBytes: number;
}

export interface HostStats {
  cpuPercent: number;
  memoryUsedBytes: number;
  memoryTotalBytes: number;
  cpuCount: number;
}

export interface ConsoleLine {
  seq: number;
  time: string;
  stream: 'stdout' | 'stderr' | 'engine' | 'command';
  text: string;
}

export type TaskStep =
  | 'resolve'
  | 'download'
  | 'verify'
  | 'install'
  | 'configure'
  | 'register'
  | 'snapshot'
  | 'archive'
  | 'safetyBackup'
  | 'encrypt'
  | 'upload'
  | 'decrypt'
  | 'countdown'
  | 'stopServer'
  | 'database';

export interface TaskInfo {
  id: string;
  kind: 'createInstance' | 'backup' | 'restore' | 'cloudUpload' | 'cloudDownload' | 'update' | 'installRuntime' | 'createNetwork' | 'applyManifest' | 'worldReset' | 'appUpdate';
  state: 'running' | 'succeeded' | 'failed';
  step: TaskStep | null;
  progress: { done: number; total: number | null } | null;
  instanceId: string | null;
  detail: string | null;
  error: { code: string; message: string } | null;
  createdAt: string;
  finishedAt: string | null;
}

export interface BackupEntry {
  name: string;
  /** 백업 파일 크기 */
  bytes: number;
  createdAt: string;
  mode: 'live' | 'stopped';
  reason: 'manual' | 'beforeRestore' | 'scheduled' | 'beforeUpdate' | 'beforeReset';
  serverSoftware: 'included' | 'excluded';
  world: string | null;
  version: string | null;
  files: number;
  /** 원본 파일 크기 합 */
  contentBytes: number;
  pausedMs: number | null;
  /** 함께 넣은 공유 데이터베이스 이름 (`srv_…` 서버 하나, `net_…` 네트워크) */
  database: string | null;
}

export interface UpdateCheck {
  current: string | null;
  latest: string;
  channel: 'release' | 'preview';
  updateAvailable: boolean;
  cached: boolean;
  /** 자바(Paper·Velocity) 빌드 번호 */
  currentBuild?: string;
  latestBuild?: string;
}

export interface JavaRuntimeStatus {
  major: number;
  installed: boolean;
  version: string | null;
  memoryMb: number;
  minMemoryMb: number;
  maxMemoryMb: number;
}

export interface GoogleStatus {
  clientConfigured: boolean;
  /** 공식 빌드에 클라이언트가 들어 있어 "Google로 연결"만 누르면 됨 */
  builtInClient: boolean;
  /** 관리자가 직접 만든 클라이언트를 씀 */
  ownClient: boolean;
  connected: boolean;
  account: string | null;
  connectedAt: string | null;
  loginPending: boolean;
  encryptionReady: boolean;
}

export interface CloudBackup {
  fileId: string;
  backup: string;
  bytes: number | null;
  uploadedAt: string | null;
  reason: 'manual' | 'beforeRestore' | 'scheduled' | 'beforeUpdate' | 'beforeReset';
  local: boolean;
}

export interface BackupEncryptionStatus {
  configured: boolean;
  setAt: string | null;
  minPasswordChars: number;
}

export interface BackupSchedule {
  schedule: 'off' | 'hourly' | 'daily' | 'weekly';
  everyHours: number;
  /** 자정부터 분 (저장한 화면의 시간대) */
  atMinutes: number;
  /** 0=월요일 … 6=일요일 */
  weekday: number;
  utcOffsetMinutes: number;
  keepLast: number;
  keepDaily: number;
  keepWeekly: number;
  skipUnchanged: boolean;
  catchUp: boolean;
  includeServerSoftware: boolean;
  cloudUpload: boolean;
  cloudKeepLast: number;
}

/** 공유 데이터베이스 (MariaDB) */
export interface DatabaseInfo {
  name: string;
  ownerKind: 'network' | 'server';
  ownerId: string;
  ownerName: string;
  user: string;
  sizeBytes: number;
  tables: number;
}

export interface DatabaseStatus {
  supported: boolean;
  installed: boolean;
  version: string | null;
  running: boolean;
  host: string;
  port: number | null;
  adminUser: string;
  autoStart: boolean;
  databases: DatabaseInfo[];
}

export interface DbCredentials {
  host: string;
  port: number;
  database: string | null;
  user: string;
  password: string;
  jdbcUrl: string;
}

export interface QueryResult {
  columns: string[];
  rows: string[][];
  truncated: boolean;
}

export interface DatabaseLinks {
  database: string;
  ownerKind: 'network' | 'server';
  ownerName: string;
  plugins: { id: string; name: string; servers: DatabaseLinkServer[] }[];
  /** 설정 파일을 훑어 찾은 것 */
  found: FoundDatabaseLink[];
  /** SQL을 쓰는 것 같지만 연결할 자리를 아직 찾지 못한 모드·플러그인 */
  hints: { name: string; server: string }[];
}

export interface DatabaseLinkServer {
  instanceId: string;
  name: string;
  /** 설정 파일이 있다 */
  present: boolean;
  installed: boolean;
  linked: boolean;
}

export interface FoundDatabaseLink {
  id: string;
  name: string;
  file: string;
  /** 저장 방식까지 바꿀 수 있다. 아니면 접속 값만 채운다 */
  complete: boolean;
  /** 켜면 바뀌는 값. 비밀번호는 from·to가 null */
  changes: { key: string; from: string | null; to: string | null }[];
  servers: DatabaseLinkServer[];
}

/** 플러그인을 찾을 곳 */
export type PluginSource = 'modrinth' | 'hangar';

/** 플러그인 찾기 (Modrinth·Hangar) */
export interface PluginHit {
  projectId: string;
  slug: string;
  title: string;
  description: string;
  author: string;
  downloads: number;
  iconUrl: string | null;
  /** 출처 사이트의 플러그인 페이지 */
  pageUrl: string;
}

export interface PluginVersion {
  id: string;
  name: string;
  versionNumber: string;
  published: string;
  versionType: string;
  fileName: string;
  size: number;
  /** [프로젝트 ID, 이름] */
  required: [string, string][];
}

/** 서버 설정 파일 (편집기) */
export interface ServerFileEntry {
  path: string;
  size: number;
  /** 연결한 배포가 놓은 파일 */
  managed: boolean;
}

/** 문법 문제 (줄은 1부터) */
export interface SyntaxProblem {
  line: number;
  message: string;
}

/** 다른 서버에 같은 수정을 적용한 결과 */
export interface SiblingSave {
  instanceId: string;
  name: string;
  result: 'applied' | 'unchanged' | 'conflict' | 'invalid' | 'missing';
}

export interface ServerFile {
  path: string;
  text: string;
  revision: string;
  managed: boolean;
  problem?: SyntaxProblem;
  others?: SiblingSave[];
  /** 엔진이 맞추는 값 (바꿀 수 없음, 비밀값은 가려서 옴) */
  guarded?: GuardedKey[];
}

export interface GuardedKey {
  key: string;
  secret: boolean;
  /** 여기서 바꿀 수 없다 */
  locked: boolean;
  why: string;
}

/** 같은 네트워크의 다른 서버에 있는 같은 파일 */
export interface FileSibling {
  instanceId: string;
  name: string;
  present: boolean;
  same: boolean;
  running: boolean;
  software?: JavaSoftware;
}

/** 저장하기 전에 남긴 내용 */
export interface FileVersion {
  version: string;
  at: string;
  size: number;
}

/** 예약 재시작 */
export interface RestartSchedule {
  schedule: 'off' | 'daily' | 'weekly';
  weekday: number;
  atMinutes: number;
  utcOffsetMinutes: number;
  warnMinutes: number[];
}

export interface RestartScheduleView extends RestartSchedule {
  nextRunAt: string | null;
  lastRunAt: string | null;
  lastResult: 'ok' | 'skipped' | 'failed' | null;
}

export type MaintenanceKind = 'scheduled' | 'emergency';

/** 정한 요일·시각마다 하는 점검 */
export interface RegularMaintenance {
  id: string;
  enabled: boolean;
  /** 0=월요일 … 6=일요일, 비어 있으면 매일 */
  weekdays: number[];
  atMinutes: number;
  utcOffsetMinutes: number;
  /** 점검 시간(분) */
  minutes: number;
  message: string;
}

export interface MaintenanceWindow {
  id: string;
  kind: MaintenanceKind;
  startsAt: string;
  /** 없으면 정해지지 않음 */
  endsAt: string | null;
  message: string;
  active: boolean;
  regular: boolean;
}

/** 서버 안의 도트 모드(점검·메일) 상태 */
export interface AddonState {
  installed: boolean;
  version: string | null;
  at: string | null;
  error: string | null;
}

export interface MailItem {
  id: string;
  count: number;
}

export interface MailEntry {
  id: string;
  title: string;
  from: string;
  body: string;
  to: { all: boolean; names: string[] };
  items: MailItem[];
  sentAt: string | null;
  expiresAt: string | null;
  read: number;
  claimed: number;
  cancelled: boolean;
  /** 서버가 아직 가져가지 않았다 */
  waiting: boolean;
}

export interface MailView {
  addon: AddonState;
  mails: MailEntry[];
  failed: { id: string; reason: string; at: string | null }[];
  hasItems: boolean;
}

/** 이 서버에 있는 아이템 (게임과 설치된 모드) */
export interface GameItem {
  id: string;
  name: string;
  nameEn: string;
  source: string;
  maxCount: number;
}

export interface SendMail {
  from: string;
  title: string;
  body: string;
  to: { all: boolean; names: string[] };
  items: MailItem[];
  expiresDays: number | null;
}

export interface MaintenanceSettings {
  regular: RegularMaintenance[];
  allowOps: boolean;
  allowNames: string[];
  standIn: boolean;
}

export interface MaintenanceView extends MaintenanceSettings {
  windows: MaintenanceWindow[];
  standingIn: boolean;
  standInProblem: string | null;
  addon: AddonState;
}

/** 점검 하나를 넣거나(id 없음) 바꾼다. 시각은 유닉스 초 */
export interface PutMaintenance {
  id?: string;
  kind: MaintenanceKind;
  inSecs?: number;
  startsAt?: number;
  endsAt?: number | null;
  message: string;
}

/** 월드 주기 초기화 예약 (야생 서버) */
export interface WorldResetSettings {
  schedule: 'off' | 'weekly' | 'monthly';
  /** 0=월요일 … 6=일요일 */
  weekday: number;
  everyWeeks: number;
  /** 1~28 */
  dayOfMonth: number;
  atMinutes: number;
  utcOffsetMinutes: number;
  seed: 'random' | 'keep' | 'fixed';
  fixedSeed: string;
  /** 게임 안 예고 (분 전, 큰 것부터) */
  warnMinutes: number[];
  keepOldWorlds: number;
}

export interface WorldResetView extends WorldResetSettings {
  supported: boolean;
  nextRunAt: string | null;
  lastRunAt: string | null;
  lastResult: 'ok' | 'failed' | null;
  lastSeed: string | null;
  /** 초기화할 월드 폴더 */
  worlds: string[];
  /** 남아 있는 예전 월드 */
  oldWorlds: string[];
}

export interface BackupScheduleView extends BackupSchedule {
  nextRunAt: string | null;
  lastRunAt: string | null;
  lastResult: 'ok' | 'skipped' | 'failed' | null;
}

export interface BackupList {
  schedule: BackupScheduleView;
  backups: BackupEntry[];
  unreadable: string[];
  runningTask: string | null;
  canExcludeSoftware: boolean;
  canOpenFolder: boolean;
}

export type GameMode = 'survival' | 'creative' | 'adventure';
export type Difficulty = 'peaceful' | 'easy' | 'normal' | 'hard';

export interface BedrockDefaults {
  supported: boolean;
  platform: 'windows' | 'linux' | null;
  name: string;
  gamemode: GameMode;
  difficulty: Difficulty;
  maxPlayers: number;
  portV4: number | null;
  portV6: number | null;
  externalPortV4: number | null;
  externalPortV6: number | null;
  portBlock: PortBlock;
  blockForwarded: boolean;
  localBlock: PortBlock;
  levelName: string;
  allowList: boolean;
  eulaUrl: string;
  privacyUrl: string;
}

export interface CreateBedrockRequest {
  kind: 'bedrock';
  name: string;
  gamemode: GameMode;
  difficulty: Difficulty;
  maxPlayers: number;
  portV4?: number;
  portV6?: number;
  levelName?: string;
  allowList: boolean;
  external: boolean;
  access?: ExternalAccess;
  players?: string[];
  version?: string;
  acceptEula: boolean;
}

export interface JavaDefaults {
  supported: boolean;
  name: string;
  proxyName: string;
  memoryMb: number;
  proxyMemoryMb: number;
  minMemoryMb: number;
  maxMemoryMb: number;
  gamemode: GameMode;
  difficulty: Difficulty;
  maxPlayers: number;
  port: number | null;
  externalPort: number | null;
  portBlock: PortBlock;
  blockForwarded: boolean;
  localBlock: PortBlock;
  eulaUrl: string;
}

export interface JavaRelease {
  software: JavaSoftware;
  version: string;
  build: string | null;
  size: number | null;
  javaMajor: number;
}

/** 모드 서버의 로더 판 */
export interface LoaderVersion {
  version: string;
  /** 정식판 (베타가 아님) */
  stable: boolean;
  /** 기본으로 고를 판 */
  recommended: boolean;
}

export interface CreateJavaRequest {
  kind: 'java';
  software: JavaSoftware;
  name: string;
  version?: string;
  /** 모드 서버의 로더 판 (없으면 권하는 판) */
  loader?: string;
  /** Fabric 서버에 Fabric API를 함께 넣기 (기본 켬) */
  withFabricApi?: boolean;
  memoryMb: number;
  port?: number;
  external: boolean;
  gamemode: GameMode;
  difficulty: Difficulty;
  maxPlayers: number;
  whiteList: boolean;
  acceptEula: boolean;
}

export interface JavaPlayerEntry {
  name: string;
  uuid: string | null;
  online: boolean;
  whitelisted: boolean;
  opLevel: number | null;
  firstSeen: string | null;
  lastSeen: string | null;
  onlineSince: string | null;
  playSeconds: number;
  sessionCount: number;
}

export interface JavaPlayersView {
  players: JavaPlayerEntry[];
  online: number;
  whitelistEnabled: boolean;
  enforceWhitelist: boolean;
  running: boolean;
  proxy: boolean;
}

export type SettingGroup = 'general' | 'players' | 'world' | 'performance' | 'advanced' | 'network';
export type SettingKind = 'text' | 'bool' | 'integer' | 'choice';

export interface SettingEntry {
  key: string;
  value: string;
  group: SettingGroup;
  kind: SettingKind;
  min?: number;
  max?: number;
  options?: string[];
  protected: boolean;
}

export interface ServerProperties {
  revision: string;
  raw: string;
  settings: SettingEntry[];
  restartRequired: boolean;
}

export interface ConsolePage {
  lines: ConsoleLine[];
  lastSeq: number;
}

export interface HostAddress {
  ip: string;
  kind: 'loopback' | 'lan' | 'tailscale' | 'other' | 'virtual';
  interface: string;
}

export interface ConnectionInfo {
  portV4: number | null;
  portV6: number | null;
  addresses: HostAddress[];
}

export type UpnpState = 'notFound' | 'controlClosed' | 'available';
export type NatKind = 'direct' | 'doubleNat' | 'cgnat' | 'unknown';
export type ExternalRoute =
  | 'portBlockReady'
  | 'autoPort'
  | 'enableUpnp'
  | 'forwardPortBlock'
  | 'upstreamNat'
  | 'needsRelay'
  | 'offline';

export interface PortBlock {
  start: number;
  end: number;
}

export type ExternalAccess = 'allowlist' | 'anyone';

export interface NetworkSettings {
  portBlock: PortBlock;
  portCapacity: number;
  blockForwarded: boolean;
  localBlock: PortBlock;
}

export interface ExternalStatus {
  exposed: boolean;
  port: number | null;
  access: ExternalAccess;
  players: string[];
  blockForwarded: boolean;
  portBlock: PortBlock;
  /** 네트워크 안의 서버 (프록시를 거쳐 접속) */
  backend: boolean;
  /** 프록시에 Geyser가 있을 때 베드락 포트 (UDP) */
  bedrockPort: number | null;
}

export interface NetworkDiagnosis {
  checkedAt: string;
  lanIp: string | null;
  publicIp: string | null;
  routerWanIp: string | null;
  upnp: UpnpState;
  nat: NatKind;
  route: ExternalRoute;
  portBlock: PortBlock;
  portCapacity: number;
  portsFree: number;
}

export type EngineEvent =
  | { type: 'hello'; version: string }
  | { type: 'resync' }
  | { type: 'error'; message: string }
  | { type: 'status'; instanceId: string; status: InstanceStatus }
  | { type: 'console'; instanceId: string; line: ConsoleLine }
  | { type: 'players'; instanceId: string; online: number }
  | { type: 'instanceRemoved'; instanceId: string }
  | { type: 'recovery'; instanceId: string; recovery: RecoveryStatus | null }
  | { type: 'task'; task: TaskInfo }
  | { type: 'stats'; instanceId: string; stats: ProcessStats | null }
  | { type: 'host'; stats: HostStats }
  | { type: 'activity'; instanceId: string; event: EventItem }
  | { type: 'log'; instanceId: string; kind: LogKind; entry: LogEntry }
  | { type: 'world'; instanceId: string; snapshot: WorldSnapshot }
  | { type: 'appUpdate'; latest: string | null };

/** 설치된 자바 런타임 (설정 › 정보) */
export interface InstalledRuntime {
  major: number;
  version: string | null;
  bytes: number;
  usedBy: string[];
}

/** 엔진 자체 업데이트 (GitHub 릴리스) */
export interface ReleaseAsset {
  id: number;
  name: string;
  size: number;
}

export interface AppRelease {
  tag: string;
  version: string;
  name: string;
  notes: string;
  publishedAt: string;
  prerelease: boolean;
  pageUrl: string;
  assets: ReleaseAsset[];
}

export interface AppUpdate {
  current: string;
  repo: string | null;
  pageUrl: string | null;
  package: 'installer' | 'portable' | 'manual';
  canInstall: boolean;
  autoCheck: boolean;
  prerelease: boolean;
  tokenSet: boolean;
  buildToken: boolean;
  checkedAt: string | null;
  latest: AppRelease | null;
  error: string | null;
  taskId: string | null;
}

const id = (v: string) => encodeURIComponent(v);

export const api = {
  engine: () => request<EngineInfo>('/engine'),
  instances: () => request<InstanceSummary[]>('/instances'),
  instance: (i: string) => request<InstanceSummary>(`/instances/${id(i)}`),
  start: (i: string) => post<InstanceSummary>(`/instances/${id(i)}/start`),
  stop: (i: string) => post<InstanceSummary>(`/instances/${id(i)}/stop`),
  restart: (i: string) => post<InstanceSummary>(`/instances/${id(i)}/restart`),
  kill: (i: string) => post<InstanceSummary>(`/instances/${id(i)}/kill`),
  console: (i: string, after?: number, limit = 1000) =>
    request<ConsolePage>(
      `/instances/${id(i)}/console?limit=${limit}${after !== undefined ? `&after=${after}` : ''}`,
    ),
  command: (i: string, command: string) => post<void>(`/instances/${id(i)}/command`, { command }),
  connection: (i: string) => request<ConnectionInfo>(`/instances/${id(i)}/connection`),
  serverProperties: (i: string) => request<ServerProperties>(`/instances/${id(i)}/properties`),
  updateProperties: (i: string, body: { revision: string; values: Record<string, string> }) =>
    put<ServerProperties>(`/instances/${id(i)}/properties`, body),
  updatePropertiesRaw: (i: string, body: { revision: string; raw: string }) =>
    put<ServerProperties>(`/instances/${id(i)}/properties/raw`, body),
  tuningState: (i: string) => request<TuningState>(`/instances/${id(i)}/tuning`),
  applyTuning: (i: string, body: TuningAction) => post<TuningResult>(`/instances/${id(i)}/tuning`, body),
  runSettings: (i: string) => request<RunSettings>(`/instances/${id(i)}/run`),
  updateRunSettings: (i: string, body: RunSettings) => put<RunSettings>(`/instances/${id(i)}/run`, body),
  cancelRecovery: (i: string) => post<void>(`/instances/${id(i)}/recovery/cancel`),
  rename: (i: string, name: string) => put<RenamedInstance>(`/instances/${id(i)}/name`, { name }),
  deleteInstance: (i: string, body: { confirmName: string; keepWorld: boolean }) =>
    post<DeletedInstance>(`/instances/${id(i)}/delete`, body),
  openFolder: (i: string) => post<void>(`/instances/${id(i)}/open-folder`),
  backups: (i: string) => request<BackupList>(`/instances/${id(i)}/backups`),
  createBackup: (i: string, includeServerSoftware: boolean) =>
    post<TaskInfo>(`/instances/${id(i)}/backups`, { includeServerSoftware }),
  deleteBackup: (i: string, name: string) =>
    request<void>(`/instances/${id(i)}/backups/${id(name)}`, { method: 'DELETE' }),
  openBackupFolder: (i: string) => post<void>(`/instances/${id(i)}/backups/open-folder`),
  checkUpdate: (i: string) => request<UpdateCheck>(`/instances/${id(i)}/update`),
  updateInstance: (i: string, version?: string, loader?: string) =>
    post<TaskInfo>(`/instances/${id(i)}/update`, { ...(version ? { version } : {}), ...(loader ? { loader } : {}) }),
  googleStatus: () => request<GoogleStatus>('/cloud/google'),
  setGoogleClient: (clientId: string, clientSecret: string) =>
    put<GoogleStatus>('/cloud/google/client', { clientId, clientSecret }),
  startGoogleLogin: () => post<{ authUrl: string; status: GoogleStatus }>('/cloud/google/login'),
  finishGoogleLogin: (redirectUrl: string) => post<GoogleStatus>('/cloud/google/login/finish', { redirectUrl }),
  disconnectGoogle: () => request<GoogleStatus>('/cloud/google', { method: 'DELETE' }),
  cloudBackups: (i: string) => request<CloudBackup[]>(`/instances/${id(i)}/cloud/backups`),
  uploadBackup: (i: string, name: string) => post<TaskInfo>(`/instances/${id(i)}/backups/${id(name)}/upload`),
  downloadCloudBackup: (i: string, fileId: string, password?: string) =>
    post<TaskInfo>(`/instances/${id(i)}/cloud/backups/${id(fileId)}/download`, password ? { password } : {}),
  deleteCloudBackup: (i: string, fileId: string) =>
    request<void>(`/instances/${id(i)}/cloud/backups/${id(fileId)}`, { method: 'DELETE' }),
  backupEncryption: () => request<BackupEncryptionStatus>('/backup/encryption'),
  setBackupPassword: (password: string) => put<BackupEncryptionStatus>('/backup/encryption', { password }),
  verifyBackupPassword: (password: string) => post<{ ok: boolean }>('/backup/encryption/verify', { password }),
  clearBackupPassword: () => request<BackupEncryptionStatus>('/backup/encryption', { method: 'DELETE' }),
  databaseStatus: () => request<DatabaseStatus>('/database'),
  installDatabase: () => post<TaskInfo>('/database/install'),
  startDatabase: () => post<DatabaseStatus>('/database/start'),
  stopDatabase: () => post<DatabaseStatus>('/database/stop'),
  setDatabaseAutoStart: (enabled: boolean) => put<void>('/database/auto-start', { enabled }),
  databaseCredentials: (db?: string) => request<DbCredentials>(`/database/credentials${db ? `?db=${encodeURIComponent(db)}` : ''}`),
  resetDatabasePassword: (db: string) => post<void>(`/database/db/${encodeURIComponent(db)}/password`),
  dropDatabase: (db: string) => request<void>(`/database/db/${encodeURIComponent(db)}`, { method: 'DELETE' }),
  databaseTables: (db: string) => request<QueryResult>(`/database/db/${encodeURIComponent(db)}/tables`),
  databaseQuery: (db: string, sql: string) => post<QueryResult>(`/database/db/${encodeURIComponent(db)}/query`, { sql }),
  dumpDatabase: (db: string) => post<{ file: string }>(`/database/db/${encodeURIComponent(db)}/dump`),
  databaseDumps: (db: string) => request<[string, number][]>(`/database/db/${encodeURIComponent(db)}/dumps`),
  restoreDatabase: (db: string, file: string) => post<void>(`/database/db/${encodeURIComponent(db)}/restore`, { file }),
  createServerDatabase: (i: string) => post<DatabaseInfo>(`/instances/${id(i)}/database`),
  databaseLinks: (i: string) => request<DatabaseLinks>(`/instances/${id(i)}/database/links`),
  setDatabaseLink: (i: string, plugin: string, enabled: boolean) =>
    put<DatabaseLinks>(`/instances/${id(i)}/database/links`, { plugin, enabled }),
  searchPlugins: (i: string, q: string, source: PluginSource = 'modrinth') =>
    request<{ hits: PluginHit[]; total: number }>(`/instances/${id(i)}/plugin-store/search?q=${encodeURIComponent(q)}&source=${source}`),
  pluginVersions: (i: string, project: string, source: PluginSource = 'modrinth') =>
    request<PluginVersion[]>(`/instances/${id(i)}/plugin-store/projects/${encodeURIComponent(project)}/versions?source=${source}`),
  installPlugin: (i: string, versionId: string, source: PluginSource = 'modrinth') =>
    post<{ file: string; afterRestart: boolean }>(`/instances/${id(i)}/plugin-store/install`, { versionId, source }),
  serverFiles: (i: string) => request<ServerFileEntry[]>(`/instances/${id(i)}/files`),
  serverFile: (i: string, path: string) => request<ServerFile>(`/instances/${id(i)}/files/content?path=${encodeURIComponent(path)}`),
  saveServerFile: (i: string, body: { path: string; text: string; revision: string; force?: boolean; alsoTo?: string[] }) =>
    put<ServerFile>(`/instances/${id(i)}/files/content`, body),
  checkServerFile: (i: string, path: string, text: string) =>
    post<SyntaxProblem | null>(`/instances/${id(i)}/files/check`, { path, text }),
  createServerFile: (i: string, path: string) => post<ServerFile>(`/instances/${id(i)}/files/new`, { path }),
  serverFileSiblings: (i: string, path: string) =>
    request<FileSibling[]>(`/instances/${id(i)}/files/siblings?path=${encodeURIComponent(path)}`),
  serverFileHistory: (i: string, path: string) =>
    request<FileVersion[]>(`/instances/${id(i)}/files/history?path=${encodeURIComponent(path)}`),
  serverFileVersion: (i: string, path: string, version: string) =>
    request<{ version: string; text: string }>(
      `/instances/${id(i)}/files/history/content?path=${encodeURIComponent(path)}&version=${encodeURIComponent(version)}`,
    ),
  mail: (i: string) => request<MailView>(`/instances/${id(i)}/mail`),
  mailItems: (i: string) => request<GameItem[]>(`/instances/${id(i)}/mail/items`),
  sendMail: (i: string, body: SendMail) => post<MailView>(`/instances/${id(i)}/mail`, body),
  cancelMail: (i: string, mail: string) =>
    request<MailView>(`/instances/${id(i)}/mail/sent/${encodeURIComponent(mail)}`, { method: 'DELETE' }),
  maintenance: (i: string) => request<MaintenanceView>(`/instances/${id(i)}/maintenance`),
  updateMaintenance: (i: string, body: MaintenanceSettings) => put<MaintenanceView>(`/instances/${id(i)}/maintenance`, body),
  putMaintenance: (i: string, body: PutMaintenance) => post<MaintenanceView>(`/instances/${id(i)}/maintenance/windows`, body),
  closeMaintenance: (i: string, window: string) =>
    request<MaintenanceView>(`/instances/${id(i)}/maintenance/windows/${encodeURIComponent(window)}`, { method: 'DELETE' }),
  restartSchedule: (i: string) => request<RestartScheduleView>(`/instances/${id(i)}/restart-schedule`),
  updateRestartSchedule: (i: string, body: RestartSchedule) => put<RestartScheduleView>(`/instances/${id(i)}/restart-schedule`, body),
  worldReset: (i: string) => request<WorldResetView>(`/instances/${id(i)}/world-reset`),
  updateWorldReset: (i: string, body: WorldResetSettings) => put<WorldResetView>(`/instances/${id(i)}/world-reset`, body),
  runWorldReset: (i: string, warn: boolean) => post<TaskInfo>(`/instances/${id(i)}/world-reset/run`, { warn }),
  updateBackupSchedule: (i: string, body: BackupSchedule) =>
    put<BackupScheduleView>(`/instances/${id(i)}/backups/schedule`, body),
  restoreBackup: (
    i: string,
    name: string,
    body: { target: 'newServer' | 'overwrite'; name?: string; acceptEula: boolean; restoreDatabase?: boolean },
  ) => post<TaskInfo>(`/instances/${id(i)}/backups/${id(name)}/restore`, body),
  players: (i: string) => request<PlayersView>(`/instances/${id(i)}/players`),
  setAllowlisted: (i: string, body: { name: string; allowed: boolean }) =>
    put<PlayersView>(`/instances/${id(i)}/players/allowlist`, body),
  setPlayerPermission: (i: string, body: { xuid: string; level: PermissionLevel }) =>
    put<PlayersView>(`/instances/${id(i)}/players/permission`, body),
  playerSessions: (i: string, who: { xuid: string | null; name: string | null }) => {
    const query = new URLSearchParams();
    if (who.xuid) query.set('xuid', who.xuid);
    if (who.name) query.set('name', who.name);
    return request<PlayerSession[]>(`/instances/${id(i)}/players/sessions?${query}`);
  },
  applyPlayerAction: (i: string, body: PlayerActionRequest) =>
    post<{ confirmed: boolean }>(`/instances/${id(i)}/players/action`, body),
  collector: (i: string) => request<CollectorStatus>(`/instances/${id(i)}/collector`),
  events: (i: string, q: EventQuery = {}) => {
    const query = new URLSearchParams();
    if (q.before) query.set('before', String(q.before));
    if (q.since) query.set('since', String(q.since));
    if (q.limit) query.set('limit', String(q.limit));
    if (q.categories?.length) query.set('categories', q.categories.join(','));
    if (q.player) query.set('player', q.player);
    return request<EventPage>(`/instances/${id(i)}/events?${query}`);
  },
  eventSettings: (i: string) => request<EventSettingsView>(`/instances/${id(i)}/events/settings`),
  logs: (i: string, q: LogQuery) => {
    const query = new URLSearchParams();
    for (const [key, value] of Object.entries(q)) {
      if (value !== undefined && value !== null && value !== '') query.set(key, String(value));
    }
    return request<LogPage>(`/instances/${id(i)}/logs?${query}`);
  },
  world: (i: string) => request<WorldView>(`/instances/${id(i)}/world`),
  countChunks: (i: string) => post<WorldView>(`/instances/${id(i)}/world/chunks`),
  /** 한 번만 쓰는 내려받기 주소를 받는다 (관리자 권한) */
  exportLogs: (i: string, body: LogQuery & { format: ExportFormat; offsetMinutes: number }) =>
    post<{ url: string; fileName: string }>(`/instances/${id(i)}/logs/export`, body),
  discordWebhooks: (i: string) => request<DiscordWebhookView[]>(`/instances/${id(i)}/discord`),
  addDiscordWebhook: (i: string, body: { name: string; url: string; categories: string[] }) =>
    post<DiscordWebhookView[]>(`/instances/${id(i)}/discord`, body),
  updateDiscordWebhook: (
    i: string,
    w: string,
    body: { name?: string; url?: string; categories?: string[]; enabled?: boolean },
  ) => put<DiscordWebhookView[]>(`/instances/${id(i)}/discord/${id(w)}`, body),
  removeDiscordWebhook: (i: string, w: string) =>
    request<DiscordWebhookView[]>(`/instances/${id(i)}/discord/${id(w)}`, { method: 'DELETE' }),
  testDiscordWebhook: (i: string, w: string) =>
    post<{ ok: boolean; message: string | null }>(`/instances/${id(i)}/discord/${id(w)}/test`),
  updateEventSettings: (i: string, body: { record: string[]; show: string[] }) =>
    put<EventSettingsView>(`/instances/${id(i)}/events/settings`, body),
  updateCollector: (i: string, body: { enabled: boolean; categories?: string[]; acceptRisk?: boolean }) =>
    put<CollectorStatus>(`/instances/${id(i)}/collector`, body),
  banPlayer: (i: string, body: BanRequest) => post<PlayersView>(`/instances/${id(i)}/players/ban`, body),
  unbanPlayer: (i: string, body: { name: string | null; xuid: string | null }) =>
    post<PlayersView>(`/instances/${id(i)}/players/unban`, body),
  skinImage: async (i: string, xuid: string) =>
    (await send(`/instances/${id(i)}/players/skin?xuid=${encodeURIComponent(xuid)}`)).blob(),
  uploadSkin: (i: string, xuid: string, model: SkinModel, file: File) =>
    request<PlayerSkin>(`/instances/${id(i)}/players/skin?xuid=${encodeURIComponent(xuid)}&model=${model}`, {
      method: 'PUT',
      headers: { 'Content-Type': 'image/png' },
      body: file,
    }),
  setSkinModel: (i: string, xuid: string, model: SkinModel) =>
    put<PlayerSkin>(`/instances/${id(i)}/players/skin/model`, { xuid, model }),
  removeSkin: (i: string, xuid: string) =>
    request<void>(`/instances/${id(i)}/players/skin?xuid=${encodeURIComponent(xuid)}`, { method: 'DELETE' }),
  syncSkins: (i: string) => post<{ started: boolean }>(`/instances/${id(i)}/players/skins/sync`),
  skinSettings: () => request<SkinSettings>('/skins/settings'),
  updateSkinSettings: (body: SkinSettings) => put<SkinSettings>('/skins/settings', body),
  diagnoseNetwork: () => post<NetworkDiagnosis>('/network/diagnose'),
  uiPreferences: () => request<UiPreferences>('/ui/preferences'),
  appUpdate: () => request<AppUpdate>('/app/update'),
  javaRuntimes: () => request<InstalledRuntime[]>('/runtimes/java'),
  removeJavaRuntime: (major: number) => request<InstalledRuntime[]>(`/runtimes/java/${major}`, { method: 'DELETE' }),
  checkAppUpdate: () => post<AppUpdate>('/app/update/check'),
  setAppUpdate: (body: { autoCheck?: boolean; prerelease?: boolean; token?: string }) => put<AppUpdate>('/app/update', body),
  installAppUpdate: () => post<AppUpdate>('/app/update/install'),
  openDataFolder: () => post<void>('/engine/open-folder'),
  updateUiPreferences: (p: Partial<UiPreferences>) => put<UiPreferences>('/ui/preferences', p),
  networkSettings: () => request<NetworkSettings>('/network/settings'),
  updateNetworkSettings: (body: { portBlockStart: number; portBlockEnd: number; blockForwarded: boolean }) =>
    put<NetworkSettings>('/network/settings', body),
  externalStatus: (i: string) => request<ExternalStatus>(`/instances/${id(i)}/external`),
  configureExternal: (i: string, body: { enabled: boolean; access?: ExternalAccess; players?: string[] }) =>
    put<ExternalStatus>(`/instances/${id(i)}/external`, body),
  bedrockDefaults: () => request<BedrockDefaults>('/provision/bedrock/defaults'),
  networks: () => request<NetworkView[]>('/networks'),
  createNetwork: (req: CreateNetworkRequest) => post<TaskInfo>('/networks', req),
  inspectDistribution: (url: string) => post<DistServer[]>('/distribution/inspect', { url }),
  setPublisher: (i: string, link: { distribution: string; server: string; target?: string; channel?: string } | null) =>
    put<void>(`/instances/${id(i)}/publisher`, link),
  privateFiles: () => request<{ repo: string | null }>('/distribution/private'),
  setPrivateFiles: (repo: string, token = '') => put<{ repo: string | null }>('/distribution/private', { repo, token }),
  checkPublisher: (i: string) => request<ManifestCheck>(`/instances/${id(i)}/publisher/check`),
  applyPublisher: (i: string, allowHosts: string[]) => post<TaskInfo>(`/instances/${id(i)}/publisher/apply`, { allowHosts }),
  configsState: (i: string) => request<{ repo: string | null; sentAt: string | null }>(`/instances/${id(i)}/publisher/configs`),
  previewConfigs: (i: string) => request<ConfigsPreview>(`/instances/${id(i)}/publisher/configs/preview`),
  sendConfigs: (i: string) => post<SentConfigs>(`/instances/${id(i)}/publisher/configs`),
  startNetwork: (n: string) => post<NetworkView>(`/networks/${id(n)}/start`),
  stopNetwork: (n: string) => post<NetworkView>(`/networks/${id(n)}/stop`),
  javaRuntime: (i: string) => request<JavaRuntimeStatus>(`/instances/${id(i)}/java/runtime`),
  updateJavaRuntime: (i: string, memoryMb: number) =>
    put<JavaRuntimeStatus>(`/instances/${id(i)}/java/runtime`, { memoryMb }),
  installJavaRuntime: (i: string) => post<TaskInfo>(`/instances/${id(i)}/java/runtime/install`),
  javaPlayers: (i: string) => request<JavaPlayersView>(`/instances/${id(i)}/java/players`),
  setJavaWhitelisted: (i: string, name: string, allowed: boolean) =>
    put<JavaPlayersView>(`/instances/${id(i)}/java/whitelist`, { name, allowed }),
  setJavaWhitelistEnabled: (i: string, enabled: boolean) =>
    put<JavaPlayersView>(`/instances/${id(i)}/java/whitelist/enabled`, { enabled }),
  remoteAccess: () => request<RemoteAccess>('/remote'),
  updateRemoteAccess: (body: { enabled?: boolean; port?: number; internet?: boolean; password?: string }) =>
    put<RemoteAccess>('/remote', body),
  endRemoteSession: (session: string) => request<RemoteAccess>(`/remote/sessions/${id(session)}`, { method: 'DELETE' }),
  endRemoteSessions: () => request<RemoteAccess>('/remote/sessions', { method: 'DELETE' }),
  datapacks: (i: string) => request<DatapacksView>(`/instances/${id(i)}/java/datapacks`),
  setDatapack: (i: string, pack: string, enabled: boolean) =>
    put<DatapacksView>(`/instances/${id(i)}/java/datapacks`, { pack, enabled }),
  javaPlugins: (i: string) => request<PluginsView>(`/instances/${id(i)}/java/plugins`),
  setPluginEnabled: (i: string, file: string, enabled: boolean) =>
    put<PluginsView>(`/instances/${id(i)}/java/plugins/${encodeURIComponent(file)}`, { enabled }),
  removePlugin: (i: string, file: string) =>
    post<PluginsView>(`/instances/${id(i)}/java/plugins/${encodeURIComponent(file)}/remove`),
  setJavaOp: (i: string, name: string, op: boolean) =>
    put<JavaPlayersView>(`/instances/${id(i)}/java/op`, { name, op }),
  javaDefaults: () => request<JavaDefaults>('/provision/java/defaults'),
  javaVersions: (software: JavaSoftware) => request<string[]>(`/provision/java/versions?software=${software}`),
  javaLatest: (software: JavaSoftware) => request<JavaRelease>(`/provision/java/latest?software=${software}`),
  javaLoaders: (software: ModLoader, version: string) =>
    request<LoaderVersion[]>(`/provision/java/loaders?software=${software}&version=${encodeURIComponent(version)}`),
  create: (req: CreateBedrockRequest | CreateJavaRequest) => post<TaskInfo>('/instances', req),
  task: (taskId: string) => request<TaskInfo>(`/tasks/${id(taskId)}`),
};

/**
 * 직접 받은 BDS zip 올리기 (자동 다운로드 대체 경로). 업로드 진행률을 받으려고 XHR을 쓴다.
 * 성공하면 등록된 버전을 돌려준다.
 */
export function uploadBedrockArchive(
  file: File,
  onProgress: (sent: number, total: number) => void,
): Promise<{ version: string }> {
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    xhr.open('POST', `/api/v1/provision/bedrock/archive?fileName=${encodeURIComponent(file.name)}`);
    if (token) xhr.setRequestHeader('Authorization', `Bearer ${token}`);
    xhr.setRequestHeader('Content-Type', 'application/zip');
    xhr.upload.onprogress = (e) => onProgress(e.loaded, e.total);
    xhr.onload = () => {
      let body: { version?: string; error?: string; message?: string } = {};
      try {
        body = JSON.parse(xhr.responseText);
      } catch {
        /* 본문 없음 */
      }
      if (xhr.status >= 200 && xhr.status < 300 && body.version) {
        resolve({ version: body.version });
      } else {
        reject(new ApiError(xhr.status, body.error ?? null, body.message ?? `${xhr.status}`));
      }
    };
    xhr.onerror = () => reject(new ApiError(0, null, '업로드 중 연결이 끊겼어요.'));
    xhr.send(file);
  });
}

// ---- 실시간 이벤트 ----

export interface Subscription {
  console?: string[];
  stats?: string[];
  /** 이벤트 메뉴 실시간 항목 */
  events?: string[];
  /** 로그 메뉴 실시간 기록 */
  logs?: string[];
  /** 월드 화면 위치 */
  world?: string[];
  host?: boolean;
}

export interface EventConnection {
  /** 구독 전체를 교체한다 (재연결 시 자동으로 다시 보냄) */
  subscribe(sub: Subscription): void;
  close(): void;
}

/**
 * `/api/v1/events` WebSocket 연결. 끊기면 점점 늦춰 가며(최대 10초) 다시 연결한다.
 * 토큰은 URL이 아니라 WebSocket 하위 프로토콜(`auth.<토큰>`)로 보낸다.
 */
export function connectEvents(
  onEvents: (events: EngineEvent[]) => void,
  onConnection?: (connected: boolean) => void,
): EventConnection {
  let ws: WebSocket | null = null;
  let current: Subscription = {};
  let closed = false;
  let retry = 0;
  let timer: ReturnType<typeof setTimeout> | null = null;

  const send = () => {
    if (ws?.readyState === WebSocket.OPEN) {
      ws.send(JSON.stringify({ type: 'subscribe', ...current }));
    }
  };

  const open = () => {
    if (closed || !token) return;
    const scheme = location.protocol === 'https:' ? 'wss' : 'ws';
    ws = new WebSocket(`${scheme}://${location.host}/api/v1/events`, ['dse.v1', `auth.${token}`]);
    ws.onopen = () => {
      retry = 0;
      onConnection?.(true);
      send();
    };
    ws.onmessage = (e) => {
      try {
        onEvents(JSON.parse(e.data) as EngineEvent[]);
      } catch {
        /* 무시 */
      }
    };
    ws.onclose = () => {
      onConnection?.(false);
      if (closed) return;
      // 내보낸 기기면 여기서 401을 받아 로그인 화면으로 간다
      if (session) void request('/engine').catch(() => undefined);
      const delay = Math.min(10_000, 500 * 2 ** retry++);
      timer = setTimeout(open, delay);
    };
  };

  open();
  return {
    subscribe(sub) {
      current = sub;
      send();
    },
    close() {
      closed = true;
      if (timer) clearTimeout(timer);
      ws?.close();
    },
  };
}

// ---- 표시 도우미 ----

export function formatBytes(bytes: number): string {
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(0)} KB`;
  if (bytes < 10 * 1024 ** 2) return `${(bytes / 1024 ** 2).toFixed(1)} MB`;
  if (bytes < 1024 ** 3) return `${(bytes / 1024 ** 2).toFixed(0)} MB`;
  return `${(bytes / 1024 ** 3).toFixed(1)} GB`;
}

export function formatUptime(since: string | null, now: number): string {
  if (!since) return '-';
  const secs = Math.max(0, Math.floor((now - Date.parse(since)) / 1000));
  const h = Math.floor(secs / 3600);
  const m = Math.floor((secs % 3600) / 60);
  const s = secs % 60;
  return h > 0 ? `${h}시간 ${m}분` : m > 0 ? `${m}분 ${s}초` : `${s}초`;
}

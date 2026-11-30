// 서버 출력 한 줄을 읽기 좋게 나누고 분류한다.
// 엔진의 `crates/dse-core/src/runtime/logline.rs`와 같은 규칙이다. 한쪽을 바꾸면 다른 쪽도 바꾼다.
// 서버 출력은 게임에서 온 값이라 글자로만 보여 주고, 분류는 보기 편의용이다.

export type ServerTopic = 'chat' | 'connection' | 'death' | 'command' | 'advancement' | 'server' | 'problem' | 'other';

export interface ServerLine {
  level?: string;
  source?: string;
  message: string;
  topic: ServerTopic;
  player?: string;
}

const isClock = (t: string) => /^\d\d:\d\d:\d\d$/.test(t);
const isLevel = (l: string) => /^[A-Z]{1,8}$/.test(l);
const isName = (n: string) => n.length >= 1 && [...n].length <= 32 && /^[\p{L}\p{N}_.\-*+]+$/u.test(n);

/** `[시각 단계]: 본문`, `[시각] [스레드/단계]: 본문`, `[날짜 시각:ms 단계] 본문` */
export function splitLine(line: string): { level?: string; body: string } {
  if (!line.startsWith('[')) return { body: line };
  const rest = line.slice(1);
  let i = rest.indexOf(']: ');
  if (i >= 0) {
    const head = rest.slice(0, i);
    const sp = head.indexOf(' ');
    if (sp >= 0 && isClock(head.slice(0, sp)) && isLevel(head.slice(sp + 1))) return { level: head.slice(sp + 1), body: rest.slice(i + 3) };
  }
  i = rest.indexOf('] [');
  if (i >= 0 && isClock(rest.slice(0, i))) {
    const tail = rest.slice(i + 3);
    const j = tail.indexOf(']: ');
    if (j >= 0) {
      const threadLevel = tail.slice(0, j);
      const level = threadLevel.slice(threadLevel.lastIndexOf('/') + 1);
      if (threadLevel.includes('/') && isLevel(level)) return { level, body: tail.slice(j + 3) };
    }
  }
  i = rest.indexOf('] ');
  if (i >= 0) {
    const head = rest.slice(0, i);
    const sp = head.lastIndexOf(' ');
    const stamp = head.slice(0, sp);
    const level = head.slice(sp + 1);
    if (sp > 0 && stamp.length === 23 && /^[\d\-: ]+$/.test(stamp) && isLevel(level)) return { level, body: rest.slice(i + 2) };
  }
  return { body: line };
}

function sourceOf(message: string): { source?: string; message: string } {
  const m = /^\[([A-Za-z0-9_.-]{1,32})\] /.exec(message);
  if (m && m[1] !== 'Server') return { source: m[1], message: message.slice(m[0].length) };
  return { message };
}

const DEATHS = [
  'was slain by', 'was shot by', 'was killed', 'was blown up', 'blew up', 'was fireballed', 'was pummeled', 'was impaled',
  'was stung', 'was squashed', 'was squished', 'was skewered', 'was poked to death', 'was pricked to death',
  'was struck by lightning', 'was frozen to death', 'froze to death', 'was obliterated', 'was roasted', 'was burned',
  'was burnt', 'burned to death', 'went up in flames', 'went off with a bang', 'walked into fire', 'walked into danger zone',
  'walked into a cactus', 'tried to swim in lava', 'discovered the floor was lava', 'drowned', 'suffocated',
  'was suffocated', 'starved to death', 'fell ', 'hit the ground too hard', 'experienced kinetic energy',
  "didn't want to live", 'withered away', 'died', 'was doomed to fall', 'left the confines of this world',
  'was knocked into the void', 'was sniped', 'was speared', 'was electrocuted',
];

const STARTS = [
  'Done (', 'Starting minecraft server', 'Starting Minecraft server', 'Stopping server', 'Stopping the server',
  'Server started.', 'Server stop requested.', 'Quit correctly', 'Starting Server', 'Loading Paper', 'Loading Velocity',
];

function classify(message: string): { topic: ServerTopic; player?: string } {
  const chat = message.startsWith('[Not Secure] ') ? message.slice(13) : message;
  if (chat.startsWith('<')) {
    const end = chat.indexOf('> ');
    if (end > 0 && isName(chat.slice(1, end))) return { topic: 'chat', player: chat.slice(1, end) };
  }
  if (chat.startsWith('[Server] ')) return { topic: 'chat' };
  for (const prefix of ['Player connected: ', 'Player disconnected: ', 'Player Spawned: ']) {
    if (message.startsWith(prefix)) {
      const rest = message.slice(prefix.length);
      let end = rest.indexOf(', xuid');
      if (end < 0) end = rest.indexOf(' xuid');
      const who = end >= 0 ? rest.slice(0, end).trim() : '';
      return { topic: 'connection', player: who && [...who].length <= 32 ? who : undefined };
    }
  }
  if (message.startsWith('[connected player] ')) {
    const rest = message.slice(19);
    const end = rest.indexOf(' (');
    if (end >= 0) return { topic: 'connection', player: isName(rest.slice(0, end)) ? rest.slice(0, end) : undefined };
  }
  if (message.startsWith('[') && message.endsWith(']')) {
    const colon = message.indexOf(': ');
    if (colon > 1 && isName(message.slice(1, colon))) return { topic: 'command', player: message.slice(1, colon) };
  }
  const sp = message.indexOf(' ');
  if (sp < 0) return { topic: 'other' };
  const head = message.slice(0, sp);
  const rest = message.slice(sp + 1);
  if (rest.startsWith('logged in with entity id')) {
    const at = head.indexOf('[/');
    if (at >= 0) return { topic: 'connection', player: isName(head.slice(0, at)) ? head.slice(0, at) : undefined };
  }
  const starts = STARTS.some((s) => message.startsWith(s));
  if (!isName(head)) return { topic: starts ? 'server' : 'other' };
  if (rest === 'joined the game' || rest === 'left the game' || rest.startsWith('lost connection:')) return { topic: 'connection', player: head };
  if (rest.startsWith('(formerly known as ') && rest.endsWith(' joined the game')) return { topic: 'connection', player: head };
  if (rest.startsWith('issued server command: ')) return { topic: 'command', player: head };
  if (['has made the advancement [', 'has completed the challenge [', 'has reached the goal ['].some((p) => rest.startsWith(p))) {
    return { topic: 'advancement', player: head };
  }
  if (DEATHS.some((d) => rest.startsWith(d))) return { topic: 'death', player: head };
  return { topic: starts ? 'server' : 'other' };
}

/** 저장된 서버 로그 한 줄 (`stream`: stdout·stderr·engine·command·dropped) */
export function readServerLine(stream: string, text: string): ServerLine {
  const { level, body } = splitLine(text);
  const { source, message } = sourceOf(body);
  if (stream === 'engine') return { level, source, message, topic: 'server' };
  if (stream === 'command') return { level, source, message, topic: 'command' };
  if (stream === 'dropped') return { level, source, message, topic: 'problem' };
  const { topic, player } = classify(message);
  const problem = stream === 'stderr' || (level !== undefined && !['INFO', 'DEBUG', 'TRACE'].includes(level));
  return { level, source, message, topic: problem ? 'problem' : topic, player };
}

/**
 * 알려진 무해한 경고. 서버 동작과 상관없어 화면에서 접거나 흐리게 보여 준다.
 * - oshi(시스템 정보 라이브러리)가 Windows 성능 카운터를 못 읽을 때: 일부 Windows에서 늘 나고 서버에는 영향이 없다.
 */
export function isHarmlessWarning(text: string): boolean {
  const { level, body } = splitLine(text);
  if (level !== 'WARN' && level !== 'ERROR') return false;
  return /^\[oshi\.[\w.]+\] /.test(body) && /counter|Perflib|registry/i.test(body);
}

/** 앞 줄에 이어지는 예외 내용(스택 추적)인지. 시각이 붙은 새 줄은 아니다. */
export function isStackLine(text: string): boolean {
  if (text.startsWith('[')) return false;
  return (
    text.startsWith('\t') ||
    /^\s+at /.test(text) ||
    text.startsWith('Caused by: ') ||
    /^\s*\.\.\. \d+ more/.test(text) ||
    /^[a-z][\w$]*(\.[\w$]+)+(Exception|Error)(:|$)/.test(text)
  );
}

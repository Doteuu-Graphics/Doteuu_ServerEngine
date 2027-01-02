// 릴리스 노트(CHANGELOG의 마크다운)를 글자 조각으로 나눈다.
// 우리가 쓰는 형식(제목·목록·굵게·코드·https 링크)만 읽고, 나머지는 쓴 그대로 둔다. HTML은 만들지 않는다.

export interface Piece {
  text: string;
  kind: 'text' | 'bold' | 'code' | 'link';
  href?: string;
}

export type NoteBlock =
  | { kind: 'heading' | 'paragraph'; pieces: Piece[] }
  | { kind: 'list'; ordered: boolean; items: Piece[][] };

const INLINE = /\*\*(.+?)\*\*|`([^`]+)`|\[([^\]]+)\]\((https:\/\/[^\s)]+)\)|(https:\/\/[^\s<>)]+)/g;

function pieces(text: string): Piece[] {
  const out: Piece[] = [];
  let at = 0;
  for (const m of text.matchAll(INLINE)) {
    if (m.index > at) out.push({ kind: 'text', text: text.slice(at, m.index) });
    if (m[1] !== undefined) out.push({ kind: 'bold', text: m[1].replaceAll('`', '') });
    else if (m[2] !== undefined) out.push({ kind: 'code', text: m[2] });
    else if (m[3] !== undefined) out.push({ kind: 'link', text: m[3], href: m[4] });
    else out.push({ kind: 'link', text: m[5], href: m[5] });
    at = m.index + m[0].length;
  }
  if (at < text.length) out.push({ kind: 'text', text: text.slice(at) });
  return out;
}

/** version: 창에 이미 보이는 판 번호. 그 번호만 되풀이하는 첫 제목은 뺀다 */
export function releaseNotes(text: string, version: string): NoteBlock[] {
  // 먼저 줄을 묶고(이어지는 줄은 앞줄에 붙임), 다 모은 뒤 글자 조각으로 나눈다
  const raw: { kind: 'heading' | 'paragraph' | 'list'; ordered: boolean; lines: string[] }[] = [];
  let open = false;
  for (const line of text.split(/\r?\n/)) {
    const t = line.trim();
    if (!t) {
      open = false;
      continue;
    }
    const heading = /^#{1,6}\s+(.+?)\s*#*$/.exec(t);
    if (heading) {
      raw.push({ kind: 'heading', ordered: false, lines: [heading[1]] });
      open = false;
      continue;
    }
    const last = raw.at(-1);
    const item = /^(?:[-*+]|(\d+)[.)])\s+(.+)$/.exec(t);
    if (item) {
      const ordered = item[1] !== undefined;
      if (last?.kind === 'list' && last.ordered === ordered) last.lines.push(item[2]);
      else raw.push({ kind: 'list', ordered, lines: [item[2]] });
      open = true;
    } else if (open && last) last.lines[last.lines.length - 1] += ` ${t}`;
    else {
      raw.push({ kind: 'paragraph', ordered: false, lines: [t] });
      open = true;
    }
  }
  if (raw[0]?.kind === 'heading' && raw[0].lines[0].replace(/^v/, '') === version) raw.shift();
  return raw.map((b) =>
    b.kind === 'list'
      ? { kind: 'list', ordered: b.ordered, items: b.lines.map(pieces) }
      : { kind: b.kind, pieces: pieces(b.lines[0]) },
  );
}

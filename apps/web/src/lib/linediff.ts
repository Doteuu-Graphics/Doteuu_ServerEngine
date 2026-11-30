// 줄 단위 비교 (설정 파일의 예전 내용과 지금 내용)

export type DiffRow =
  | { kind: 'same' | 'add' | 'del'; text: string; oldNo?: number; newNo?: number }
  | { kind: 'gap'; count: number };

/** 비교표가 이보다 크면 바뀐 부분을 통째로 지움+더함으로 본다 */
const MAX_CELLS = 1_000_000;

export function diffLines(before: string, after: string): DiffRow[] {
  const a = before.replace(/\r\n/g, '\n').split('\n');
  const b = after.replace(/\r\n/g, '\n').split('\n');
  let pre = 0;
  while (pre < a.length && pre < b.length && a[pre] === b[pre]) pre++;
  let suf = 0;
  while (suf < a.length - pre && suf < b.length - pre && a[a.length - 1 - suf] === b[b.length - 1 - suf]) suf++;
  const am = a.slice(pre, a.length - suf);
  const bm = b.slice(pre, b.length - suf);
  const rows: DiffRow[] = [];
  for (let i = 0; i < pre; i++) rows.push({ kind: 'same', text: a[i], oldNo: i + 1, newNo: i + 1 });
  const n = am.length;
  const m = bm.length;
  if (n * m > MAX_CELLS) {
    am.forEach((t, i) => rows.push({ kind: 'del', text: t, oldNo: pre + i + 1 }));
    bm.forEach((t, j) => rows.push({ kind: 'add', text: t, newNo: pre + j + 1 }));
  } else {
    const w = m + 1;
    const t = new Uint32Array((n + 1) * w);
    for (let i = n - 1; i >= 0; i--)
      for (let j = m - 1; j >= 0; j--)
        t[i * w + j] = am[i] === bm[j] ? t[(i + 1) * w + j + 1] + 1 : Math.max(t[(i + 1) * w + j], t[i * w + j + 1]);
    let i = 0;
    let j = 0;
    while (i < n || j < m) {
      if (i < n && j < m && am[i] === bm[j]) {
        rows.push({ kind: 'same', text: am[i], oldNo: pre + i + 1, newNo: pre + j + 1 });
        i++;
        j++;
      } else if (j < m && (i === n || t[i * w + j + 1] >= t[(i + 1) * w + j])) {
        rows.push({ kind: 'add', text: bm[j], newNo: pre + j + 1 });
        j++;
      } else {
        rows.push({ kind: 'del', text: am[i], oldNo: pre + i + 1 });
        i++;
      }
    }
  }
  for (let k = 0; k < suf; k++) {
    const oi = a.length - suf + k;
    const ni = b.length - suf + k;
    rows.push({ kind: 'same', text: a[oi], oldNo: oi + 1, newNo: ni + 1 });
  }
  return rows;
}

/** 바뀐 줄 앞뒤 `context`줄만 남기고 나머지 같은 줄은 "N줄 같음"으로 접는다 */
export function foldSame(rows: DiffRow[], context = 2): DiffRow[] {
  const keep = rows.map(() => false);
  rows.forEach((r, i) => {
    if (r.kind === 'add' || r.kind === 'del')
      for (let k = Math.max(0, i - context); k <= Math.min(rows.length - 1, i + context); k++) keep[k] = true;
  });
  const out: DiffRow[] = [];
  let skipped = 0;
  rows.forEach((r, i) => {
    if (keep[i]) {
      if (skipped) out.push({ kind: 'gap', count: skipped });
      skipped = 0;
      out.push(r);
    } else skipped++;
  });
  if (skipped) out.push({ kind: 'gap', count: skipped });
  return out;
}

export function changedCount(rows: DiffRow[]): number {
  return rows.filter((r) => r.kind === 'add' || r.kind === 'del').length;
}

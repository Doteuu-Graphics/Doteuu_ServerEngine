// 성능 그래프 도우미. 값은 화면을 보는 동안 받은 것만 브라우저에 보관하고 엔진에는 이력을 쌓지 않는다.

export interface PerfSample {
  t: number;
  cpu: number;
  mem: number;
  /** 이 점 앞에서 선을 끊는다 (서버 재시작 등) */
  brk: boolean;
}

export const PERF_RANGES = [
  { ms: 60_000, label: '1분' },
  { ms: 5 * 60_000, label: '5분' },
  { ms: 15 * 60_000, label: '15분' },
] as const;

/** 보관 기간 (가장 긴 보기와 같다) */
export const PERF_KEEP_MS = 15 * 60_000;
/** 샘플 간격(2초)의 세 배 넘게 비면 화면을 떠났던 구간으로 보고 선을 끊는다 */
const PERF_GAP_MS = 6_500;

/** 끊긴 구간별로 나눈다 */
export function perfSegments(samples: PerfSample[]): PerfSample[][] {
  const out: PerfSample[][] = [];
  let current: PerfSample[] = [];
  for (const s of samples) {
    const last = current.at(-1);
    if (last && (s.brk || s.t - last.t > PERF_GAP_MS)) {
      out.push(current);
      current = [];
    }
    current.push(s);
  }
  if (current.length) out.push(current);
  return out;
}

/** 값을 넘는 가장 작은 1·2·5 × 10ⁿ */
export function niceCeil(value: number): number {
  if (value <= 0) return 1;
  const power = 10 ** Math.floor(Math.log10(value));
  for (const step of [1, 2, 5, 10]) {
    if (value <= step * power) return step * power;
  }
  return 10 * power;
}

/** CPU 축 최댓값 (%) */
export function cpuAxisMax(values: number[]): number {
  return Math.min(100, niceCeil(Math.max(1, ...values) * 1.15));
}

/** 메모리 축 최댓값 (바이트). 눈금이 MB 단위로 깔끔하게 떨어지게 한다. */
export function memoryAxisMax(values: number[]): number {
  const mb = 1024 * 1024;
  return niceCeil((Math.max(mb, ...values) * 1.15) / mb) * mb;
}

export function formatCpu(value: number): string {
  return `${value < 10 ? value.toFixed(1) : value.toFixed(0)}%`;
}

/** 그래프 왼쪽 끝 표시 (예: 1분 전, 2분 30초 전) */
export function formatAgo(ms: number): string {
  const secs = Math.round(ms / 10_000) * 10;
  const minutes = Math.floor(secs / 60);
  const rest = secs % 60;
  return rest ? `${minutes}분 ${rest}초 전` : `${minutes}분 전`;
}

/**
 * 그래프 시작 시각. 값이 짧게 쌓였을 때 선이 오른쪽 끝에 몰리지 않도록 있는 구간에 맞추되,
 * 최소 1분은 보여 준다.
 */
export function perfWindowStart(end: number, range: number, firstSample: number | null): number {
  const earliest = end - range;
  const minimum = end - Math.min(range, 60_000);
  if (firstSample === null) return minimum;
  return Math.min(minimum, Math.max(earliest, firstSample));
}

export function formatClock(t: number): string {
  return new Date(t).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', second: '2-digit' });
}

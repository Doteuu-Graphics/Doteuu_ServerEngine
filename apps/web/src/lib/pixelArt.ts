// 도트 서버 엔진의 16×16 도트 아이콘 (D-044)
// 마인크래프트 감성을 살리되 게임의 텍스처를 옮기지 않고 도형으로 새로 그렸다.
// 모든 아이콘은 그린 뒤 바깥에 1픽셀 외곽선을 자동으로 두른다.

export type PixelIconName =
  | 'block'
  | 'map'
  | 'gear'
  | 'compass'
  | 'book'
  | 'head'
  | 'clock'
  | 'anvil'
  | 'globe'
  | 'chest'
  | 'vault'
  | 'sun'
  | 'bell'
  | 'pickaxe'
  | 'chip'
  | 'heart'
  | 'scroll';

const SIZE = 16;
const OUTLINE = '#2b2722';

type Grid = (string | null)[][];

function blank(): Grid {
  return Array.from({ length: SIZE }, () => Array<string | null>(SIZE).fill(null));
}

function rect(g: Grid, x: number, y: number, w: number, h: number, color: string) {
  for (let j = y; j < y + h; j++) for (let i = x; i < x + w; i++) if (g[j]?.[i] !== undefined) g[j][i] = color;
}

function dots(g: Grid, points: [number, number][], color: string) {
  for (const [x, y] of points) if (g[y]?.[x] !== undefined) g[y][x] = color;
}

/** 픽셀 중심이 원 안에 들면 칠한다 */
function disc(g: Grid, cx: number, cy: number, r: number, color: string) {
  for (let y = 0; y < SIZE; y++)
    for (let x = 0; x < SIZE; x++) if ((x + 0.5 - cx) ** 2 + (y + 0.5 - cy) ** 2 <= r * r) g[y][x] = color;
}

/** 빈 칸 중 칠한 칸과 맞닿은 곳에 외곽선을 넣는다 */
function outline(g: Grid): Grid {
  const out = g.map((row) => [...row]);
  for (let y = 0; y < SIZE; y++)
    for (let x = 0; x < SIZE; x++) {
      if (g[y][x]) continue;
      const near = [g[y - 1]?.[x], g[y + 1]?.[x], g[y]?.[x - 1], g[y]?.[x + 1]].some(Boolean);
      if (near) out[y][x] = OUTLINE;
    }
  return out;
}

const DRAW: Record<PixelIconName, (g: Grid) => void> = {
  block: (g) => {
    rect(g, 2, 2, 12, 12, '#8b5e3c');
    rect(g, 2, 2, 12, 4, '#5f9e4a');
    rect(g, 2, 2, 12, 1, '#7cbd60');
    dots(g, [[3, 6], [4, 6], [7, 6], [10, 6], [11, 6], [12, 7], [5, 7]], '#5f9e4a');
    dots(g, [[4, 9], [9, 10], [6, 12], [11, 11], [12, 9], [3, 12], [8, 8]], '#6d472c');
    dots(g, [[7, 11], [10, 8], [5, 10]], '#a3754e');
  },
  map: (g) => {
    rect(g, 2, 3, 12, 10, '#e9dcae');
    rect(g, 4, 5, 4, 3, '#6fa35a');
    rect(g, 5, 8, 2, 2, '#6fa35a');
    rect(g, 9, 5, 3, 2, '#5b8fc9');
    rect(g, 8, 9, 4, 2, '#5b8fc9');
    dots(g, [[6, 3], [6, 12], [10, 3], [10, 12]], '#cdbd88');
    dots(g, [[10, 7], [11, 8]], '#c4473a');
  },
  gear: (g) => {
    disc(g, 8, 8, 4.6, '#9aa4aa');
    rect(g, 6, 1, 4, 3, '#9aa4aa');
    rect(g, 6, 12, 4, 3, '#9aa4aa');
    rect(g, 1, 6, 3, 4, '#9aa4aa');
    rect(g, 12, 6, 3, 4, '#9aa4aa');
    rect(g, 3, 3, 2, 2, '#9aa4aa');
    rect(g, 11, 3, 2, 2, '#9aa4aa');
    rect(g, 3, 11, 2, 2, '#9aa4aa');
    rect(g, 11, 11, 2, 2, '#9aa4aa');
    disc(g, 8, 8, 2, '#5d666c');
    dots(g, [[6, 2], [7, 2], [2, 7], [5, 4], [4, 5]], '#c4cbcf');
  },
  compass: (g) => {
    disc(g, 8, 8, 6.2, '#b9bec4');
    disc(g, 8, 8, 4.8, '#f0f1f3');
    rect(g, 7, 4, 2, 4, '#d0483a');
    rect(g, 7, 8, 2, 4, '#5b6168');
    rect(g, 7, 7, 2, 2, '#3a3f45');
    dots(g, [[5, 4], [4, 5]], '#dde0e3');
  },
  book: (g) => {
    rect(g, 3, 2, 10, 12, '#86563a');
    rect(g, 11, 3, 2, 10, '#efe8d6');
    rect(g, 3, 2, 1, 12, '#5e3b27');
    rect(g, 6, 5, 4, 2, '#e3c25e');
    dots(g, [[5, 12], [8, 12]], '#6e452e');
  },
  head: (g) => {
    rect(g, 4, 3, 8, 9, '#e2b892');
    rect(g, 4, 3, 8, 3, '#4a3f36');
    dots(g, [[4, 6], [11, 6]], '#4a3f36');
    dots(g, [[6, 7], [9, 7]], '#24313b');
    rect(g, 7, 10, 2, 1, '#a8705a');
    rect(g, 5, 12, 6, 2, '#3f8a63');
  },
  clock: (g) => {
    disc(g, 8, 8, 6.2, '#d6a83c');
    disc(g, 8, 8, 4.7, '#f6e8b8');
    rect(g, 7, 4, 2, 4, '#5a4420');
    rect(g, 8, 7, 3, 2, '#5a4420');
    dots(g, [[5, 4], [4, 5]], '#ecc65e');
  },
  anvil: (g) => {
    rect(g, 2, 4, 12, 3, '#6f767c');
    rect(g, 1, 5, 1, 1, '#6f767c');
    rect(g, 2, 4, 12, 1, '#9aa1a7');
    rect(g, 6, 7, 4, 3, '#5b6167');
    rect(g, 4, 10, 8, 3, '#6f767c');
    rect(g, 4, 10, 8, 1, '#868d93');
  },
  globe: (g) => {
    disc(g, 8, 8, 6.2, '#4f8fd0');
    rect(g, 4, 5, 3, 3, '#6bb05a');
    rect(g, 5, 8, 2, 2, '#6bb05a');
    rect(g, 9, 4, 3, 2, '#6bb05a');
    rect(g, 9, 9, 3, 3, '#6bb05a');
    dots(g, [[5, 3], [4, 4]], '#8ec0ee');
  },
  chest: (g) => {
    rect(g, 2, 3, 12, 11, '#b07a45');
    rect(g, 2, 3, 12, 1, '#cb9660');
    rect(g, 2, 7, 12, 1, '#7a5230');
    rect(g, 2, 13, 12, 1, '#8c5f38');
    rect(g, 7, 6, 2, 3, '#e3c25e');
    dots(g, [[7, 8]], '#5a4420');
  },
  // 백업: 어두운 돌 금고에 초록 자물쇠
  vault: (g) => {
    rect(g, 2, 3, 12, 11, '#4d5a5e');
    rect(g, 2, 3, 12, 1, '#6c7b80');
    rect(g, 2, 7, 12, 1, '#323c3f');
    rect(g, 2, 13, 12, 1, '#3a4548');
    rect(g, 7, 6, 2, 3, '#4fbf7d');
    dots(g, [[7, 6]], '#8fe0ac');
    dots(g, [[8, 8]], '#2a6b45');
  },
  sun: (g) => {
    disc(g, 8, 8, 3.6, '#f2c14e');
    dots(g, [[7, 1], [8, 1], [7, 14], [8, 14], [1, 7], [1, 8], [14, 7], [14, 8], [3, 3], [12, 3], [3, 12], [12, 12]], '#f2c14e');
    dots(g, [[6, 6]], '#f8dc8c');
  },
  bell: (g) => {
    rect(g, 7, 2, 2, 1, '#c9a23e');
    rect(g, 6, 3, 4, 1, '#e0b64a');
    rect(g, 5, 4, 6, 5, '#e0b64a');
    rect(g, 4, 9, 8, 2, '#e0b64a');
    rect(g, 3, 11, 10, 1, '#c9a23e');
    rect(g, 7, 12, 2, 2, '#8a6a22');
    dots(g, [[6, 5], [6, 6]], '#f3d57e');
  },
  pickaxe: (g) => {
    for (let i = 0; i < 8; i++) dots(g, [[3 + i, 12 - i], [4 + i, 12 - i]], '#8a6239');
    dots(g, [[5, 3], [6, 2], [7, 2], [8, 2], [9, 2], [10, 3], [11, 3], [12, 4], [12, 5], [13, 6], [13, 7], [13, 8], [12, 9]], '#a9b4ba');
    dots(g, [[6, 3], [7, 3], [8, 3], [9, 3], [11, 4], [12, 6], [12, 7], [12, 8]], '#d5dde1');
  },
  chip: (g) => {
    rect(g, 4, 4, 8, 8, '#3f4b53');
    rect(g, 5, 5, 6, 6, '#56646d');
    for (const p of [5, 7, 9]) {
      dots(g, [[p, 2], [p + 1, 2], [p, 13], [p + 1, 13]], '#d4a94a');
      dots(g, [[2, p], [2, p + 1], [13, p], [13, p + 1]], '#d4a94a');
    }
    dots(g, [[7, 7], [8, 8]], '#7cc4a0');
  },
  heart: (g) => {
    rect(g, 3, 4, 4, 5, '#d9534f');
    rect(g, 9, 4, 4, 5, '#d9534f');
    rect(g, 2, 5, 12, 4, '#d9534f');
    rect(g, 4, 9, 8, 2, '#d9534f');
    rect(g, 6, 11, 4, 1, '#d9534f');
    rect(g, 7, 12, 2, 1, '#d9534f');
    dots(g, [[4, 5], [4, 6], [5, 5]], '#f19a95');
  },
  scroll: (g) => {
    rect(g, 3, 3, 10, 10, '#efe3bd');
    rect(g, 2, 2, 12, 2, '#d6c48f');
    rect(g, 2, 12, 12, 2, '#d6c48f');
    rect(g, 5, 6, 6, 1, '#9a8a5c');
    rect(g, 5, 8, 5, 1, '#9a8a5c');
    rect(g, 5, 10, 4, 1, '#9a8a5c');
  },
};

export interface PixelPath {
  color: string;
  d: string;
}

const cache = new Map<PixelIconName, PixelPath[]>();

/** 색마다 하나의 경로로 묶어 요소 수를 줄인다 */
export function pixelIcon(name: PixelIconName): PixelPath[] {
  const hit = cache.get(name);
  if (hit) return hit;
  const grid = blank();
  DRAW[name](grid);
  const groups = new Map<string, string>();
  outline(grid).forEach((row, y) =>
    row.forEach((color, x) => {
      if (color) groups.set(color, `${groups.get(color) ?? ''}M${x} ${y}h1v1h-1z`);
    }),
  );
  const paths = [...groups].map(([color, d]) => ({ color, d }));
  cache.set(name, paths);
  return paths;
}

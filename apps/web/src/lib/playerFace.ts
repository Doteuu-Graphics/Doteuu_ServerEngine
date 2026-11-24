// 이름으로 만드는 8×8 도트 얼굴. 외부 요청 없이 항상 같은 사람에게 같은 얼굴을 준다 (D-033 1단계).

export interface FacePath {
  color: string;
  d: string;
}

const SKINS = ['#f2c9a1', '#e3ad80', '#c98f62', '#a86f47', '#7f5236', '#f6dcc4'];
const HAIRS = ['#2b2320', '#5a3a22', '#8a5a2b', '#c9962f', '#a33b2e', '#3f5fa8', '#4c8c5a', '#7a4fa3'];
const EYE = '#1d2230';
const MOUTH = '#8c4a3c';
const MAX_CACHE = 1000;

const cache = new Map<string, FacePath[]>();

function hash(text: string): number {
  let value = 0x811c9dc5;
  for (let i = 0; i < text.length; i++) {
    value ^= text.charCodeAt(i);
    value = Math.imul(value, 0x01000193);
  }
  return value >>> 0;
}

function build(seed: string): FacePath[] {
  const bits = hash(seed);
  const skin = SKINS[bits % SKINS.length];
  const hair = HAIRS[(bits >>> 5) % HAIRS.length];
  const groups = new Map<string, string>();
  const paint = (color: string, x: number, y: number) => {
    groups.set(color, `${groups.get(color) ?? ''}M${x} ${y}h1v1h-1z`);
  };

  for (let y = 0; y < 8; y++) {
    for (let x = 0; x < 4; x++) {
      // 머리 모양은 좌우 대칭으로 해시 비트에서 고른다
      const fringe = y === 2 && ((bits >>> (10 + x)) & 1) === 1;
      const side = y === 3 && x === 0 && ((bits >>> 16) & 1) === 1;
      const color = y < 2 || fringe || side ? hair : skin;
      paint(color, x, y);
      paint(color, 7 - x, y);
    }
  }
  for (const x of [2, 5]) paint(EYE, x, 4);
  const wide = ((bits >>> 18) & 1) === 1;
  for (const x of wide ? [2, 3, 4, 5] : [3, 4]) paint(MOUTH, x, 6);
  return [...groups].map(([color, d]) => ({ color, d }));
}

export function faceOf(seed: string): FacePath[] {
  let face = cache.get(seed);
  if (!face) {
    if (cache.size >= MAX_CACHE) cache.clear();
    face = build(seed);
    cache.set(seed, face);
  }
  return face;
}

// 스킨 이미지를 불러와 얼굴을 만든다. 이미지는 인증이 필요해 fetch로 받고 메모리에만 보관한다.

import { api, type SkinModel } from './api';

export const MAX_SKIN_BYTES = 64 * 1024;
const MAX_CACHE = 300;

export interface LoadedSkin {
  bitmap: ImageBitmap;
  /** 8×8 머리와 모자 */
  face: string;
  /** 옛 64×32 스킨의 모자 영역이 꽉 차 있으면 모자로 쓰지 않는다 */
  showHat: boolean;
}

const cache = new Map<string, Promise<LoadedSkin | null>>();

function decode(blob: Blob): Promise<ImageBitmap> {
  return createImageBitmap(blob, { premultiplyAlpha: 'none', colorSpaceConversion: 'none' });
}

function pixels(bitmap: ImageBitmap): CanvasRenderingContext2D {
  const canvas = document.createElement('canvas');
  canvas.width = bitmap.width;
  canvas.height = bitmap.height;
  const ctx = canvas.getContext('2d', { willReadFrequently: true });
  if (!ctx) throw new Error('canvas unavailable');
  ctx.drawImage(bitmap, 0, 0);
  return ctx;
}

function isOpaque(ctx: CanvasRenderingContext2D, x: number, y: number, w: number, h: number): boolean {
  const { data } = ctx.getImageData(x, y, w, h);
  for (let i = 3; i < data.length; i += 4) {
    if (data[i] < 128) return false;
  }
  return true;
}

function isClear(ctx: CanvasRenderingContext2D, x: number, y: number, w: number, h: number): boolean {
  const { data } = ctx.getImageData(x, y, w, h);
  for (let i = 3; i < data.length; i += 4) {
    if (data[i] !== 0) return false;
  }
  return true;
}

function build(bitmap: ImageBitmap): LoadedSkin {
  const source = pixels(bitmap);
  const showHat = bitmap.height === 64 || !isOpaque(source, 40, 8, 8, 8);
  const canvas = document.createElement('canvas');
  canvas.width = 8;
  canvas.height = 8;
  const ctx = canvas.getContext('2d');
  if (!ctx) throw new Error('canvas unavailable');
  ctx.imageSmoothingEnabled = false;
  ctx.drawImage(bitmap, 8, 8, 8, 8, 0, 0, 8, 8);
  if (showHat) ctx.drawImage(bitmap, 40, 8, 8, 8, 0, 0, 8, 8);
  return { bitmap, face: canvas.toDataURL('image/png'), showHat };
}

/** 못 불러오면 `null`. 화면은 이름으로 만든 얼굴을 그대로 보여 준다. */
export function loadSkin(instanceId: string, xuid: string, version: string): Promise<LoadedSkin | null> {
  const key = `${instanceId}:${xuid}:${version}`;
  let job = cache.get(key);
  if (job) {
    cache.delete(key);
    cache.set(key, job);
    return job;
  }
  job = api
    .skinImage(instanceId, xuid)
    .then(decode)
    .then(build)
    .catch(() => {
      cache.delete(key);
      return null;
    });
  cache.set(key, job);
  while (cache.size > MAX_CACHE) {
    const oldest = cache.keys().next().value;
    if (oldest === undefined) break;
    cache.delete(oldest);
  }
  return job;
}

export type SkinFileProblem = 'size' | 'format' | 'dimensions';

/** 올리기 전에 확인하고 팔 굵기를 추측한다. 슬림 스킨은 팔 뒷면 오른쪽 두 줄이 비어 있다. */
export async function inspectSkinFile(
  file: File,
): Promise<{ model: SkinModel } | { problem: SkinFileProblem }> {
  if (file.size > MAX_SKIN_BYTES) return { problem: 'size' };
  let bitmap: ImageBitmap;
  try {
    bitmap = await decode(file);
  } catch {
    return { problem: 'format' };
  }
  try {
    if (bitmap.width !== 64 || (bitmap.height !== 64 && bitmap.height !== 32)) {
      return { problem: 'dimensions' };
    }
    if (bitmap.height === 32) return { model: 'classic' };
    return { model: isClear(pixels(bitmap), 54, 20, 2, 12) ? 'slim' : 'classic' };
  } finally {
    bitmap.close();
  }
}

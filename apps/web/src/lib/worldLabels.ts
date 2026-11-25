// 월드 화면 표시 도우미 (M2.6-6)

import type { DimensionId } from './api';
import { shortId } from './eventLabels';

export const DIMENSIONS: { id: DimensionId; index: number; label: string }[] = [
  { id: 'overworld', index: 0, label: '오버월드' },
  { id: 'nether', index: 1, label: '네더' },
  { id: 'the_end', index: 2, label: '엔드' },
];

const HOSTILE = new Set([
  'zombie',
  'zombie_villager_v2',
  'husk',
  'drowned',
  'skeleton',
  'stray',
  'bogged',
  'wither_skeleton',
  'creeper',
  'spider',
  'cave_spider',
  'enderman',
  'endermite',
  'silverfish',
  'witch',
  'slime',
  'magma_cube',
  'phantom',
  'blaze',
  'ghast',
  'hoglin',
  'zoglin',
  'piglin_brute',
  'pillager',
  'vindicator',
  'evocation_illager',
  'ravager',
  'vex',
  'guardian',
  'elder_guardian',
  'shulker',
  'warden',
  'breeze',
  'creaking',
  'wither',
  'ender_dragon',
]);

export function isHostile(typeId: string): boolean {
  return HOSTILE.has(typeId.replace(/^minecraft:/, ''));
}

/** `minecraft:cave_spider` → `cave spider` */
export function mobName(typeId: string): string {
  return shortId(typeId) || typeId;
}

export function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 ** 2) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 ** 3) return `${(bytes / 1024 ** 2).toFixed(1)} MB`;
  return `${(bytes / 1024 ** 3).toFixed(2)} GB`;
}

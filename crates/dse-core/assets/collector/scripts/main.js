// 도트 서버 엔진 수집 애드온 (M2.6-2, D-030)
// 안정 API만 쓴다. 켠 분류의 이벤트만 구독하고, 틱마다 묶어서 콘솔 한 줄로 엔진에 전달한다.
// 제어 명령은 서버 콘솔에서 보낸 것만 받는다.

import { system, world } from "@minecraft/server";

const TAG = "DSE1";
const VERSION = 2;
const MAX_QUEUE = 2000;
const MAX_PER_TICK = 40;
const MAX_CHARS = 3000;
const MAX_TEXT = 64;

let session = null;
let enabled = new Set();
let queue = [];
let dropped = 0;
let flushing = false;
const handles = new Map();

const has = (category) => enabled.has(category);
const isPlayer = (entity) => entity?.typeId === "minecraft:player";
const nameOf = (entity) => (isPlayer(entity) ? entity.name : undefined);
const text = (value) => (value === undefined || value === null ? undefined : String(value).slice(0, MAX_TEXT));
const pos = (l) => (l ? [Math.floor(l.x), Math.floor(l.y), Math.floor(l.z)] : undefined);

function dim(dimension) {
  const id = typeof dimension === "string" ? dimension : dimension?.id;
  return id?.replace("minecraft:", "").toLowerCase();
}

const actor = (entity) => ({ p: nameOf(entity), w: dim(entity?.dimension), at: pos(entity?.location) });
const blockAt = (block) => ({ w: dim(block?.dimension), at: pos(block?.location) });

/** 떨어진 아이템 개체(minecraft:item)면 안에 든 아이템 종류를 읽는다 */
function itemType(value) {
  if (value?.typeId !== "minecraft:item") return text(value?.typeId);
  return text(read(() => value.getComponent("minecraft:item")?.itemStack?.typeId)) ?? text(value.typeId);
}

// 보관함 열림·닫힘 이벤트에는 플레이어가 없어서, 같은 블록을 방금 만진 플레이어로 채운다
const blockKey = (block) => {
  const at = pos(block?.location);
  return at ? `${dim(block?.dimension)}:${at.join(",")}` : undefined;
};
const touched = new Map();
const openedBy = new Map();
const TOUCH_TICKS = 4;
const MAX_TRACKED = 256;

function remember(map, key, value) {
  if (!key) return;
  map.delete(key);
  map.set(key, value);
  if (map.size > MAX_TRACKED) map.delete(map.keys().next().value);
}

function toucher(block) {
  const key = blockKey(block);
  const hit = key ? touched.get(key) : undefined;
  return hit && system.currentTick - hit.tick <= TOUCH_TICKS ? hit.name : undefined;
}

function flush() {
  flushing = false;
  if (!session) {
    queue = [];
    return;
  }
  if (dropped > 0) {
    queue.unshift(JSON.stringify({ k: "collector.dropped", n: dropped }));
    dropped = 0;
  }
  const parts = [];
  let chars = 0;
  while (parts.length < queue.length && parts.length < MAX_PER_TICK) {
    const item = queue[parts.length];
    if (parts.length > 0 && chars + item.length + 1 > MAX_CHARS) break;
    parts.push(item);
    chars += item.length + 1;
  }
  queue.splice(0, parts.length);
  if (parts.length > 0) console.log(`${TAG}|${session}|[${parts.join(",")}]`);
  if (queue.length > 0) schedule();
}

function schedule() {
  if (flushing) return;
  flushing = true;
  system.run(flush);
}

function emit(kind, fields) {
  if (!session) return;
  if (queue.length >= MAX_QUEUE) {
    dropped++;
    return;
  }
  queue.push(JSON.stringify({ k: kind, ...fields }));
  schedule();
}

function read(getter) {
  try {
    return getter();
  } catch {
    return undefined;
  }
}

/** 플레이어가 관련된 전투만 남긴다 */
const anyPlayer = (...entities) => entities.find(isPlayer);

const EVENTS = {
  playerSpawn: { on: ["player"], run: (e) => emit("player.spawn", { ...actor(e.player), n: e.initialSpawn ? 1 : 0 }) },
  entityDie: {
    on: ["player", "mob"],
    run: (e) => {
      const dead = e.deadEntity;
      const killer = e.damageSource?.damagingEntity;
      if (isPlayer(dead)) {
        if (has("player")) emit("player.death", { ...actor(dead), id: text(killer?.typeId), o: text(e.damageSource?.cause) });
      } else if (isPlayer(killer) && has("mob")) {
        emit("mob.kill", { ...actor(killer), id: text(dead?.typeId) });
      }
    },
  },
  playerGameModeChange: {
    on: ["player"],
    run: (e) => {
      // 접속할 때 같은 모드로 바뀌었다는 이벤트가 오므로 실제로 바뀐 것만 남긴다
      if (e.fromGameMode === e.toGameMode) return;
      emit("player.gamemode", { ...actor(e.player), id: text(e.fromGameMode), o: text(e.toGameMode) });
    },
  },
  playerEmote: { on: ["player"], run: (e) => emit("player.emote", { ...actor(e.player), id: text(e.personaPieceId) }) },
  playerDimensionChange: {
    on: ["movement"],
    run: (e) =>
      emit("player.dimension", {
        p: nameOf(e.player),
        w: dim(e.toDimension),
        at: pos(e.toLocation),
        id: dim(e.fromDimension),
        o: dim(e.toDimension),
      }),
  },
  playerBreakBlock: {
    on: ["block"],
    run: (e) =>
      emit("block.break", {
        p: nameOf(e.player),
        ...blockAt(e.block),
        id: text(e.brokenBlockPermutation?.type?.id),
        o: text(e.itemStackBeforeBreak?.typeId),
      }),
  },
  playerPlaceBlock: {
    on: ["block"],
    run: (e) => emit("block.place", { p: nameOf(e.player), ...blockAt(e.block), id: text(e.block?.typeId) }),
  },
  playerInteractWithBlock: {
    on: ["interaction"],
    run: (e) => {
      remember(touched, blockKey(e.block), { name: nameOf(e.player), tick: system.currentTick });
      if (e.isFirstEvent === false) return;
      emit("interact.block", { p: nameOf(e.player), ...blockAt(e.block), id: text(e.block?.typeId), o: text(e.itemStack?.typeId) });
    },
  },
  playerInteractWithEntity: {
    on: ["interaction"],
    run: (e) => emit("interact.entity", { ...actor(e.player), id: text(e.target?.typeId), o: text(e.itemStack?.typeId) }),
  },
  blockContainerOpened: {
    on: ["interaction"],
    run: (e) => {
      const p = nameOf(e.player ?? e.source ?? e.entity) ?? toucher(e.block);
      remember(openedBy, blockKey(e.block), p);
      emit("container.open", { p, ...blockAt(e.block), id: text(e.block?.typeId) });
    },
  },
  blockContainerClosed: {
    on: ["interaction"],
    run: (e) => {
      const key = blockKey(e.block);
      const p = nameOf(e.player ?? e.source ?? e.entity) ?? (key ? openedBy.get(key) : undefined);
      if (key) openedBy.delete(key);
      emit("container.close", { p, ...blockAt(e.block), id: text(e.block?.typeId) });
    },
  },
  itemUse: {
    on: ["item"],
    run: (e) => {
      if (isPlayer(e.source)) emit("item.use", { ...actor(e.source), id: text(e.itemStack?.typeId) });
    },
  },
  entityItemPickup: {
    on: ["item"],
    run: (e) => {
      const who = e.entity ?? e.source;
      if (isPlayer(who)) emit("item.pickup", { ...actor(who), id: itemType(e.itemStack ?? e.items?.[0] ?? e.itemEntity) });
    },
  },
  entityItemDrop: {
    on: ["item"],
    run: (e) => {
      const who = e.entity ?? e.source;
      if (isPlayer(who)) emit("item.drop", { ...actor(who), id: itemType(e.itemStack ?? e.items?.[0] ?? e.itemEntity) });
    },
  },
  playerInventoryItemChange: {
    on: ["inventory"],
    run: (e) =>
      emit("inventory.change", { ...actor(e.player), id: text(e.itemStack?.typeId), o: text(e.beforeItemStack?.typeId), n: e.slot }),
  },
  entityTamed: {
    on: ["mob"],
    run: (e) => {
      const who = e.tamer ?? e.player ?? e.source;
      emit("mob.tame", { ...actor(who), id: text((e.entity ?? e.tamedEntity)?.typeId) });
    },
  },
  entitySpawn: {
    on: ["spawn"],
    run: (e) => emit("mob.spawn", { w: dim(e.entity?.dimension), at: pos(e.entity?.location), id: text(e.entity?.typeId), o: text(e.cause) }),
  },
  // 피해 한 번을 한 줄로 남긴다: 맞은 개체(id), 피해 유형(o), 피해량(n), 공격한 개체(src)
  entityHurt: {
    on: ["combat"],
    run: (e) => {
      const source = e.damageSource?.damagingEntity;
      const who = anyPlayer(e.hurtEntity, source);
      if (who) {
        emit("combat.hurt", {
          ...actor(who),
          id: text(e.hurtEntity?.typeId),
          o: text(e.damageSource?.cause),
          n: e.damage,
          src: read(() => text(source?.typeId)),
        });
      }
    },
  },
  projectileHitEntity: {
    on: ["combat"],
    run: (e) => {
      if (isPlayer(e.source)) emit("combat.projectile", { ...actor(e.source), id: text(e.projectile?.typeId), o: "entity" });
    },
  },
  projectileHitBlock: {
    on: ["combat"],
    run: (e) => {
      if (isPlayer(e.source)) emit("combat.projectile", { ...actor(e.source), id: text(e.projectile?.typeId), o: "block" });
    },
  },
  explosion: {
    on: ["combat"],
    run: (e) => {
      // 폭발한 TNT처럼 원인 개체가 이미 사라졌을 수 있다
      const blocks = read(() => e.getImpactedBlocks()) ?? [];
      emit("combat.explosion", {
        p: read(() => nameOf(e.source)),
        w: dim(e.dimension),
        at: read(() => pos(e.source?.location)) ?? read(() => pos(blocks[0]?.location)),
        id: read(() => text(e.source?.typeId)),
        n: blocks.length,
      });
    },
  },
  leverAction: {
    on: ["redstone"],
    run: (e) => emit("redstone.lever", { p: nameOf(e.player), ...blockAt(e.block), n: e.isPowered ? 1 : 0 }),
  },
  buttonPush: {
    on: ["redstone"],
    run: (e) => emit("redstone.button", { p: nameOf(e.source), ...blockAt(e.block), id: text(e.block?.typeId) }),
  },
  pressurePlatePush: {
    on: ["redstone"],
    run: (e) => emit("redstone.plate", { p: nameOf(e.source), ...blockAt(e.block), id: text(e.block?.typeId), n: 1 }),
  },
  tripWireTrip: {
    on: ["redstone"],
    run: (e) => emit("redstone.tripwire", { p: nameOf(e.sources?.find(isPlayer)), ...blockAt(e.block), n: e.isPowered ? 1 : 0 }),
  },
  pistonActivate: {
    on: ["redstone"],
    run: (e) => emit("redstone.piston", { ...blockAt(e.block), n: e.isExpanding ? 1 : 0 }),
  },
  weatherChange: {
    on: ["world"],
    run: (e) => emit("world.weather", { w: dim(e.dimension), id: text(e.newWeather), o: text(e.previousWeather) }),
  },
  gameRuleChange: { on: ["world"], run: (e) => emit("world.rule", { id: text(e.rule), o: text(e.value) }) },
};

function safely(run) {
  return (event) => {
    try {
      run(event);
    } catch {
      // 사라진 개체의 값을 읽으면 예외가 난다. 게임에는 영향을 주지 않는다.
    }
  };
}

function applyCategories(list) {
  enabled = new Set(list.split(",").filter(Boolean));
  for (const [name, definition] of Object.entries(EVENTS)) {
    const signal = world.afterEvents[name];
    if (!signal) continue;
    const wanted = definition.on.some(has);
    if (wanted && !handles.has(name)) {
      handles.set(name, signal.subscribe(safely(definition.run)));
    } else if (!wanted && handles.has(name)) {
      signal.unsubscribe(handles.get(name));
      handles.delete(name);
    }
  }
}

// ---- 월드 화면 (M2.6-6) ----
// 엔진이 화면을 연 동안 5초마다 "on"을 보낸다. 15초 동안 소식이 없으면 스스로 멈춘다.
const WATCH_TICKS = 15 * 20;
const MAX_POSITIONS = 400;
const MAX_LOADED = 1500;
const LOADED_RADIUS = 8;
const DIMENSIONS = ["overworld", "nether", "the_end"];
let watchUntil = 0;
let watchHandle = null;

function stopWatch() {
  if (watchHandle !== null) system.clearRun(watchHandle);
  watchHandle = null;
}

function snapshot() {
  if (!session || system.currentTick > watchUntil) {
    stopWatch();
    return;
  }
  const started = Date.now();
  const players = [];
  const types = [];
  const typeIndex = new Map();
  const counts = new Map();
  const positions = [];
  const loaded = new Set();
  let cut = 0;
  const typeOf = (id) => {
    if (!typeIndex.has(id)) {
      typeIndex.set(id, types.length);
      types.push(id);
    }
    return typeIndex.get(id);
  };
  for (const player of read(() => world.getAllPlayers()) ?? []) {
    const w = DIMENSIONS.indexOf(dim(player.dimension));
    const at = pos(read(() => player.location));
    if (w < 0 || !at) continue;
    players.push([player.name, w, at[0], at[1], at[2]]);
    const dimension = player.dimension;
    if (typeof dimension.isChunkLoaded !== "function") continue;
    const cx = Math.floor(at[0] / 16);
    const cz = Math.floor(at[2] / 16);
    for (let dx = -LOADED_RADIUS; dx <= LOADED_RADIUS && loaded.size < MAX_LOADED; dx++) {
      for (let dz = -LOADED_RADIUS; dz <= LOADED_RADIUS; dz++) {
        const key = `${w},${cx + dx},${cz + dz}`;
        if (loaded.has(key)) continue;
        const where = { x: (cx + dx) * 16 + 8, y: at[1], z: (cz + dz) * 16 + 8 };
        if (read(() => dimension.isChunkLoaded(where))) loaded.add(key);
      }
    }
  }
  for (let w = 0; w < DIMENSIONS.length; w++) {
    const dimension = read(() => world.getDimension(DIMENSIONS[w]));
    const entities = read(() => dimension.getEntities({ excludeTypes: ["minecraft:player"] })) ?? [];
    for (const entity of entities) {
      const id = text(read(() => entity.typeId));
      if (!id) continue;
      const t = typeOf(id);
      const key = `${w},${t}`;
      counts.set(key, (counts.get(key) ?? 0) + 1);
      if (positions.length >= MAX_POSITIONS) {
        cut = 1;
        continue;
      }
      const at = pos(read(() => entity.location));
      if (at) positions.push([w, t, at[0], at[2]]);
    }
  }
  const body = {
    p: players,
    t: types,
    c: [...counts].map(([key, n]) => [...key.split(",").map(Number), n]),
    e: positions,
    l: [...loaded].map((key) => key.split(",").map(Number)),
    cut,
    // 엔진·화면이 시간당 틱 수로 서버 틱 속도(TPS)를 계산한다
    tick: system.currentTick,
    // 불러온 청크를 확인하는 함수가 이 서버 버전에 있는지
    lc: typeof read(() => world.getDimension("overworld"))?.isChunkLoaded === "function" ? 1 : 0,
    ms: Date.now() - started,
  };
  console.log(`${TAG}|${session}|W|${JSON.stringify(body)}`);
}

function watch(on) {
  if (!on) {
    watchUntil = 0;
    stopWatch();
    return;
  }
  watchUntil = system.currentTick + WATCH_TICKS;
  if (watchHandle === null) watchHandle = system.runInterval(snapshot, 20);
}

system.afterEvents.scriptEventReceive.subscribe(
  (event) => {
    if (event.sourceType !== "Server") return;
    const [key, list = ""] = event.message.split("|");
    if (event.id === "dse:hello" && /^[0-9a-f]{32}$/.test(key)) {
      // 스크립트가 실행되는 동안 세션은 처음 받은 값으로 고정한다
      if (session !== null && session !== key) return;
      session = key;
      applyCategories(list);
      emit("collector.ready", { n: VERSION });
    } else if (event.id === "dse:config" && key === session) {
      applyCategories(list);
    } else if (event.id === "dse:watch" && key === session) {
      watch(list === "on");
    }
  },
  { namespaces: ["dse"] },
);

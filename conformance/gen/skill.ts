// Plays heats of the skill tables (Roulette with lanterns, Dragon Tiger, Craps, Blackjack, Sprint, The
// Well, Hold the Line) on the TypeScript rules and the shared kit, and writes what `chain/skill` must
// reproduce: the ordered inputs to each heat and a digest of everything the heat showed after each
// one, in the format `tests/heats.rs` reads (that of the removed gen.ts, whose High Card heats stay in
// vectors/heats.jsonl).
// Each of the last three tables has a file of its own, so the first four's file stands as it is.
//
//   node --import ./hooks.mjs skill.ts            # writes every file below
//   OUT=<dir> HEATS=<n per game> ONLY=<0 to 6> GROUP=<skill | sprint | well | skill-hold-the-line> FULL_VIEWS=1 node --import ./hooks.mjs skill.ts
//   NAME=sprint and TABLE=the-well are kept as other names for GROUP=sprint and GROUP=well.
import { mkdirSync, writeFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';
import { keccak_256 } from '@noble/hashes/sha3.js';
import type { Action, AnyGame, HeatConfig, Rng, StrategyDoc } from '../../../app/platform/core/src/api.ts';
import { type BotTiming, Bots } from '../../../app/platform/core/src/bots.ts';
import { bytesToHex } from '../../../app/platform/core/src/hash.ts';
import { Heat, type HeatEvent, type SeatInit, actionCue } from '../../../app/platform/core/src/heat.ts';
import { replay } from '../../../app/platform/core/src/log.ts';
import { payoutFor, payouts } from '../../../app/platform/core/src/rank.ts';
import { type SeedSource, localSeeds, seededRng } from '../../../app/platform/core/src/rng.ts';
import { roulette } from '../../../app/games/roulette/src/game.ts';
import { SPOTS } from '../../../app/games/roulette/src/board.ts';
import { HOUSE_TIMING as ROULETTE_TIMING } from '../../../app/games/roulette/src/strategies.ts';
import { dragonTiger } from '../../../app/games/dragon-tiger/src/game.ts';
import { HOUSE_TIMING as DT_TIMING } from '../../../app/games/dragon-tiger/src/strategies.ts';
import { craps } from '../../../app/games/craps/src/game.ts';
import { CHOICE_IDS } from '../../../app/games/craps/src/rules.ts';
import { HOUSE_TIMING as CRAPS_TIMING } from '../../../app/games/craps/src/strategies.ts';
import { HOUSE_TIMING as BJ_TIMING, type BlState, blackjack } from '../../../app/games/blackjack/src/game.ts';
import { sprint } from '../../../app/games/sprint/src/game.ts';
import { HOUSE_TIMING as SPRINT_TIMING } from '../../../app/games/sprint/src/strategies.ts';
import { theWell } from '../../../app/games/the-well/src/game.ts';
import { holdTheLine } from '../../../app/games/hold-the-line/src/game.ts';
import { HOUSE_TIMING as HOLD_TIMING } from '../../../app/games/hold-the-line/src/strategies.ts';

const OUT = process.env.OUT ? pathToFileURL(`${process.env.OUT}/`) : new URL('../vectors/', import.meta.url);
/** Heats of each table. */
const HEATS = Number(process.env.HEATS ?? 100);
/** The Well is recorded on its own (`TABLE=the-well`), into its own files, so the four tables' vectors stay as they are. */
const WELL_HEATS = Number(process.env.WELL_HEATS ?? 320);
/** Heats of Sprint and of Hold the Line, each in a file of its own. */
const SPRINT_HEATS = Number(process.env.SPRINT_HEATS ?? 300);
const HOLD_HEATS = Number(process.env.HOLD_HEATS ?? 300);
const RAKE_BPS = 200n;
const UNIT = 10n ** 18n;

/** The chain's names for the three: the rules are the app's, the id is the catalogue's. */
const named = (game: AnyGame, id: string): AnyGame => ({ ...game, id });
/**
 * Blackjack with the chain's numbering of rounds (chain/skill/src/blackjack.rs, `opening`): the
 * TypeScript numbers a phase's round by the hand and draws a whole hand from one seed; on the
 * chain a seed is public once delivered, so each moment that draws is a round of its own: the
 * deal, then each decision round with the phases after it. Nothing else of the rules differs.
 */
const SPAN = 16;
const blackjackByOpening: AnyGame = {
  ...(blackjack as AnyGame),
  phase(state: unknown) {
    const s = state as BlState;
    const decided = s.stage === 'deal' ? false : s.stage === 'decide' ? true : s.kit.opened !== null;
    return { ...blackjack.phase(s), round: s.hand * SPAN + (decided ? 1 + s.step : 0) };
  },
};

const GAMES: readonly { game: AnyGame; from: AnyGame }[] = [
  { game: named(roulette as AnyGame, 'skill-roulette'), from: roulette as AnyGame },
  { game: named(dragonTiger as AnyGame, 'skill-dragon-tiger'), from: dragonTiger as AnyGame },
  { game: named(craps as AnyGame, 'skill-craps'), from: craps as AnyGame },
  { game: named(blackjackByOpening, 'skill-blackjack'), from: blackjack as AnyGame },
  { game: named(sprint as AnyGame, 'skill-sprint'), from: sprint as AnyGame },
  { game: named(theWell as AnyGame, 'skill-the-well'), from: theWell as AnyGame },
  { game: named(holdTheLine as AnyGame, 'skill-hold-the-line'), from: holdTheLine as AnyGame },
];
/** Sprint's index among GAMES. */
const SPRINT = 4;
/** Where The Well sits in GAMES. */
const WELL_AT = 5;
/** Hold the Line's index among GAMES. */
const HOLD = 6;
/**
 * Each file, its tables, and where a table's heats are numbered from (a heat's number seeds it).
 * The last three were recorded on their own lanes, so their first numbers are the ones those runs
 * used: Sprint from 4 x 300, The Well and Hold the Line from 4 x HEATS.
 */
const FILES: readonly { file: string; tables: readonly { which: number; heats: number; first: number }[]; paid: readonly number[] }[] = [
  { file: 'skill', tables: [0, 1, 2, 3].map((which) => ({ which, heats: HEATS, first: which * HEATS })), paid: [0, 1, 2, 3, HOLD] },
  { file: 'sprint', tables: [{ which: SPRINT, heats: SPRINT_HEATS, first: 4 * 300 }], paid: [SPRINT] },
  { file: 'well', tables: [{ which: WELL_AT, heats: WELL_HEATS, first: 4 * HEATS }], paid: [WELL_AT] },
  { file: 'skill-hold-the-line', tables: [{ which: HOLD, heats: HOLD_HEATS, first: 4 * HEATS }], paid: [] },
];
/** The first two heats of each table are small and written out in full, so a mismatch can be read. */
const isFull = (n: number): boolean => n < 2;

/** gen.ts's `canon`: canonical JSON, a fraction as its value in millionths under `ppm`. */
function canon(value: unknown): string {
  if (value === null || typeof value === 'boolean' || typeof value === 'string') return JSON.stringify(value);
  if (typeof value === 'number') {
    if (Number.isFinite(value) && !Number.isInteger(value) && Math.abs(value) < 1e6) return canon({ ppm: Math.round(value * 1e6) });
    if (!Number.isSafeInteger(value)) throw new Error(`not a whole number: ${value}`);
    return JSON.stringify(value === 0 ? 0 : value);
  }
  if (Array.isArray(value)) return `[${value.map(canon).join(',')}]`;
  if (typeof value === 'object') {
    const o = value as Record<string, unknown>;
    return `{${Object.keys(o).filter((k) => o[k] !== undefined).sort().map((k) => `${JSON.stringify(k)}:${canon(o[k])}`).join(',')}}`;
  }
  throw new Error(`cannot hold a ${typeof value}`);
}
const fractions = (_: string, v: unknown): unknown =>
  typeof v === 'number' && Number.isFinite(v) && !Number.isInteger(v) && Math.abs(v) < 1e6 ? { ppm: Math.round(v * 1e6) } : v;

const utf8 = new TextEncoder();
const hash = (text: string): Uint8Array => keccak_256(utf8.encode(text));

function shareFractions(places: readonly (readonly number[])[], payoutBps: readonly number[], shares: readonly number[]): number[][] {
  const out: number[][] = [];
  let place = 0;
  for (const group of places) {
    let bps = 0;
    for (let i = 0; i < group.length; i++) bps += payoutBps[place + i] ?? 0;
    for (const seat of group) {
      if (shares[seat] !== bps / group.length) throw new Error('share fraction does not match the engine');
      out[seat] = [bps, group.length];
    }
    place += group.length;
  }
  return out;
}

function eventJson(e: HeatEvent, payoutBps: readonly number[]): unknown {
  if (e.t !== 'over') return e;
  const r = e.result;
  return { ...e, result: { ...r, shares: shareFractions(r.places, payoutBps, r.shares) } };
}

interface Spec {
  index: number;
  /** The heat's number among its table's. */
  n: number;
  game: AnyGame;
  seed: number;
  seats: number;
  field: StrategyDoc[];
  timing?: Partial<BotTiming>;
  options: Record<string, unknown>;
  buyIn: string;
  inject: number;
  away: boolean;
  delaySeeds: boolean;
}

const pickOf = <V>(items: readonly V[], rng: Rng): V => items[rng.int(items.length)]!;
/** The Well's bots tap inside the first half of the window, as the other tables' house seats do. */
const WELL_TIMING = { firstFrom: 0.1, firstTo: 0.5 } as const;

/** The options a heat is played with: the table's own, then every lever the Rust port takes. */
function optionsFor(which: number, n: number, rng: Rng): Record<string, unknown> {
  if (n < 2 && which === WELL_AT) return [{ rounds: 3, askMs: 4000, pourMs: 300, payMs: 300 }, { rounds: 4, top: 5, askMs: 3000, pourMs: 0, payMs: 0 }][n]!;
  if (n < 2) return [{ spins: 3, betMs: 4000, spinMs: 600, revealMs: 50, payMs: 300 }, { pickMs: 4000, openMs: 300, turnMs: 400, payMs: 300 }, { rounds: 3, betMs: 4000, openMs: 200, rollMs: 100, payMs: 300 }, { hands: 3, dealMs: 300, decideMs: 4000, againMs: 2000, revealMs: 50, dealerMs: 50, payMs: 300 }, { rounds: 4, pickMs: 4000, openMs: 300, payMs: 300 }, {}, { rounds: 2, pickMs: 4000, showMs: 300 }][which]!;
  if (n < 30) return {};
  const lists: Record<string, unknown>[][] = [
    [
      {}, { spins: 3 }, { spins: 9, ante: 7 }, { add: 1 }, { sparks: 1 }, { sparks: 5, finish: 5 }, { finish: 1, ante: 1 },
      { betMs: 2500, spinMs: 0, revealMs: 0, payMs: 0 }, { spins: 4, ante: 1000000, revealMs: 5000 }, { spins: 6, add: 1, sparks: 2, betMs: 900 },
      { long: 1 }, { long: 0 }, { long: 1, spins: 9, sparks: 5, finish: 5 }, { long: 1, add: 1, spinMs: 0, revealMs: 0 },
    ],
    [
      {}, { ante: 2 }, { ante: 100000, sparks: 5 }, { sparkCard: 0 }, { sparks: 1 }, { pickMs: 2000, openMs: 0, turnMs: 0, payMs: 0 },
      { openMs: 1337, turnMs: 1001, payMs: 999 }, { sparkCard: 0, sparks: 2, ante: 33 }, { pickMs: 700, turnMs: 3 }, { sparks: 0 },
    ],
    [
      {}, { rounds: 1 }, { rounds: 3, ante: 1 }, { rounds: 9, sparks: 5, finish: 5 }, { finish: 1 }, { marks: 0 }, { sparks: 1, ante: 100000 },
      { betMs: 2000, openMs: 0, rollMs: 0, payMs: 0 }, { rounds: 5, rollMs: 777, openMs: 13, payMs: 1 }, { rounds: 2, finish: 3 }, { sparks: 0 },
    ],
    [
      {}, { hands: 3 }, { hands: 10 }, { cap: 1 }, { cap: 9, hands: 7 }, { push: 0 }, { hands: 5, cap: 3 },
      { dealMs: 0, decideMs: 2000, againMs: 900, revealMs: 0, dealerMs: 0, payMs: 0 }, { hands: 4, push: 0, cap: 2, revealMs: 777, dealerMs: 13 },
    ],
    // Sprint: every lever the chain takes (it fixes purse 1, clash 0 and paid 2).
    [
      {}, {}, { kick: 0 }, { kick: 8, floorLo: 9, floorHi: 16 }, { floorLo: 0, floorHi: 0 }, { floorLo: 12, floorHi: 3 }, { places: 1 }, { places: 2, ante: 7 },
      { rounds: 4, finish: 6, early: 3 }, { rounds: 5, ante: 100000 }, { finish: 1 }, { pickMs: 2000, openMs: 0, payMs: 0 }, { openMs: 1337, payMs: 999, ante: 2 },
      { paid: 2, purse: 1, clash: 0 }, { floorLo: 1, floorHi: 1 }, { rounds: 7, kick: 2, floorLo: 4, floorHi: 6 },
    ],
    [
      {}, { hi: 16 }, { hi: 36, lo: 4 }, { finish: 3 }, { finish: 1, ante: 1 }, { ante: 100000, finish: 5 }, { top: 9, rounds: 9, hi: 40 },
      { top: 2, rounds: 2, hi: 3 }, { rounds: 1 }, { lo: 7, hi: 7 }, { lo: 0, hi: 0 }, { askMs: 2000, pourMs: 0, payMs: 0 }, { pourMs: 1337, payMs: 13, ante: 7 },
    ],
    [
      {}, {}, { rounds: 1 }, { rounds: 12, finish: 5 }, { finish: 1 }, { levels: 2, out: [1, 1] }, { levels: 9, out: [1, 1, 1, 1, 1, 1, 1, 1, 1] },
      { light: 1 }, { light: 7, rounds: 3 }, { light: 100000, finish: 5 }, { out: [0, 0, 0, 0, 0, 1] }, { out: [1, 0, 0, 0, 0, 0] },
      { pickMs: 2000, showMs: 0 }, { levels: 3, out: [2, 1, 0], showMs: 777, pickMs: 100 },
    ],
  ];
  return pickOf(lists[which]!, rng);
}

function specFor(index: number, which: number, n: number): Spec {
  const { game, from } = GAMES[which]!;
  const rng = seededRng(Math.imul(index + 1, 0x9e3779b1));
  // Sprint, The Well and Hold the Line seat six at most; the other tables' draws are as they were.
  const seats = which >= SPRINT ? (n < 2 ? 3 + n : n < 30 ? 6 : 2 + rng.int(5)) : n < 2 ? 3 + n : n < 30 ? 8 : 2 + rng.int(7);
  const options = optionsFor(which, n, rng);
  // The presets the table's own strategy file names, less the slow ones in most heats. Hold the Line's are all quick.
  const quick = from.presets!.filter((d) => which === HOLD || !['calc', 'house', 'reader', 'pair'].includes(d.preset) || (which === 0 && d.preset === 'house'));
  const all = from.presets!.filter((d) => d.preset !== 'pair');
  const kind = n % 4;
  const pool = kind === 3 && n % 20 === 3 ? all : quick;
  const field = (kind === 0 ? [...pool] : Array.from({ length: seats }, () => pickOf(pool, rng))).map((d) => ({ ...d, game: game.id }));
  return {
    index, n, game, seed: (Math.imul(index, 0x85ebca6b) + 17) | 0, seats, field,
    timing: kind === 0 || rng.int(3) === 0 ? [ROULETTE_TIMING, DT_TIMING, CRAPS_TIMING, BJ_TIMING, SPRINT_TIMING, WELL_TIMING, HOLD_TIMING][which] : undefined,
    options,
    buyIn: n % 5 === 4 ? '1000000000000000000' : '0',
    inject: n % 3 === 2 ? 0.1 : 0,
    away: n % 4 === 2,
    delaySeeds: n % 6 === 1,
  };
}

/** One thing a seat should not be able to do, or now and then something it may. */
function injected(heat: Heat<any, any>, rng: Rng, seats: number): { seat: number; action: Action } {
  const seat = rng.int(seats);
  if (heat.game.id === 'skill-roulette') {
    const spot = pickOf(SPOTS, rng).id;
    switch (rng.int(12)) {
      case 0: return { seat, action: { type: 'nowhere', worth: 1 } };
      case 1: return { seat, action: { type: spot } };
      case 2: return { seat, action: { type: spot, worth: 0 } };
      case 3: return { seat, action: { type: spot, worth: 1 + rng.int(9), extra: true } };
      case 4: return { seat, action: { type: spot, worth: 10 } };
      case 5: return { seat: 99, action: { type: spot, worth: 1 } };
      case 6: return { seat, action: { type: 'undo' } };
      case 7: return { seat, action: { type: spot, worth: 'two' } };
      case 8: return { seat, action: { type: 'six-3', worth: 1 + rng.int(9) } };
      default: return { seat, action: { type: spot, worth: 1 + rng.int(9) } };
    }
  }
  if (heat.game.id === 'skill-dragon-tiger') {
    const play = `${rng.int(2) === 0 ? 'd' : 't'}${1 + rng.int(8)}`;
    switch (rng.int(10)) {
      case 0: return { seat, action: { type: 'd9' } };
      case 1: return { seat, action: { type: 'x1' } };
      case 2: return { seat, action: { type: 'd0' } };
      case 3: return { seat, action: { type: play, extra: 1 } };
      case 4: return { seat: 99, action: { type: play } };
      case 5: return { seat, action: { type: 'undo' } };
      case 6: return { seat, action: { type: 'dragon' } };
      default: return { seat, action: { type: play } };
    }
  }
  if (heat.game.id === 'skill-sprint') {
    const card = `c${1 + rng.int(8)}`;
    switch (rng.int(12)) {
      case 0: return { seat, action: { type: 'c9' } };
      // A burn: what is played for a seat that seals and stays silent on the chain.
      case 6: case 7: return { seat, action: { type: 'burn' } };
      case 1: return { seat, action: { type: 'c0' } };
      case 2: return { seat, action: { type: 'd3' } };
      case 3: return { seat, action: { type: card, extra: 1 } };
      case 4: return { seat: 99, action: { type: card } };
      case 5: return { seat, action: { type: 'undo' } };
      default: return { seat, action: { type: card } };
    }
  }
  if (heat.game.id === 'skill-the-well') {
    switch (rng.int(12)) {
      case 0: return { seat, action: { type: 'a0' } };
      case 1: return { seat, action: { type: 'a8' } };
      case 2: return { seat, action: { type: `a${1 + rng.int(7)}`, extra: 1 } };
      case 3: return { seat: 99, action: { type: 'a1' } };
      case 4: return { seat, action: { type: 'undo' } };
      case 5: return { seat, action: { type: 'spill', bucket: 7 } };
      case 6: case 7: return { seat, action: { type: 'spill' } };
      default: return { seat, action: { type: `a${1 + rng.int(9)}` } };
    }
  }
  if (heat.game.id === 'skill-hold-the-line') {
    const depth = `d${1 + rng.int(6)}`;
    switch (rng.int(12)) {
      case 0: return { seat, action: { type: 'd7' } };
      case 1: return { seat, action: { type: 'd0' } };
      case 2: return { seat, action: { type: 'undo' } };
      case 3: return { seat, action: { type: depth, extra: 1 } };
      case 4: return { seat: 99, action: { type: depth } };
      case 5: return { seat, action: { type: 'deep' } };
      case 6: return { seat, action: { type: 'd9' } };
      default: return { seat, action: { type: depth } };
    }
  }
  if (heat.game.id === 'skill-blackjack') {
    switch (rng.int(10)) {
      case 0: return { seat, action: { type: 'double' } };
      case 1: return { seat, action: { type: `hit-${1 + rng.int(6)}`, extra: 1 } };
      case 2: return { seat: 99, action: { type: 'stand-1' } };
      case 3: return { seat, action: { type: 'undo' } };
      case 4: return { seat, action: { type: 'dealer' } };
      case 5: return { seat, action: { type: `dealer-${rng.int(12)}` } };
      case 6: return { seat, action: { type: `stand-${1 + rng.int(10)}` } };
      case 7: return { seat, action: { type: 'stand' } };
      case 8: return { seat, action: { type: `hit-0${1 + rng.int(6)}` } };
      default: return { seat, action: { type: `hit-${1 + rng.int(6)}` } };
    }
  }
  const choice = pickOf(CHOICE_IDS, rng);
  switch (rng.int(10)) {
    case 0: return { seat, action: { type: 'y7' } };
    case 1: return { seat, action: { type: 'nowhere' } };
    case 2: return { seat, action: { type: choice, extra: true } };
    case 3: return { seat, action: { type: choice, amount: 5 } };
    case 4: return { seat: 99, action: { type: choice } };
    case 5: return { seat, action: { type: 'undo' } };
    default: return { seat, action: { type: choice } };
  }
}

function playRecorded(spec: Spec) {
  const id = spec.buyIn === '0' ? `skill-${spec.index}` : String(5000 + spec.index);
  const local = localSeeds(spec.seed);
  const released = new Set<number>();
  const seeds: SeedSource = spec.delaySeeds ? { init: () => local.init(), round: (r) => (released.has(r) ? local.round(r) : null) } : local;
  const config: HeatConfig = { game: spec.game.id, seats: spec.seats, buyIn: spec.buyIn, payoutBps: payoutFor(spec.game, spec.seats), room: null, options: spec.options };
  const heat = new Heat(spec.game, { id, config, seeds });
  const anyAction: Action = spec.game.id === 'skill-roulette' ? { type: 'day', worth: 1 } : spec.game.id === 'skill-dragon-tiger' ? { type: 'd1' } : spec.game.id === 'skill-blackjack' ? { type: 'stand-1' } : spec.game.id === 'skill-sprint' ? { type: 'c1' } : spec.game.id === 'skill-the-well' ? { type: 'a1' } : spec.game.id === 'skill-hold-the-line' ? { type: 'd1' } : { type: 'pass' };
  const bots = new Bots(heat, spec.timing);
  const rng = seededRng(spec.seed ^ 0x1234567);
  const inputs: unknown[][] = [];
  const full: unknown[] = [];
  let events: HeatEvent[] = [];
  let roll = new Uint8Array(32);
  const counts = { inputs: 0, events: 0, refusals: 0, views: 0 };
  heat.on((e) => events.push(e));

  const join = (init: SeatInit): void => {
    const got = heat.join(init);
    const result = typeof got === 'number' ? got : got.refused;
    inputs.push(['j', { name: init.name, bot: init.bot ?? false, ...(init.key === undefined ? {} : { key: init.key }), ...(init.paid ? { paid: init.paid } : {}) }, result]);
  };
  for (let seat = 0; seat < spec.seats; seat++) {
    const doc = spec.field[seat % spec.field.length]!;
    const name = `${doc.preset} ${seat + 1}`;
    const key = `0xkey${spec.index}s${seat}`;
    // Every third seat of a staked heat is a player; the rest are house seats with receipts.
    if (spec.buyIn === '0') join({ name, bot: true });
    else if (seat % 3 === 0) join({ name, bot: false, key });
    else join({ name, bot: true, key, paid: { heat: id, key, buyIn: spec.buyIn, seat, ref: `0xref${seat}` } });
    bots.addStrategy(seat, doc, seededRng(Math.imul(spec.seed, 0x9e3779b1) + seat));
  }
  join({ name: 'late', bot: false });
  const seats = heat.config.seats;
  const payoutBps = heat.config.payoutBps;

  const act0 = heat.act.bind(heat);
  const tick0 = heat.tick.bind(heat);
  const live0 = heat.setLive.bind(heat);
  let depth = 0;
  let last = 0;
  const record = (input: unknown[], at: number): void => {
    const state = (heat as any).run.state;
    const views: unknown[] = [];
    for (let seat = 0; seat < seats; seat++) views.push(heat.view(seat, at));
    views.push(heat.view(null, at));
    const viewers: (number | null)[] = [...views.keys()].map((seat) => (seat < seats ? seat : null));
    const acts = events.filter((e) => e.t === 'action').map((e) => viewers.map((viewer) => actionCue(e as Extract<HeatEvent, { t: 'action' }>, viewer)));
    const out = { e: events.map((e) => eventJson(e, payoutBps)), s: state, c: heat.scores, v: views, k: acts };
    const digest = hash(canon(out));
    roll = keccak_256(Uint8Array.of(...roll, ...digest));
    counts.inputs++;
    counts.events += events.length;
    counts.views += views.length;
    inputs.push([...input, bytesToHex(digest).slice(2, 8)]);
    if (isFull(spec.n)) full.push({ e: out.e, s: out.s, c: out.c, ...(process.env.FULL_VIEWS ? { v: out.v } : {}) });
    events = [];
  };
  heat.act = (seat, action, now) => {
    if (depth > 0) return act0(seat, action, now);
    depth++;
    const refusal = act0(seat, action, now);
    depth--;
    if (refusal) counts.refusals++;
    record(['a', seat, now, action, refusal ? refusal.refused : null], now);
    return refusal;
  };
  heat.tick = (now) => {
    if (depth > 0) return tick0(now);
    depth++;
    tick0(now);
    depth--;
    if (events.length > 0) record(['t', now], now);
  };
  heat.setLive = (seat, live, now) => {
    depth++;
    live0(seat, live, now);
    depth--;
    record(['l', seat, live ? 1 : 0, now ?? null, now ?? last], now ?? last);
  };

  events = [];
  heat.start(0);
  record(['s', 0], 0);
  for (let guard = 0; guard < 1_000_000; guard++) {
    if (heat.status === 'seed') {
      const round = (heat as any).run.seedNeeded() as number;
      if (spec.inject > 0) heat.act(rng.int(seats), anyAction, last + 5);
      released.add(round);
      inputs.push(['seed', round, local.round(round)]);
      last += 40 + rng.int(1500);
      heat.tick(last);
      continue;
    }
    const at = Math.min(heat.nextAt(), bots.nextAt());
    if (at === Infinity) break;
    if (spec.inject > 0 && rng.next() < spec.inject) {
      const { seat, action } = injected(heat, rng, seats);
      const back = rng.int(12) === 0;
      const when = back ? Math.max(0, last - 1 - rng.int(400)) : last + rng.int(at - last + 1);
      heat.act(seat, action, when);
      if (!back) last = when;
      continue;
    }
    if (spec.away && rng.int(25) === 0) {
      const seat = rng.int(seats);
      heat.setLive(seat, rng.int(2) === 0, rng.int(4) === 0 ? undefined : last);
      continue;
    }
    bots.run(at);
    heat.tick(at);
    last = at;
  }
  bots.close();
  if (!heat.result) throw new Error(`heat ${spec.index} did not finish`);
  if (spec.inject > 0) {
    heat.act(0, anyAction, last + 10);
    heat.tick(last + 20);
  }
  const r = heat.result;
  const replayed = replay(r.log, spec.game);
  if (canon(replayed.scores) !== canon(r.scores)) throw new Error('the TypeScript replay disagrees with its own heat');
  const stake = spec.buyIn === '0' ? UNIT : BigInt(spec.buyIn);
  const total = stake * BigInt(seats);
  const pool = total - (total * RAKE_BPS) / 10000n;
  // Sprint has no tie round: a level paid place is settled by a draw, kept in `order`.
  const state = (heat as any).run.state as { kit?: { tie: number[] | null }; order?: number[] };
  const vector = {
    index: spec.index, id, master: String(spec.seed), delaySeeds: spec.delaySeeds, quick: false, config,
    inputs,
    roll: bytesToHex(roll),
    scores: r.scores, ranks: r.ranks, places: r.places,
    shares: shareFractions(r.places, payoutBps, r.shares),
    logHash: r.logHash, scoresHash: r.scoresHash, settleScores: r.settleScores,
    roundScores: replayed.roundScores,
    pool: pool.toString(),
    payouts: payouts(r.places, payoutBps, pool).map(String),
    ...(isFull(spec.n) ? { full, log: r.log } : {}),
  };
  return { vector, counts, tie: state.kit ? state.kit.tie !== null : (state.order ?? []).some((k) => k > 0) };
}

mkdirSync(OUT, { recursive: true });
const GROUP = process.env.TABLE === 'the-well' ? 'well' : (process.env.GROUP ?? process.env.NAME ?? null);
const ONLY = process.env.ONLY === undefined ? null : Number(process.env.ONLY);
for (const { file, tables, paid: paidOf } of FILES) {
  if (GROUP !== null && GROUP !== file) continue;
  if (ONLY !== null && !tables.some((t) => t.which === ONLY)) continue;
  if (paidOf.length > 0) {
    const paid: Record<string, Record<string, number[]>> = {};
    for (const { game } of paidOf.map((w) => GAMES[w]!)) {
      const bySeats: Record<string, number[]> = {};
      for (let seats = game.seats.min; seats <= game.seats.max; seats++) bySeats[String(seats)] = payoutFor(game, seats);
      paid[game.id] = bySeats;
    }
    writeFileSync(new URL(`${file}-paid.json`, OUT), `${JSON.stringify(paid, null, 1)}\n`);
  }
  const lines: string[] = [];
  const totals = { heats: 0, inputs: 0, events: 0, refusals: 0, views: 0, ties: 0 };
  for (const { which, heats, first } of tables) {
    if (ONLY !== null && which !== ONLY) continue;
    for (let n = 0; n < heats; n++) {
      const { vector, counts, tie } = playRecorded(specFor(first + n, which, n));
      lines.push(JSON.stringify(vector, fractions));
      totals.heats++;
      totals.inputs += counts.inputs;
      totals.events += counts.events;
      totals.refusals += counts.refusals;
      totals.views += counts.views;
      if (tie) totals.ties++;
    }
  }
  writeFileSync(new URL(`${file}.jsonl`, OUT), `${lines.join('\n')}\n`);
  writeFileSync(new URL(`${file}-counts.json`, OUT), `${JSON.stringify(totals, null, 1)}\n`);
  console.log(file, JSON.stringify(totals));
}

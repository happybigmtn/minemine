// Plays heats on the TypeScript engine and writes what the Rust port must reproduce: the ordered
// inputs to each heat and a digest of everything the heat showed after each one.
import { mkdirSync, writeFileSync } from 'node:fs';
import { keccak_256 } from '@noble/hashes/sha3.js';
import type { Action, AnyGame, HeatConfig, Rng, StrategyDoc } from '../../../app/platform/core/src/api.ts';
import { type BotTiming, Bots } from '../../../app/platform/core/src/bots.ts';
import { bytesToHex, keccak } from '../../../app/platform/core/src/hash.ts';
import { Heat, type HeatEvent, type SeatInit, actionCue } from '../../../app/platform/core/src/heat.ts';
import { canonical, decodeLog, encodeLog, replay } from '../../../app/platform/core/src/log.ts';
import { payoutFor, payoutShares, payouts, rank, scoresHash, settleScores, settleScoresHash } from '../../../app/platform/core/src/rank.ts';
import { type SeedSource, deriveRoundSeed, localSeeds, rngFromSeed, seededRng } from '../../../app/platform/core/src/rng.ts';
import { playHeat } from '../../../app/platform/core/src/sim.ts';
import { highCard } from '../../../app/platform/core/test/high-card.ts';
import { SPOTS } from '../../../app/games/roulette/src/board.ts';
import { roulette } from '../../../app/games/roulette/src/game.ts';
import { HOUSE_MIX, HOUSE_TIMING, PRESETS } from '../../../app/games/roulette/src/strategies.ts';
import { highlow } from '../../../app/platform/shell/src/games/highlow/game.ts';
import { craps } from '../../../app/games/craps/src/game.ts';
import { HOUSE_TIMING as CRAPS_HOUSE_TIMING } from '../../../app/games/craps/src/strategies.ts';
import { dragonTiger } from '../../../app/games/dragon-tiger/src/game.ts';
import { HOUSE_TIMING as DT_HOUSE_TIMING } from '../../../app/games/dragon-tiger/src/strategy.ts';
import { dreamCatcher } from '../../../app/games/dream-catcher/src/game.ts';

import { pathToFileURL } from 'node:url';

const OUT = process.env.OUT ? pathToFileURL(`${process.env.OUT}/`) : new URL('../vectors/', import.meta.url);
const HEATS = Number(process.env.HEATS ?? 640);
/** Heats of High Card, the engine's reference game, after the Roulette heats: sealed phases and early ends. */
const HIGH_CARD_HEATS = Number(process.env.HIGH_CARD_HEATS ?? 160);
/** High Card with the `ready` rule, as platform/core/scripts/same-everywhere.ts builds it. */
const quickCard: AnyGame = { ...highCard, ready: (s: any, seat: number) => s.picks[seat] !== null, paid: () => 2 };
const BOT_HEATS = Number(process.env.BOT_HEATS ?? 300);
/** Heats of High or Low, the app's Play Now game, after the High Card heats. */
const HIGHLOW_HEATS = Number(process.env.HIGHLOW_HEATS ?? 240);
const HL_FROM = HEATS + HIGH_CARD_HEATS;
/** Heats of Social Craps, after the High or Low heats. */
const CRAPS_HEATS = Number(process.env.CRAPS_HEATS ?? 240);
const CR_FROM = HL_FROM + HIGHLOW_HEATS;
/** Heats of Dragon Tiger, after the Craps heats. */
const DT_HEATS = Number(process.env.DT_HEATS ?? 240);
const DT_FROM = CR_FROM + CRAPS_HEATS;
/** Heats of Dream Catcher, after the Dragon Tiger heats. */
const DC_HEATS = Number(process.env.DC_HEATS ?? 240);
const DC_FROM = DT_FROM + DT_HEATS;
const END = DC_FROM + DC_HEATS;
const FULL = new Set([0, 1, 2, 3, HEATS, HEATS + 1, HL_FROM, HL_FROM + 1, CR_FROM, CR_FROM + 1, DT_FROM, DT_FROM + 1, DC_FROM, DC_FROM + 1]);
const RAKE_BPS = 200n;
const UNIT = 10n ** 18n;

/**
 * Canonical JSON that leaves out undefined keys and refuses a number the chain could not hold. A
 * fraction (a game's display value, never a score) is written as the chain carries it: its value
 * in millionths, rounded half up, under `ppm` (`docs/build/GAMES.md`, "A fraction in a view or a
 * cue").
 */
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

/** A JSON.stringify replacer that writes a fraction as `canon` does, for the vectors written out in full. */
const fractions = (_: string, v: unknown): unknown =>
  typeof v === 'number' && Number.isFinite(v) && !Number.isInteger(v) && Math.abs(v) < 1e6 ? { ppm: Math.round(v * 1e6) } : v;

const utf8 = new TextEncoder();
const hash = (text: string): Uint8Array => keccak_256(utf8.encode(text));

/** Shares as exact fractions [basis points, tie size], checked against the engine's own numbers. */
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
  game: AnyGame;
  quick: boolean;
  seed: number;
  seats: number;
  joined: number;
  field: StrategyDoc[];
  timing?: Partial<BotTiming>;
  options: Record<string, unknown>;
  payoutBps: number[] | null;
  scheme?: HeatConfig['scheme'];
  buyIn: string;
  inject: number;
  away: boolean;
  delaySeeds: boolean;
}

const pickOf = <V>(items: readonly V[], rng: Rng): V => items[rng.int(items.length)]!;

function highCardSpec(index: number): Spec {
  const rng = seededRng(Math.imul(index + 1, 0x9e3779b1));
  const quick = index % 2 === 0;
  const seats = FULL.has(index) ? 3 : 2 + rng.int(7);
  const options = [{}, { sealed: false }, { rounds: 3, pickMs: 2000, showMs: 0 }, { max: 4, finale: 0 }, { rounds: 2 }][FULL.has(index) ? 4 : rng.int(5)]!;
  return {
    index, game: quick ? quickCard : highCard, quick, seed: (Math.imul(index, 0x85ebca6b) + 17) | 0, seats, joined: seats,
    field: [...highCard.presets], options, payoutBps: null,
    buyIn: index % 5 === 4 ? '1000000000000000000' : '0',
    inject: index % 3 === 2 ? 0.1 : 0,
    away: index % 4 === 2,
    delaySeeds: index % 6 === 1,
  };
}

function highLowSpec(index: number): Spec {
  const rng = seededRng(Math.imul(index + 1, 0x9e3779b1));
  const seats = FULL.has(index) ? 3 : 2 + rng.int(7);
  const options = [{}, { rounds: 3, pickMs: 2000, showMs: 500 }, { pot: 7 }, { rounds: 1 }, { rounds: 12, pot: 1000 }, { rounds: 2 }][FULL.has(index) ? 5 : rng.int(6)]!;
  const kind = index % 3;
  const field = kind === 0 ? [...highlow.presets] : Array.from({ length: seats }, () => pickOf(highlow.presets, rng));
  return {
    index, game: highlow, quick: false, seed: (Math.imul(index, 0x85ebca6b) + 17) | 0, seats, joined: seats,
    field, options, payoutBps: null,
    buyIn: index % 5 === 4 ? '1000000000000000000' : '0',
    inject: index % 3 === 2 ? 0.1 : 0,
    away: index % 4 === 2,
    delaySeeds: index % 6 === 1,
  };
}

function crapsSpec(index: number): Spec {
  const rng = seededRng(Math.imul(index + 1, 0x9e3779b1));
  const seats = FULL.has(index) ? 3 : index < CR_FROM + 40 ? 8 : 2 + rng.int(7);
  // The shipped rules, short phases, every board, more chips, no carry, no bonus, set antes, and
  // throw times whose 70% the TypeScript rounds as a float (45, 335: see chain/craps/src/jsnum.rs).
  const options = [
    {}, {}, {}, { rolls: 3, betMs: 2000, throwMs: 45, payMs: 500 }, { board: 'hilo', chips: 3 }, { board: 'nine', chips: 2, solo: 1 },
    { carry: false, rolls: 4 }, { rolls: 3, antes: [100, 1, 10000], throwMs: 335 }, { board: 'wide', throwMs: 0, payMs: 0 },
    { board: 'pairs', solo: 5, rolls: 2 }, { rolls: 1 }, { board: 'five', chips: 2, throwMs: 165 }, { board: 'place', carry: false },
  ][FULL.has(index) ? 3 : rng.int(13)]!;
  const kind = index % 3;
  const presets = craps.presets!.filter((d) => d.preset !== 'pair' || kind === 2);
  const field = kind === 0 ? [...craps.presets!] : Array.from({ length: seats }, () => pickOf(presets, rng));
  return {
    index, game: craps, quick: false, seed: (Math.imul(index, 0x85ebca6b) + 17) | 0, seats, joined: seats,
    field, timing: kind === 0 || rng.int(3) === 0 ? CRAPS_HOUSE_TIMING : undefined, options, payoutBps: null,
    buyIn: index % 5 === 4 ? '1000000000000000000' : '0',
    inject: index % 3 === 2 ? 0.08 : 0,
    away: index % 4 === 2,
    delaySeeds: index % 6 === 1,
  };
}

function dragonTigerSpec(index: number): Spec {
  const rng = seededRng(Math.imul(index + 1, 0x9e3779b1));
  const seats = FULL.has(index) ? 3 : index < DT_FROM + 40 ? 8 : 2 + rng.int(7);
  // The shipped rules, short and odd phase lengths, long shots paid more, a short shoe of many
  // rounds (deep into it, with ties), no deal again on a tie, other weights and chips.
  const options = [
    {}, {}, {}, { rounds: 3, pickMs: 2000, openMs: 500, tigerMs: 700, againMs: 300, payoutMs: 500 },
    { longShotTimes: 3, burnEdge: 0 }, { decks: 2, rounds: 24, burnEdge: 0 }, { tieAgain: 0, burnEdge: 0, decks: 2 },
    { rounds: 3, weights: [1, 3, 2] }, { rounds: 3, weights: [2, 4, 6], chips: 1000 }, { openMs: 0, tigerMs: 0, againMs: 0, payoutMs: 0 },
    { rounds: 1 }, { openMs: 1337, againMs: 777, tigerMs: 1001, payoutMs: 999, longShotRanks: 5, longShotTimes: 5 },
  ][FULL.has(index) ? 3 : rng.int(12)]!;
  const kind = index % 3;
  const field = kind === 0 ? [...dragonTiger.presets!] : Array.from({ length: seats }, () => pickOf(dragonTiger.presets!, rng));
  return {
    index, game: dragonTiger, quick: false, seed: (Math.imul(index, 0x85ebca6b) + 17) | 0, seats, joined: seats,
    field, timing: kind === 0 || rng.int(3) === 0 ? DT_HOUSE_TIMING : undefined, options, payoutBps: null,
    buyIn: index % 5 === 4 ? '1000000000000000000' : '0',
    inject: index % 3 === 2 ? 0.1 : 0,
    away: index % 4 === 2,
    delaySeeds: index % 6 === 1,
  };
}

function dreamCatcherSpec(index: number): Spec {
  const rng = seededRng(Math.imul(index + 1, 0x9e3779b1));
  const seats = FULL.has(index) ? 3 : index < DC_FROM + 40 ? 8 : 2 + rng.int(7);
  // The shipped wheel, short phases, the `alone` contest, other faces and wheels (whose ring the
  // TypeScript lays out in doubles), no multipliers and no carry, long chains, none, other counts.
  const options = [
    {}, {}, {}, { rounds: 3, pickMs: 2000, spinMs: 900, respinMs: 500, payMs: 500 }, { contest: 'alone', alone: 250 },
    { faces: [1, 3, 7], panes: [5, 3, 1] }, { multis: [], carry: false }, { multis: [2, 5, 10, 7], maxChain: 4 }, { maxChain: 0 },
    { rounds: 5 }, { spinMs: 0, respinMs: 0, payMs: 0 }, { faces: [2, 4, 6, 8, 10, 12], panes: [13, 11, 7, 5, 3, 1], multis: [3, 3, 9] }, { rounds: 1 },
  ][FULL.has(index) ? 3 : rng.int(13)]!;
  const kind = index % 3;
  const field = kind === 0 ? [...dreamCatcher.presets!] : Array.from({ length: seats }, () => pickOf(dreamCatcher.presets!, rng));
  return {
    index, game: dreamCatcher, quick: false, seed: (Math.imul(index, 0x85ebca6b) + 17) | 0, seats, joined: seats,
    field, timing: undefined, options, payoutBps: null,
    buyIn: index % 5 === 4 ? '1000000000000000000' : '0',
    inject: index % 3 === 2 ? 0.1 : 0,
    away: index % 4 === 2,
    delaySeeds: index % 6 === 1,
  };
}

function specFor(index: number): Spec {
  if (index >= DC_FROM) return dreamCatcherSpec(index);
  if (index >= DT_FROM) return dragonTigerSpec(index);
  if (index >= CR_FROM) return crapsSpec(index);
  if (index >= HL_FROM) return highLowSpec(index);
  if (index >= HEATS) return highCardSpec(index);
  const rng = seededRng(Math.imul(index + 1, 0x9e3779b1));
  // The first four are small and written out in full, so a mismatch can be read, not only detected.
  const seats = FULL.has(index) ? 2 + (index % 3) : index < 60 ? 8 : 2 + rng.int(7);
  const kind = index % 4;
  const field = kind === 0 ? [...HOUSE_MIX] : kind === 1 ? [...PRESETS] : Array.from({ length: seats }, () => pickOf(PRESETS, rng));
  const options: Record<string, unknown> = FULL.has(index) ? { spins: 2, mult: [1, 2] } : {};
  if (index >= 60) {
    const roll = rng.int(10);
    if (roll === 0) Object.assign(options, { spins: 3, mult: [1, 2, 5] });
    if (roll === 1) options.share = 'none';
    if (roll === 2) Object.assign(options, { cap: 100 });
    if (roll === 3) Object.assign(options, { allowance: 900, chip: 300 });
    if (roll === 4) Object.assign(options, { cap: 500 });
    if (roll === 5) Object.assign(options, { betMs: 2500, spinMs: 0, payMs: 0, spins: 4, mult: [1, 1, 1, 7] });
    if (roll === 6) Object.assign(options, { chip: 50, allowance: 1500 });
    if (roll === 7) Object.assign(options, { spins: 1, mult: [4] });
    if (roll === 8) Object.assign(options, { allowance: 2000, chip: 100, cap: 300, betMs: 6000 });
  }
  const joined = index % 37 === 5 && seats > 2 ? 2 + rng.int(seats - 2) : seats;
  let payoutBps: number[] | null = null;
  const p = rng.int(6);
  if (index >= 60 && p === 0) payoutBps = [10000];
  if (index >= 60 && p === 1 && joined >= 2) payoutBps = [7000, 2000];
  if (index >= 60 && p === 2 && joined >= 4) payoutBps = [4000, 3000, 2000, 1000];
  const schemes: HeatConfig['scheme'][] = [undefined, undefined, undefined, 'places', 'byScore', 'lastPlacePays'];
  return {
    index, game: roulette, quick: false, seed: (Math.imul(index, 0x85ebca6b) + 17) | 0, seats, joined, field,
    timing: kind === 0 || rng.int(3) === 0 ? HOUSE_TIMING : undefined,
    options, payoutBps,
    scheme: index >= 60 ? pickOf(schemes, rng) : undefined,
    buyIn: index % 5 === 4 ? '1000000000000000000' : '0',
    inject: index % 3 === 2 ? 0.06 : 0,
    away: index % 7 === 3,
    delaySeeds: index % 6 === 1,
  };
}

/** One thing a seat should not be able to do, or now and then something it may. */
function injected(heat: Heat<any, any>, rng: Rng, seats: number): { seat: number; action: Action } {
  if (heat.game.id === 'high-card') {
    const max = (heat.config.options as { max: number }).max;
    const seat = rng.int(seats);
    switch (rng.int(8)) {
      case 0: return { seat, action: { type: 'pick', n: 0 } };
      case 1: return { seat, action: { type: 'pick', n: max + 1 } };
      case 2: return { seat, action: { type: 'pick' } };
      case 3: return { seat, action: { type: 'bet', n: 1 } };
      case 4: return { seat: 99, action: { type: 'pick', n: 1 } };
      case 5: return { seat, action: { type: 'pick', n: 1, extra: 'x' } };
      default: return { seat, action: { type: 'pick', n: 1 + rng.int(max) } };
    }
  }
  if (heat.game.id === 'highlow') {
    const seat = rng.int(seats);
    switch (rng.int(9)) {
      case 0: return { seat, action: { type: 'double' } };
      case 1: return { seat, action: { type: 'fold' } };
      case 2: return { seat: 99, action: { type: 'high' } };
      case 3: return { seat, action: { type: 'high', n: 1 } };
      case 4: return { seat, action: { type: 'pick' } };
      case 5: return { seat, action: { type: 'low' } };
      default: return { seat, action: { type: 'high' } };
    }
  }
  if (heat.game.id === 'dream-catcher') {
    const seat = rng.int(seats);
    switch (rng.int(8)) {
      case 0: return { seat, action: { type: 'pick-7' } };
      case 1: return { seat: 99, action: { type: 'pick-1' } };
      case 2: return { seat, action: { type: 'pick-2', extra: 1 } };
      case 3: return { seat, action: { type: 'spin' } };
      case 4: return { seat, action: { type: 'pick-40' } };
      default: return { seat, action: { type: 'pick-1' } };
    }
  }
  if (heat.game.id === 'dragon-tiger') {
    const seat = rng.int(seats);
    switch (rng.int(8)) {
      case 0: return { seat, action: { type: 'tie' } };
      case 1: return { seat: 99, action: { type: 'dragon' } };
      case 2: return { seat, action: { type: 'tiger', extra: 1 } };
      case 3: return { seat, action: { type: 'pick' } };
      case 4: return { seat, action: { type: 'dragon' } };
      default: return { seat, action: { type: 'tiger' } };
    }
  }
  if (heat.game.id === 'craps') {
    const seat = rng.int(seats);
    const spot = `n${2 + rng.int(11)}`;
    switch (rng.int(9)) {
      case 0: return { seat, action: { type: 'nowhere' } };
      case 1: return { seat, action: { type: 'bet', target: spot } };
      case 2: return { seat: 99, action: { type: spot } };
      case 3: return { seat, action: { type: spot, extra: true } };
      case 4: return { seat, action: { type: spot, amount: 5 } };
      default: return { seat, action: { type: spot } };
    }
  }
  const spot = pickOf(SPOTS, rng).id;
  const seat = rng.int(seats);
  switch (rng.int(12)) {
    case 0: return { seat, action: { type: 'nowhere' } };
    case 1: return { seat, action: { type: 'bet', target: spot, amount: 100 } };
    case 2: return { seat, action: { type: 'fold' } };
    case 3: return { seat, action: { type: spot, extra: true } };
    case 4: return { seat, action: { type: spot, amount: 5 } };
    case 5: return { seat: 99, action: { type: spot } };
    case 6: return { seat, action: { type: 'undo' } };
    default: return { seat, action: { type: spot } };
  }
}

function playRecorded(spec: Spec) {
  const id = spec.buyIn === '0' ? `vec-${spec.index}` : String(1000 + spec.index);
  const local = localSeeds(spec.seed);
  const released = new Set<number>();
  const seeds: SeedSource = spec.delaySeeds ? { init: () => local.init(), round: (r) => (released.has(r) ? local.round(r) : null) } : local;
  const config: HeatConfig = {
    game: spec.game.id, seats: spec.seats, buyIn: spec.buyIn, payoutBps: spec.payoutBps ?? payoutFor(spec.game, spec.seats), room: null, options: spec.options,
    ...(spec.scheme ? { scheme: spec.scheme } : {}),
  };
  const heat = new Heat(spec.game, { id, config, seeds });
  const anyAction: Action = spec.game.id === 'roulette' ? { type: 'day' } : spec.game.id === 'highlow' ? { type: 'high' } : spec.game.id === 'craps' ? { type: 'n7' } : spec.game.id === 'dragon-tiger' ? { type: 'dragon' } : spec.game.id === 'dream-catcher' ? { type: 'pick-1' } : { type: 'pick', n: 1 };
  const bots = new Bots(heat, spec.timing);
  const rng = seededRng(spec.seed ^ 0x1234567);
  const inputs: unknown[][] = [];
  const full: unknown[] = [];
  let events: HeatEvent[] = [];
  let roll = new Uint8Array(32);
  let counts = { inputs: 0, events: 0, refusals: 0, views: 0 };
  heat.on((e) => events.push(e));

  const seatInit = (seat: number, doc: StrategyDoc): SeatInit => {
    const name = `${doc.preset} ${seat + 1}`;
    if (spec.buyIn === '0') return { name, bot: true };
    const key = `0xkey${spec.index}s${seat}`;
    // Every third seat of a staked heat is a player; the rest are house bots with receipts.
    if (seat % 3 === 0) return { name, bot: false, key };
    return { name, bot: true, key, paid: { heat: id, key, buyIn: spec.buyIn, seat, ref: `0xref${seat}` } };
  };
  const join = (init: SeatInit): number | string => {
    const got = heat.join(init);
    const result = typeof got === 'number' ? got : got.refused;
    inputs.push(['j', { name: init.name, bot: init.bot ?? false, ...(init.key === undefined ? {} : { key: init.key }), ...(init.paid ? { paid: init.paid } : {}) }, result]);
    return result;
  };

  if (spec.buyIn !== '0') {
    // The refusals a staked heat gives a bot that has not paid for this seat.
    const key = '0xbad';
    const paid = { heat: id, key, buyIn: spec.buyIn, seat: 0, ref: '0xref' };
    join({ name: 'no receipt', bot: true, key });
    join({ name: 'other heat', bot: true, key, paid: { ...paid, heat: 'elsewhere' } });
    join({ name: 'other key', bot: true, key: '0xother', paid });
    join({ name: 'no ref', bot: true, key, paid: { ...paid, ref: '' } });
  }
  for (let seat = 0; seat < spec.joined; seat++) {
    const doc = spec.field[seat % spec.field.length]!;
    const init = seatInit(seat, doc);
    join(init);
    if (spec.buyIn !== '0' && init.bot && seat === 1) join({ ...init, name: 'twice' });
    bots.addStrategy(seat, doc, seededRng(Math.imul(spec.seed, 0x9e3779b1) + seat));
  }
  if (spec.joined === spec.seats) join({ name: 'late', bot: false });
  else {
    const bps = spec.index % 2 === 0 ? null : [10000];
    const refusal = heat.trim(bps ?? undefined);
    inputs.push(['trim', bps, refusal ? refusal.refused : null]);
  }
  const seats = heat.config.seats;
  const payoutBps = heat.config.payoutBps;

  const act0 = heat.act.bind(heat);
  const tick0 = heat.tick.bind(heat);
  const live0 = heat.setLive.bind(heat);
  let depth = 0;
  const record = (input: unknown[], at: number) => {
    const state = (heat as any).run.state;
    const views: unknown[] = [];
    for (let seat = 0; seat < seats; seat++) views.push(heat.view(seat, at));
    views.push(heat.view(null, at));
    // The cue each viewer gets for each accepted action: in a sealed phase only the seat itself sees what it was.
    const viewers: (number | null)[] = [...views.keys()].map((seat) => (seat < seats ? seat : null));
    const acts = events.filter((e) => e.t === 'action').map((e) => viewers.map((viewer) => actionCue(e, viewer)));
    const out = { e: events.map((e) => eventJson(e, payoutBps)), s: state, c: heat.scores, v: views, k: acts };
    const digest = hash(canon(out));
    roll = keccak_256(Uint8Array.of(...roll, ...digest));
    counts.inputs++;
    counts.events += events.length;
    counts.views += views.length;
    inputs.push([...input, bytesToHex(digest).slice(2, 8)]);
    if (FULL.has(spec.index)) full.push({ e: out.e, s: out.s, c: out.c });
    events = [];
  };
  heat.act = (seat, action, now) => {
    if (depth > 0) return act0(seat, action, now);
    depth++;
    const refusal = act0(seat, action, now);
    depth--;
    if (refusal) counts.refusals++;
    // The common input, an accepted chip on a spot, in a short form: the vectors are mostly these.
    const plainBet = !refusal && heat.game.id === 'roulette' && Object.keys(action).length === 1;
    record(plainBet ? ['b', seat, now, action.type] : ['a', seat, now, action, refusal ? refusal.refused : null], now);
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
    // The last number is the time the views are taken at, which the call itself may not carry.
    record(['l', seat, live ? 1 : 0, now ?? null, now ?? last], now ?? last);
  };

  let last = 0;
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
      // Now and then a clock that steps back: the action must not land before one already logged.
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
  const vector = {
    index: spec.index, id, master: String(spec.seed), delaySeeds: spec.delaySeeds, quick: spec.quick, config,
    inputs,
    roll: bytesToHex(roll),
    scores: r.scores, ranks: r.ranks, places: r.places,
    shares: shareFractions(r.places, payoutBps, r.shares),
    logHash: r.logHash, scoresHash: r.scoresHash, settleScores: r.settleScores,
    roundScores: replayed.roundScores,
    pool: pool.toString(),
    payouts: payouts(r.places, payoutBps, pool).map(String),
    ...(FULL.has(spec.index) ? { full, log: r.log } : {}),
  };
  return { vector, counts, log: r.log };
}

function directVectors(sampleLog: string) {
  const seeds = [0, 1, -1, 7, 123456789, -2147483648, 2147483647, 0x5eed];
  const ns = [1, 2, 3, 6, 38, 100, 1000, 65536, 2 ** 31, 2 ** 32 - 1, 2 ** 32, 3_000_000_000];
  const draw = (rng: Rng, n: number): number[] => Array.from({ length: 8 }, () => rng.int(n));
  const rngs = {
    seeded: seeds.map((seed) => ({ seed, u32: draw(seededRng(seed), 2 ** 32) })),
    fromSeed: ['a', 'b', 'mine'].map((s) => ({ seed: keccak(s), u32: draw(rngFromSeed(keccak(s)), 2 ** 32) })),
    ints: ns.map((n) => ({ n, seed: n | 0, values: draw(seededRng(n | 0), n) })),
  };
  const texts = [
    '{"b":1,"a":[true,null,"x\\ny\\u0001\\"\\\\ \\u00e9"],"\\u00e9":-5,"\\ud83d\\ude00":0,"\\uffff":1,"":{}}',
    '[0,-0,9007199254740991,-9007199254740991,"\\u2028\\b\\f\\r\\t/"]',
    '{"z":{"y":{"x":[[],{},[[1]]]}},"A":false,"a":"A"}',
  ];
  const canonicals = texts.map((text) => {
    const c = canonical(JSON.parse(text));
    return { text, canonical: c, keccak: keccak(c) };
  });
  const rng = seededRng(99);
  const ranks = Array.from({ length: 200 }, (_, i) => {
    const n = 1 + rng.int(8);
    const scores = Array.from({ length: n }, () => (i % 3 === 0 ? rng.int(4) * 500 : i % 3 === 1 ? rng.int(6000) - 2000 : rng.int(3) - 1));
    const bps = [[10000], [6500, 3500], [5000, 3000, 2000], [4000, 3000, 2000, 500]][rng.int(4)]!.slice(0, n);
    const pool = BigInt(n) * UNIT - (BigInt(n) * UNIT * RAKE_BPS) / 10000n + BigInt(rng.int(1000));
    const { ranks: rk, places } = rank(scores);
    const settle = (scheme: HeatConfig['scheme']) => {
      const s = settleScores(scores, scheme);
      return { scores: s.map(String), hash: settleScoresHash(s) };
    };
    return {
      scores, bps, pool: pool.toString(), ranks: rk, places,
      shares: shareFractions(places, bps, payoutShares(places, bps)),
      payouts: payouts(places, bps, pool).map(String),
      scoresHash: scoresHash(scores),
      settle: { places: settle('places'), byScore: settle('byScore'), lastPlacePays: settle('lastPlacePays') },
    };
  });
  const local = [1, -5, 'room'].map((master) => {
    const s = localSeeds(master);
    return { master: String(master), init: s.init(), rounds: [0, 1, 2].map((r) => s.round(r)) };
  });
  const derived = [0, 3, 0xffffffff].map((round) => ({ secret: keccak('s'), round, blockHash: keccak('b'), seed: deriveRoundSeed(keccak('s'), round, keccak('b')) }));

  // Logs a replay must refuse, each with the reason the TypeScript gives.
  const base = decodeLog(sampleLog);
  const edit = (f: (l: any) => void): string => {
    const l = JSON.parse(sampleLog);
    f(l);
    return canonical(l);
  };
  const lastPhase = base.actions[base.actions.length - 1]![0];
  const tampered = [
    edit((l) => l.actions.push([lastPhase + 50, 0, 10, { type: 'day' }])),
    edit((l) => l.actions.splice(1, 0, [0, 0, 20, { type: 'nowhere' }])),
    edit((l) => { l.actions[1][2] = 0; l.actions[0][2] = 5000; }),
    edit((l) => { l.actions.unshift([1, 0, 10, { type: 'day' }]); }),
    edit((l) => { l.rounds[1] = null; }),
    edit((l) => l.rounds.push(l.init)),
    edit((l) => { delete l.config.options.cap; }),
    edit((l) => { l.config.game = 'craps'; }),
    edit((l) => l.seats.pop()),
    edit((l) => { l.config.options.spins = 5; }),
    edit((l) => { l.v = 2; }),
    edit((l) => { l.init = l.init.toUpperCase().replace('0X', '0x'); }),
    edit((l) => { l.extra = 1; }),
    `${sampleLog} `,
    'not json',
    edit((l) => { l.actions[0][3] = { spot: 'day' }; }),
    edit((l) => { l.config.scheme = 'winnerTakesAll'; }),
  ].map((log) => {
    try {
      replay(log, roulette);
    } catch (error) {
      return { log, error: (error as Error).message };
    }
    throw new Error('a tampered log replayed');
  });
  if (encodeLog(base) !== sampleLog) throw new Error('the sample log is not canonical');
  return { rngs, canonicals, ranks, local, derived, tampered };
}

function botVectors() {
  const out: unknown[] = [];
  for (let i = 0; i < BOT_HEATS; i++) {
    const rng = seededRng(Math.imul(i + 7, 0x9e3779b1));
    const seats = i < 100 ? 8 : 2 + rng.int(7);
    const field = i % 3 === 0 ? [...HOUSE_MIX] : i % 3 === 1 ? [...PRESETS] : Array.from({ length: seats }, () => pickOf(PRESETS, rng));
    const timing = i % 3 === 0 || rng.int(2) === 0 ? HOUSE_TIMING : undefined;
    const options = i % 5 === 3 ? { betMs: 4000, cap: 500 } : i % 5 === 4 ? { share: 'none', spins: 3, mult: [1, 2, 3] } : {};
    const seed = (Math.imul(i, 0xc2b2ae35) + 3) | 0;
    const config: HeatConfig = { game: 'roulette', seats, buyIn: '0', payoutBps: payoutFor(roulette, seats), room: null, options };
    const played = playHeat(roulette, { seed, config, field, timing });
    out.push({ seed, seats, field, timing: timing ? 'house' : null, options, logHash: played.result.logHash, scores: played.result.scores, ms: played.ms });
  }
  return out;
}

mkdirSync(OUT, { recursive: true });
/**
 * Each game's split of the pool by place at every seat count it allows, as the TypeScript module
 * declares it (`paid`, through `payoutFor`). The table layer pays by these (`tests/paid.rs`).
 */
function paidVectors(): Record<string, Record<string, number[]>> {
  const out: Record<string, Record<string, number[]>> = {};
  for (const game of [roulette, highlow, craps, dragonTiger, dreamCatcher] as AnyGame[]) {
    const bySeats: Record<string, number[]> = {};
    for (let seats = game.seats.min; seats <= game.seats.max; seats++) bySeats[String(seats)] = payoutFor(game, seats);
    out[game.id] = bySeats;
  }
  return out;
}
writeFileSync(new URL('paid.json', OUT), `${JSON.stringify(paidVectors(), null, 1)}\n`);
/** `FROM=<index>` writes only the heats from that index on, to iterate on one game's port; the full run writes everything. */
const FROM = Number(process.env.FROM ?? 0);
const lines: string[] = [];
const totals = { heats: 0, inputs: 0, events: 0, refusals: 0, views: 0 };
let sample = '';
for (let index = FROM; index < END; index++) {
  const { vector, counts, log } = playRecorded(specFor(index));
  if (index === 0) sample = log;
  lines.push(JSON.stringify(vector, fractions));
  totals.heats++;
  totals.inputs += counts.inputs;
  totals.events += counts.events;
  totals.refusals += counts.refusals;
  totals.views += counts.views;
}
writeFileSync(new URL('heats.jsonl', OUT), `${lines.join('\n')}\n`);
if (FROM === 0) {
  writeFileSync(new URL('direct.json', OUT), `${JSON.stringify(directVectors(sample))}\n`);
  writeFileSync(new URL('bots.json', OUT), `${JSON.stringify(botVectors())}\n`);
}
writeFileSync(new URL('counts.json', OUT), `${JSON.stringify({ ...totals, botHeats: BOT_HEATS }, null, 1)}\n`);
console.log(JSON.stringify(totals));

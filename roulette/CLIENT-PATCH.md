# Deleting the Roulette adapter from `client/`

**Applied** on `lane/games2` (2026-11-12): the adapter is gone from `client/`, the client's tests
pass 20 of 20, and both games were played end to end in a browser (`docs/build/CLIENT.md`). What
follows is the record of the patch as it was handed over.

`mine-roulette` is now the app's Roulette (`app/games/roulette/src` at the imported prototype,
60919e6): nine spots with their keys, one chip a tap (`{type: <spot>}`), five chips of 100 points
a spin, at most three on a spot, no late tax, the zeros named "NOBODY SCORES". It is held to the
TypeScript by `chain/conformance` (640 Roulette heats driven input by input, 300 heats played by
the Rust bots from a seed). So the chain's view is the view the app's board draws, a tap is the
action the chain takes, and `client/src/shell/roulette.ts` has nothing left to fit.

This lane does not edit `client/` (another change may land there). The patch at the end of this
file is the whole deletion. Apply it from the repository root:

```
sed -n '/^```diff$/,/^```$/p' chain/roulette/CLIENT-PATCH.md | sed '1d;$d' | git apply
```

## What it changes

| File | Change |
|---|---|
| `client/src/shell/roulette.ts` | Deleted |
| `client/src/shell/index.ts` | The two exports of the adapter go |
| `client/src/shell/seat.ts` | The `adapt` option goes, with `chainView`, which only the adapter read. A view, its cues and a tap pass through as the chain gives them |
| `client/test/client.test.ts` | The adapter's test goes, with the import of `View` only it used |
| `client/test/replay.test.ts` | A tap's `act` cue names its spot in `text` (the action's type), as the app's engine cues it; it carried a `target` only because the adapter rewrote it |
| `client/app-seam.patch` | `liveOnChain()` no longer looks up the board's spots or hands the seat an adapter; the import of `BoardSpot` goes. Hunk headers recounted |
| `client/APP-SEAM.md` | The two sentences about the adapter say it is gone |

## Whether it was applied and tested

Applied in a scratch copy of `client/` (not in this worktree), and there:

- `git apply --check` of the edited `client/app-seam.patch` passes against `app/` as it was when
  the seam was written (commit 3b83cc1), exactly as the unedited patch does. Neither the edited nor
  the unedited seam patch applies to `app/` as re-imported at 8a4e48d: that drift is the seam's,
  older than this lane, and is not this patch's to fix.
- Against the chain of commit 0c0d45f, and again against the branch's last chain (the table layer's
  changes, which change the leaf and the view check), on a fleet build host with the patch applied: `npm run build:wasm`
  (wasm-bindgen 0.2.130) built; `npm run typecheck` passed; `npm test` regenerated the transcript
  with `mine-web-dev` and passed 20 of 20 (`vitest run --testTimeout=60000 --hookTimeout=60000`:
  at the default 10 s the replay's setup timed out once on that shared host, load 7). Without the
  one-line change to `client/test/replay.test.ts` one test fails, as it should: it looked for the
  adapter's rewritten cue.

The end-to-end heat in a browser (`client/e2e/heat.mjs`) was not run: it needs the seam applied to
an app tree it no longer applies to.

## The patch

```diff
diff --git a/client/APP-SEAM.md b/client/APP-SEAM.md
index c63d2ba..43cf387 100644
--- a/client/APP-SEAM.md
+++ b/client/APP-SEAM.md
@@ -37,7 +37,7 @@ A build plays on a Draupnir network when all three are set:
 | `src/config.ts` | Reads the three variables into `Config.draupnir`, and fills `Config.live` so the rest of the app sees live tables at the tier |
 | `src/app/services.ts` | Loads `@draupnir/client/shell` behind the hub when the build names a network; the bank is then the chain's. No faucet in this mode yet |
 | `src/app/state.ts` | The lobby and `boot()` take the address and the balance from the chain. The balance is pushed with every block that changes it |
-| `src/app/play.ts` | `live()` hands a public table to `liveOnChain()`, which makes a `DraupnirSeat` with the table screen's own callbacks. `HeatUi.sent` holds the last action's state. For Roulette it gives the seat `rouletteAdapter` with the spots the app's own board draws |
+| `src/app/play.ts` | `live()` hands a public table to `liveOnChain()`, which makes a `DraupnirSeat` with the table screen's own callbacks. `HeatUi.sent` holds the last action's state. |
 | `src/app/Play.tsx`, `src/app/table.css` | The one-line indicator of that state |
 | `vite.config.ts`, `tsconfig.json` | Resolve `@draupnir/client/shell` to `client/src/shell/index.ts` (`DRAUPNIR_CLIENT_SHELL` overrides the path) |
 
@@ -45,7 +45,7 @@ The shell's own `tsc` passes with the patch applied, which is the check that `Dr
 
 ## What the seam does not meet
 
-- **Roulette as the app draws it.** The chain's Roulette is an earlier revision of the app's: another shape of bet, twelve spots, a tax the board does not show, no key for a spot. `client/src/shell/roulette.ts` fits the two for display and for the shape of a tap. It is a stopgap: the chain's game must be ported again from the locked prototype (`docs/build/CLIENT.md`, section 8).
+- **Roulette as the app draws it.** The chain's Roulette is the app's own, ported again and held to the TypeScript by `chain/conformance` (`chain/roulette/CLIENT-PATCH.md`), so the seat hands views, cues and taps through unchanged.
 - **Eleven of the twelve games.** The chain's table layer plays Roulette only (`chain/table/src/games.rs`). A tile for any other game is a practice table in this mode. What the chain must add for each is in `docs/build/CLIENT.md`, section 8.
 - **Private rooms.** The kernel has rooms as lobbies; the node has no call to open one and the gateway no way to find one. `liveOnChain` says so and stops.
 - **Emotes.** Not on the chain; dropped.
diff --git a/client/app-seam.patch b/client/app-seam.patch
index bdab630..8124346 100644
--- a/client/app-seam.patch
+++ b/client/app-seam.patch
@@ -144,15 +144,7 @@
    useWallet(w);
 --- a/app/platform/shell/src/app/play.ts
 +++ b/app/platform/shell/src/app/play.ts
-@@ -12,6 +12,7 @@
- import { type SavedRoom, updateRoom } from '../rooms/store.ts';
- import { buyInOf, payoutBps, schemeOf } from '../rooms/terms.ts';
- import type { PlayKey } from '@mine/wallet';
-+import type { BoardSpot } from '@draupnir/client/shell';
- import { kv } from './kv.ts';
- 
- export type Over = Extract<ServerMsg, { t: 'over' }>;
-@@ -73,6 +74,13 @@
+@@ -73,6 +73,13 @@
    /** performance.now() when the board was first on screen, and when the table first took a choice of this seat's. */
    boardAt: number | null;
    firstAckAt: number | null;
@@ -166,7 +158,7 @@
  }
  
  export const heat = signal<HeatUi | null>(null);
-@@ -237,7 +245,52 @@
+@@ -237,7 +244,49 @@
    transport.send({ ...join, game: loaded.module.id });
  }
  
@@ -179,10 +171,7 @@
 +    heat.value = { ...heat.value!, view: null, pre: null, dropped: heat.value!.dropped || had, cues: [], played: [], phaseKey: '', over: null, prizes: null, config: null, error: null, fellBack: true, fellWhy: why };
 +    practice(heat.value!.entry, loaded, null, deps, { ...join, tier: 0 });
 +  };
-+  // The chain's Roulette is an earlier revision of the one this app draws: the seat fits the two (client/src/shell/roulette.ts).
-+  const spots = loaded.module.id === 'roulette' ? (heat.value?.view?.table as { spots?: BoardSpot[] } | undefined)?.spots : undefined;
 +  const seat = chain.seat({
-+    ...(spots ? { adapt: (await import('@draupnir/client/shell')).rouletteAdapter(spots) } : {}),
 +    onStage: (stage) => {
 +      if (run !== mine) return;
 +      const pre = heat.value?.pre;
@@ -219,7 +208,7 @@
    patch({ stage: 'pass' });
    const [w, { LiveSeat }, { privateKeyToAccount, generatePrivateKey }, { coolingOff }] = await Promise.all([import('./wallets.ts'), import('../live/seat.ts'), import('viem/accounts'), import('../live/backoff.ts')]);
    // A live table was just lost or did not answer. It is not asked again at once: this heat is practice.
-@@ -361,7 +414,7 @@
+@@ -361,7 +410,7 @@
    heat.value = {
      entry, loaded: null, mode: opts.mode, fellBack: false, stage: 'loading', room, buyIn: opts.mode === 'live' ? buyInOf({ tier }) : 0n, config: null, view: null, cues: [], played: [], phaseKey: '',
      refused: null, refusedAction: null, emote: null, over: null, prizes: null, paid: null, expected: null, fellWhy: null, shareLink: null, error: null, elsewhere: false, tappedAt: opts.tappedAt ?? performance.now(), firstActAt: null,
diff --git a/client/src/shell/index.ts b/client/src/shell/index.ts
index c79478d..b912872 100644
--- a/client/src/shell/index.ts
+++ b/client/src/shell/index.ts
@@ -12,8 +12,6 @@ export { DraupnirSeat, actionCue, placesOf, refusalWords } from './seat.ts';
 export type { ChainSeatOptions, ChainSettlement, ChainStage, SeatAction } from './seat.ts';
 export type { ChainBank } from './bank.ts';
 export type { ChainLobby } from './lobby.ts';
-export { rouletteAdapter } from './roulette.ts';
-export type { BoardSpot, GameAdapter } from './roulette.ts';
 
 export interface DraupnirSettings {
   /** Gateways as ws:// or wss:// addresses, the first tried first. */
diff --git a/client/src/shell/roulette.ts b/client/src/shell/roulette.ts
deleted file mode 100644
index 0c8bf73..0000000
--- a/client/src/shell/roulette.ts
+++ /dev/null
@@ -1,77 +0,0 @@
-// Roulette on the chain is not the Roulette the app draws. `chain/roulette` was ported from an
-// earlier revision of `games/roulette`: its bet is `{type: 'bet', target, amount}`, it has twelve
-// spots (three rows the app's board does not have), a late-join tax, and no key for a spot. The
-// app's board at the locked prototype draws nine spots, each with a key, and a tap is
-// `{type: <spot>}` for one chip.
-//
-// Until `chain/roulette` is ported again from the prototype's Roulette (docs/build/CLIENT.md),
-// this adapter stands between the two, for display and for the shape of a tap only. It runs
-// after the session has checked the view against the proven leaf, and changes nothing that is
-// believed: the rules, the scores and the settlement are the chain's.
-import type { Action, ActionSpec, Cue, View } from '@mine/core';
-
-/** A spot as the app's board draws it. */
-export interface BoardSpot {
-  id: string;
-  kind: string;
-  label: string;
-  pays: number;
-  key: string;
-}
-
-/** What a seat does to a chain's view and cues before the app sees them, and to a tap before it is signed. */
-export interface GameAdapter {
-  view(view: View): View;
-  cues(cues: readonly Cue[]): Cue[];
-  /** The action to sign for the app's `action`, given the last view the chain proved. Null: there is none. */
-  action(action: Action, view: View | null): Action | null;
-}
-
-interface ChainRouletteTable {
-  chip: number;
-  spots: { id: string }[];
-  felt: { spot: string }[];
-  last: { rows: { spot: string }[] } | null;
-  [k: string]: unknown;
-}
-
-/** The adapter for Roulette, given the spots the app's own board draws. */
-export function rouletteAdapter(spots: readonly BoardSpot[]): GameAdapter {
-  const known = new Map(spots.map((s) => [s.id, s]));
-  return {
-    view(view) {
-      const t = view.table as ChainRouletteTable;
-      const onChain = new Set(t.spots.map((s) => s.id));
-      const bet = view.legal.find((a) => a.type === 'bet');
-      const open = bet && !bet.blocked ? new Set(bet.targets ?? []) : new Set<string>();
-      const legal: ActionSpec[] = spots.filter((s) => open.has(s.id)).map((s) => ({ type: s.id, label: `Chip on ${s.label}`, keys: s.key, group: 'Bet', params: [], targets: [s.id] }));
-      const table = {
-        ...t,
-        spots: spots.filter((s) => onChain.has(s.id)),
-        // Chips on a spot the board does not draw are not drawn. They still score: the chain counts them.
-        felt: t.felt.filter((r) => known.has(r.spot)),
-        last: t.last ? { ...t.last, rows: t.last.rows.filter((r) => known.has(r.spot)) } : null,
-      };
-      return { ...view, legal, table };
-    },
-    cues(cues) {
-      const out: Cue[] = [];
-      for (const cue of cues) {
-        // A bet, as the app's engine would have cued it: the action's type is the spot.
-        if (cue.kind === 'act' && cue.text === 'bet' && cue.target !== undefined) {
-          if (known.has(cue.target)) out.push({ ...cue, text: cue.target, data: { type: cue.target } });
-        } else if (cue.kind === 'act' && cue.text !== undefined) {
-          // `max`, which the app's board has no drawing for: the view shows the chips.
-        } else if (cue.target !== undefined && !known.has(cue.target) && !cue.target.startsWith('n')) {
-          // A cue on a spot the board does not draw.
-        } else out.push(cue);
-      }
-      return out;
-    },
-    action(action, view) {
-      if (!known.has(action.type)) return action;
-      const chip = (view?.table as ChainRouletteTable | undefined)?.chip;
-      return chip ? { type: 'bet', target: action.type, amount: chip } : null;
-    },
-  };
-}
diff --git a/client/src/shell/seat.ts b/client/src/shell/seat.ts
index 0012b60..e220e64 100644
--- a/client/src/shell/seat.ts
+++ b/client/src/shell/seat.ts
@@ -15,7 +15,6 @@ import type { Action, ClientMsg, Cue, HeatConfig, Seat, ServerMsg, Transport, Vi
 import type { ActionState, DraupnirClient, Tracked } from '../client.ts';
 import type { Checked, HeatEvent, Hex, TableSummary } from '../types.ts';
 import { payoutBps } from '../wasm.ts';
-import type { GameAdapter } from './roulette.ts';
 
 /** Where a seat stands, in the order it happens. The prototype's LiveStage, by the same names. */
 export type ChainStage = 'connecting' | 'seated' | 'paying' | 'paid' | 'playing' | 'checking' | 'signed' | 'settled' | 'refunded' | 'objected';
@@ -65,11 +64,6 @@ export interface ChainSeatOptions {
   onLost?(paid: boolean): void;
   /** Every change of state of everything this seat sends: sent, in, refused. */
   onAction?(action: SeatAction): void;
-  /**
-   * Where the chain's game and the app's board differ in shape (`roulette.ts`): applied to a
-   * view and its cues after they were checked against proven state, and to a tap before it is signed.
-   */
-  adapt?: GameAdapter;
   /** How long to wait for a gateway before `onDown`. */
   readyWaitMs?: number;
   /** How long a buy-in a gateway refused may go without the chain's own word before the player is told. */
@@ -145,8 +139,6 @@ export class DraupnirSeat implements Transport {
   private playing = false;
   private over = false;
   private lastView: View | null = null;
-  /** The last view as the chain gave it, before any adapting: what a tap is turned into an action against. */
-  private chainView: View | null = null;
   private lastViewAt = 0;
   private doubt: ReturnType<typeof setTimeout> | undefined;
   /** Every action of this seat, in the order sent. */
@@ -223,9 +215,7 @@ export class DraupnirSeat implements Transport {
   private act(action: Action, seq: number, tappedAt: number): void {
     if (!this.client || this.seat === null) return void this.emit({ t: 'refused', heat: this.heat, seq, refused: 'not seated yet' });
     try {
-      const signed = this.o.adapt ? this.o.adapt.action(action, this.chainView) : action;
-      if (!signed) return void this.emit({ t: 'refused', heat: this.heat, seq, refused: 'not taking actions now' });
-      this.client.act(signed, seq, tappedAt);
+      this.client.act(action, seq, tappedAt);
     } catch (err) {
       this.emit({ t: 'refused', heat: this.heat, seq, refused: err instanceof Error ? err.message : String(err) });
     }
@@ -316,10 +306,7 @@ export class DraupnirSeat implements Transport {
     if (!this.seated) return;
     const events = block.events.filter(([, e]) => e.t === 'heat' && e.table === this.heat).map(([, e]) => e.what as HeatEvent);
     if (table.present && block.view) {
-      this.chainView = block.view;
-      const named = this.shown(block.view, table.summary);
-      const view = this.o.adapt ? this.o.adapt.view(named) : named;
-      const fit = (cues: Cue[]): Cue[] => (this.o.adapt ? this.o.adapt.cues(cues) : cues);
+      const view = this.shown(block.view, table.summary);
       this.lastView = view;
       if (!this.playing && view.phase.id !== 'over') {
         this.playing = true;
@@ -329,7 +316,7 @@ export class DraupnirSeat implements Transport {
       for (const e of events) {
         if (e.t !== 'phase' && e.t !== 'action') continue;
         said = true;
-        this.emit({ t: 'view', heat: this.heat, view, cues: fit(e.t === 'action' ? [actionCue(e, this.seat)] : (e.cues as Cue[])), at: e.at });
+        this.emit({ t: 'view', heat: this.heat, view, cues: e.t === 'action' ? [actionCue(e, this.seat)] : (e.cues as Cue[]), at: e.at });
       }
       // With nothing new at the table, the clock is still set right once a second.
       if (!said && this.now() - this.lastViewAt >= 1000) {
@@ -369,7 +356,7 @@ export class DraupnirSeat implements Transport {
         seats: last.seats.map((s) => ({ ...s, score: scores[s.seat] ?? s.score })),
       };
       const cues = (said?.cues as Cue[] | undefined) ?? [];
-      this.emit({ t: 'view', heat: this.heat, view, cues: this.o.adapt ? this.o.adapt.cues(cues) : cues, at: said?.at ?? block.timestamp });
+      this.emit({ t: 'view', heat: this.heat, view, cues, at: said?.at ?? block.timestamp });
     }
     this.emit({
       t: 'over',
diff --git a/client/test/client.test.ts b/client/test/client.test.ts
index 56abd06..3427cb0 100644
--- a/client/test/client.test.ts
+++ b/client/test/client.test.ts
@@ -4,8 +4,6 @@ import { DraupnirClient } from '../src/client.ts';
 import { deviceKey } from '../src/keys.ts';
 import { actionCue, placesOf, refusalWords } from '../src/shell/seat.ts';
 import { watchDraupnirLobby } from '../src/shell/lobby.ts';
-import { rouletteAdapter } from '../src/shell/roulette.ts';
-import type { View } from '@mine/core';
 import { draupnirBank } from '../src/shell/bank.ts';
 import type { Hex } from '../src/types.ts';
 import { FakeGateway, settle } from './fake.ts';
@@ -134,36 +132,4 @@ describe('the small parts', () => {
   it('ranks seats by score, ties together', () => {
     expect(placesOf([5, 9, 5, 0])).toEqual([[1], [0, 2], [3]]);
   });
-
-  it("fits the chain's Roulette to the app's board, for display and the shape of a tap only", () => {
-    const adapter = rouletteAdapter([
-      { id: 'dozen-1', kind: 'dozen', label: '1-12', pays: 2, key: 'q' },
-      { id: 'low', kind: 'even', label: '1-18', pays: 1, key: 'a' },
-    ]);
-    const chain = {
-      v: 1, game: 'roulette', heat: '0', me: 0, msIn: 0, msLeft: 9000, seats: [], paid: 3,
-      phase: { id: 'bet', kind: 'act', line: '', ms: 9000, sealed: false, round: 0, rounds: 6, multiplier: 1 },
-      legal: [{ type: 'bet', label: '', keys: 'b', group: 'Bet', params: [], targets: ['low', 'column-1'] }, { type: 'max', label: '', keys: 'm', group: 'Bet', params: [], targets: ['low'] }],
-      table: { chip: 200, spots: [{ id: 'low' }, { id: 'dozen-1' }, { id: 'column-1' }], felt: [{ seat: 1, spot: 'column-1', amount: 200 }, { seat: 2, spot: 'low', amount: 400 }], last: null, hands: [1000] },
-    } as unknown as View;
-    const shown = adapter.view(chain);
-    expect((shown.table as { spots: { id: string; key: string }[] }).spots).toEqual([{ id: 'dozen-1', kind: 'dozen', label: '1-12', pays: 2, key: 'q' }, { id: 'low', kind: 'even', label: '1-18', pays: 1, key: 'a' }]);
-    expect((shown.table as { felt: unknown[] }).felt).toEqual([{ seat: 2, spot: 'low', amount: 400 }]);
-    expect(shown.legal).toEqual([{ type: 'low', label: 'Chip on 1-18', keys: 'a', group: 'Bet', params: [], targets: ['low'] }]);
-    // A tap on a spot is one chip's bet on the chain; anything else goes as it is.
-    expect(adapter.action({ type: 'low' }, chain)).toEqual({ type: 'bet', target: 'low', amount: 200 });
-    expect(adapter.action({ type: 'low' }, null)).toBeNull();
-    expect(adapter.action({ type: 'undo' }, chain)).toEqual({ type: 'undo' });
-    expect(adapter.cues([
-      { kind: 'act', atMs: 5, ms: 0, seat: 2, text: 'bet', target: 'low', amount: 200, data: { type: 'bet', target: 'low', amount: 200 } },
-      { kind: 'act', atMs: 6, ms: 0, seat: 1, text: 'bet', target: 'column-1', amount: 200 },
-      { kind: 'spin', atMs: 0, ms: 2000, amount: 17 },
-      { kind: 'draw', atMs: 2000, ms: 1000, amount: 17, target: 'n17' },
-      { kind: 'win', atMs: 2100, ms: 600, target: 'column-1' },
-    ])).toEqual([
-      { kind: 'act', atMs: 5, ms: 0, seat: 2, text: 'low', target: 'low', amount: 200, data: { type: 'low' } },
-      { kind: 'spin', atMs: 0, ms: 2000, amount: 17 },
-      { kind: 'draw', atMs: 2000, ms: 1000, amount: 17, target: 'n17' },
-    ]);
-  });
 });
diff --git a/client/test/replay.test.ts b/client/test/replay.test.ts
index 4ec9def..c8d9b9b 100644
--- a/client/test/replay.test.ts
+++ b/client/test/replay.test.ts
@@ -131,7 +131,7 @@ describe('a heat replayed through the client', () => {
     // Six rounds of bet, spin and pay, and the phase cues that came with them.
     const phases = new Set(views.map((v) => `${v.view.phase.round}:${v.view.phase.id}`));
     for (let round = 0; round < 6; round++) for (const id of ['bet', 'spin', 'pay']) expect(phases.has(`${round}:${id}`)).toBe(true);
-    expect(views.some((v) => v.cues.some((c) => c.kind === 'act' && c.seat === seated.seat && c.target === 'dozen-2'))).toBe(true);
+    expect(views.some((v) => v.cues.some((c) => c.kind === 'act' && c.seat === seated.seat && c.text === 'dozen-2'))).toBe(true);
     expect(views.some((v) => v.cues.some((c) => c.kind === 'act' && c.seat !== seated.seat))).toBe(true);
     expect(views.some((v) => v.cues.some((c) => c.kind !== 'act'))).toBe(true);
     expect(views.at(-1)!.view.phase.id).toBe('over');
```

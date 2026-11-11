// The measurements, shared by the page's worker and by a run on the page's own thread.
import { run, parseLine } from './wasi.js';

let modulePromise;
function program() {
  // Compiled from the bytes, so that a server that sends the file with the wrong type
  // still works.
  modulePromise ??= fetch('./draupnir-bench.wasm')
    .then((r) => {
      if (!r.ok) throw new Error(`draupnir-bench.wasm: ${r.status}. Run build-web.sh first.`);
      return r.arrayBuffer();
    })
    .then((bytes) => WebAssembly.compile(bytes));
  return modulePromise;
}

async function bench(args) {
  const { output, code, wallMs } = run(await program(), args);
  if (code !== 0) throw new Error(`the benchmark exited with ${code}: ${output}`);
  return { ...parseLine(output), wall_seconds: wallMs / 1000 };
}

/**
 * Squarings a second on one backend.
 *
 * A browser first runs WebAssembly through a quick compiler and swaps in optimised code
 * when that is ready, so short runs are repeated until two in a row agree. Then `runs`
 * runs of about `seconds` each are timed from outside the program. Other work on the
 * device can only slow a run, so the fastest is the one reported; all are kept.
 */
export async function squarings(backend, seconds, runs = 3) {
  let rate = 0;
  for (let i = 0; i < 8; i++) {
    const probe = await bench(['squarings', '20000', backend]);
    const next = 20000 / probe.wall_seconds;
    const settled = Math.abs(next - rate) < 0.1 * next;
    rate = Math.max(rate, next);
    if (settled) break;
  }
  const count = Math.max(20000, Math.round(rate * seconds));
  const all = [];
  let check;
  for (let i = 0; i < runs; i++) {
    const r = await bench(['squarings', String(count), backend]);
    all.push(Math.round(count / r.wall_seconds));
    check = r.check;
  }
  return { backend, count, per_second: Math.max(...all), runs: all, check };
}

/**
 * How many turns of a plain JavaScript loop this thread does in a second. It has nothing
 * to do with mining: it shows how much a throttle really slows the thread.
 */
export function spin(seconds = 1) {
  const end = performance.now() + seconds * 1000;
  let turns = 0;
  let x = 1;
  while (performance.now() < end) {
    for (let i = 0; i < 100000; i++) x = (x * 1103515245 + 12345) >>> 0;
    turns += 100000;
  }
  return { per_second: Math.round(turns / seconds), check: x };
}

// RSA-2048, for the measurement with the browser's own big integers.
const N = BigInt(
  '0xc7970ceedcc3b0754490201a7aa613cd73911081c790f5f1a8726f463550bb5b7ff0db8e1ea1189ec72f93d1650011bd721aeeacc2acde32a04107f0648c2813a31f5b0b7765ff8b44b4b6ffc93384b646eb09c7cf5e8592d40ea33c80039f35b4f14a04b51f7bfd781be4d1673164ba8eb991c2c4d730bbbe35f592bdef524af7e8daefd26c66fc02c479af89d64d373f442709439de66ceb955f3ea37d5159f6135809f85334b5cb1813addc80cd05609f10ac6a95ad65872c909525bdad32bc729592642920f24c61dc5b3c3b7923e56b16a4d9d373d8721f24a3fc0f1b3131f55615172866bccc30f95054c824e733a5eb6817f7bc16399d48c6361cc7e5',
);
const R_BITS = 2048;

/**
 * Squarings a second with the browser's own big integers in Montgomery form: three
 * multiplications and two truncations a squaring, each done by the browser in native
 * code. It is not the program the chain runs, only a rival way to do the same work.
 */
export function bigint(seconds, runs = 3) {
  let inv = 1n;
  for (let k = 0; k < 12; k++) inv = BigInt.asUintN(R_BITS, inv * (2n - N * inv));
  const nPrime = BigInt.asUintN(R_BITS, -inv);
  const shift = BigInt(R_BITS);
  const square = (a, t) => {
    for (let i = 0; i < t; i++) {
      const s = a * a;
      const m = BigInt.asUintN(R_BITS, BigInt.asUintN(R_BITS, s) * nPrime);
      a = (s + m * N) >> shift;
      if (a >= N) a -= N;
    }
    return a;
  };
  const x = 0x1234567890abcdef1234567890abcdefn;
  // The Montgomery squarings must agree with plain ones: R * (xR^-1)^2... is checked by
  // squaring a value in Montgomery form and comparing with the plain square.
  const entered = (x << shift) % N;
  const left = (square(entered, 3) * 1n) % N;
  let plain = x;
  for (let i = 0; i < 3; i++) plain = (plain * plain) % N;
  if (left !== (plain << shift) % N) throw new Error('the big-integer squaring is wrong');
  let rate = 0;
  for (let i = 0; i < 4; i++) {
    const start = performance.now();
    square(entered, 5000);
    rate = Math.max(rate, 5000 / ((performance.now() - start) / 1000));
  }
  const count = Math.max(5000, Math.round(rate * seconds));
  const all = [];
  for (let i = 0; i < runs; i++) {
    const start = performance.now();
    square(entered, count);
    all.push(Math.round(count / ((performance.now() - start) / 1000)));
  }
  return { backend: 'bigint', count, per_second: Math.max(...all), runs: all };
}

/** One piece of `t` squarings: the delay, the delay with its proof, and the check. */
export async function piece(t) {
  return bench(['piece', String(t), String(8 << 20)]);
}

/**
 * Squaring flat out for `minutes`, in slices of about ten seconds, to see whether the
 * device slows as it warms. `report` is called with each slice's rate.
 */
export async function sustained(minutes, report) {
  const end = performance.now() + minutes * 60_000;
  const rates = [];
  let count = 200_000;
  while (performance.now() < end) {
    const r = await bench(['squarings', String(count), 'b28']);
    const rate = Math.round(count / r.wall_seconds);
    rates.push(rate);
    report?.({ elapsed_seconds: Math.round((performance.now() - (end - minutes * 60_000)) / 1000), per_second: rate });
    count = Math.max(20_000, rate * 10);
  }
  return { minutes, slices: rates.length, first: rates[0], last: rates[rates.length - 1], lowest: Math.min(...rates), rates };
}

export async function quick(pieceSquarings, seconds = 3, runs = 3) {
  const loops = [];
  for (let i = 0; i < runs; i++) loops.push(spin(0.5).per_second);
  const b28 = await squarings('b28', seconds, runs);
  const b32 = await squarings('b32', Math.min(seconds, 2), runs);
  const b64 = await squarings('b64', Math.min(seconds, 2), runs);
  // The piece is timed `runs` times too, and the fastest of each part kept.
  let one;
  for (let i = 0; i < runs; i++) {
    const p = await piece(pieceSquarings);
    one = one
      ? {
          ...one,
          delay_seconds: Math.min(one.delay_seconds, p.delay_seconds),
          delay_with_proof_seconds: Math.min(one.delay_with_proof_seconds, p.delay_with_proof_seconds),
          verify_seconds: Math.min(one.verify_seconds, p.verify_seconds),
        }
      : p;
  }
  const big = bigint(Math.min(seconds, 2), runs);
  return { spin: { per_second: Math.max(...loops), runs: loops }, b28, b32, b64, bigint: big, piece: one };
}

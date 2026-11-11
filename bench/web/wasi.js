// The least of WASI preview 1 that a Rust command-line program needs to start, read its
// arguments, read a clock and print. `run` starts one instance of the program and gives
// back what it printed.

class Exit extends Error {
  constructor(code) {
    super(`exit ${code}`);
    this.code = code;
  }
}

/**
 * Runs a compiled WASI program once.
 * @param {WebAssembly.Module} module the program
 * @param {string[]} args its arguments, without the program's name
 * @returns {{ output: string, code: number, wallMs: number }}
 */
export function run(module, args) {
  const encoder = new TextEncoder();
  const decoder = new TextDecoder();
  const argv = ['draupnir-bench', ...args].map((a) => encoder.encode(a + '\0'));
  let output = '';
  let instance;
  const view = () => new DataView(instance.exports.memory.buffer);
  const bytes = () => new Uint8Array(instance.exports.memory.buffer);

  const wasi = {
    args_sizes_get(countPtr, sizePtr) {
      view().setUint32(countPtr, argv.length, true);
      view().setUint32(sizePtr, argv.reduce((n, a) => n + a.length, 0), true);
      return 0;
    },
    args_get(argvPtr, bufPtr) {
      for (const a of argv) {
        view().setUint32(argvPtr, bufPtr, true);
        bytes().set(a, bufPtr);
        argvPtr += 4;
        bufPtr += a.length;
      }
      return 0;
    },
    environ_sizes_get(countPtr, sizePtr) {
      view().setUint32(countPtr, 0, true);
      view().setUint32(sizePtr, 0, true);
      return 0;
    },
    environ_get() {
      return 0;
    },
    clock_time_get(_id, _precision, timePtr) {
      view().setBigUint64(timePtr, BigInt(Math.round(performance.now() * 1e6)), true);
      return 0;
    },
    fd_write(_fd, iovs, iovsLen, writtenPtr) {
      let written = 0;
      for (let i = 0; i < iovsLen; i++) {
        const ptr = view().getUint32(iovs + i * 8, true);
        const len = view().getUint32(iovs + i * 8 + 4, true);
        output += decoder.decode(bytes().slice(ptr, ptr + len), { stream: true });
        written += len;
      }
      view().setUint32(writtenPtr, written, true);
      return 0;
    },
    random_get(ptr, len) {
      crypto.getRandomValues(bytes().subarray(ptr, ptr + len));
      return 0;
    },
    proc_exit(code) {
      throw new Exit(code);
    },
  };
  // Anything else the program imports answers "not supported".
  const imports = { wasi_snapshot_preview1: {} };
  for (const imp of WebAssembly.Module.imports(module)) {
    if (imp.module === 'wasi_snapshot_preview1' && imp.kind === 'function') {
      imports.wasi_snapshot_preview1[imp.name] = wasi[imp.name] ?? (() => 52);
    }
  }

  instance = new WebAssembly.Instance(module, imports);
  const start = performance.now();
  let code = 0;
  try {
    instance.exports._start();
  } catch (e) {
    if (e instanceof Exit) code = e.code;
    else throw e;
  }
  return { output, code, wallMs: performance.now() - start };
}

/** Turns a line of `key=value` pairs into an object, numbers as numbers. */
export function parseLine(line) {
  const out = {};
  for (const pair of line.trim().split(/\s+/)) {
    const at = pair.indexOf('=');
    if (at < 0) continue;
    const value = pair.slice(at + 1);
    out[pair.slice(0, at)] = /^-?\d+(\.\d+)?$/.test(value) ? Number(value) : value;
  }
  return out;
}

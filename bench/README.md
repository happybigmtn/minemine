# The benchmark

Measures the delay function that mining, the beacon and a staked round's delay all use. `docs/build/MINING.md` has the results and what follows from them.

| File | What it is |
|---|---|
| `src/main.rs` | The benchmark: one Rust program for native runs and, compiled to WebAssembly, for a browser |
| `measure.sh` | Every native figure the specification quotes, and GMP's speed beside them |
| `gmpref.c` | The same squarings with GMP |
| `web/` | The page a phone opens. `wasi.js` is the few system calls the program needs |
| `build-web.sh`, `serve.sh` | Build the page's program; build and serve the page |
| `run-chromium.mjs` | The page in headless Chromium with the processor throttled. A stand-in, not a phone |
| `results/` | The raw output of the runs the specification quotes |

## On a real phone

1. On a machine the phone can reach, with Rust installed and the target added (`rustup target add wasm32-wasip1`), run `./serve.sh`. It prints the address to open.
2. On the phone: close other apps, unplug the charger, open the address in Chrome, and tap **Quick test**. Keep the screen on and the page in front until it says Done, about half a minute.
3. Read off **Squarings a second**. That one number sets the size of a minute's piece.
4. Tap **Ten minutes flat out** and hold the phone as you would. When it finishes, note whether it was warm, and how far the battery fell.
5. Copy the text in the box at the bottom and send it. It holds every figure, the browser's name and the processor count, and nothing else.

Do it on at least one mid-range and one low-end Android phone, and once more with the phone in a case and on mobile data, which is how it will be used.

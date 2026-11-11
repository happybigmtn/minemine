// Runs the measurements off the page's thread, as the app's miner would.
import { quick, sustained } from './bench.js';

self.onmessage = async (e) => {
  try {
    if (e.data.kind === 'quick') {
      self.postMessage({ kind: 'done', result: await quick(e.data.piece, e.data.seconds, e.data.runs) });
    } else if (e.data.kind === 'sustained') {
      const result = await sustained(e.data.minutes, (slice) => self.postMessage({ kind: 'slice', slice }));
      self.postMessage({ kind: 'done', result });
    }
  } catch (err) {
    self.postMessage({ kind: 'error', message: String(err) });
  }
};

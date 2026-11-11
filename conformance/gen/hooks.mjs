// platform/core imports @noble/hashes, and the repository root has no node_modules for it to
// find. Resolve it from this directory instead, so the generator runs without a root install.
import { registerHooks } from 'node:module';

registerHooks({
  resolve(specifier, context, nextResolve) {
    if (specifier.startsWith('@noble/hashes')) return nextResolve(specifier, { ...context, parentURL: import.meta.url });
    return nextResolve(specifier, context);
  },
});

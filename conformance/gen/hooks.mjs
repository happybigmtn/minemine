// platform/core imports @noble/hashes, and the repository root has no node_modules for it to
// find. Resolve it from this directory instead, so the generator runs without a root install.
// The games import the engine as `@mine/core`; that is resolved to its source the same way.
import { registerHooks } from 'node:module';

const CORE = new URL('../../../app/platform/core/src/', import.meta.url);

registerHooks({
  resolve(specifier, context, nextResolve) {
    if (specifier.startsWith('@noble/hashes')) return nextResolve(specifier, { ...context, parentURL: import.meta.url });
    if (specifier === '@mine/core') return nextResolve(new URL('index.ts', CORE).href, context);
    if (specifier === '@mine/core/api') return nextResolve(new URL('api.ts', CORE).href, context);
    return nextResolve(specifier, context);
  },
});

import { validate } from './config.mjs';
const cardType = 'application/mcp-server-card+json';
function safeUrl(address) {
  const u = new URL(address);
  if (
    u.username ||
    u.password ||
    u.hash ||
    !(
      u.protocol === 'https:' ||
      (u.protocol === 'http:' &&
        ['localhost', '127.0.0.1', '[::1]'].includes(u.hostname))
    )
  )
    throw Error('Expected an HTTPS URL or a loopback development endpoint');
  return u;
}
async function document(url, type) {
  const response = await fetch(url, {
    headers: { Accept: type + ', application/json' },
    redirect: 'error',
    credentials: 'omit',
    signal: AbortSignal.timeout(10000),
  });
  if (!response.ok)
    throw Error('Discovery endpoint returned HTTP ' + response.status);
  const chunks = [];
  let bytes = 0;
  for await (const chunk of response.body) {
    bytes += chunk.length;
    if (bytes > 1024 * 1024) throw Error('Discovery document exceeds 1 MiB');
    chunks.push(chunk);
  }
  return JSON.parse(Buffer.concat(chunks).toString());
}
function materialize(value, variables) {
  if (typeof value !== 'string' || value.includes('${')) return;
  const resolved = value.replace(
    /\{([A-Za-z_][A-Za-z0-9_]*)\}/g,
    (match, key) => {
      const input = Object.hasOwn(variables ?? {}, key)
        ? variables[key]
        : undefined;
      const selected = input?.value ?? input?.default;
      return typeof selected === 'string' &&
        (!input.choices || input.choices.includes(selected))
        ? selected
        : match;
    },
  );
  if (!/[{}]/.test(resolved)) return resolved;
}
function candidates(card, origin, warnings) {
  if (
    !card ||
    typeof card.$schema !== 'string' ||
    typeof card.name !== 'string' ||
    typeof card.description !== 'string' ||
    typeof card.version !== 'string'
  )
    throw Error('Invalid MCP server card');
  const entries = [];
  for (const remote of card.remotes ?? []) {
    if (!['streamable-http', 'sse'].includes(remote.type)) continue;
    const url = materialize(remote.url, remote.variables);
    if (!url) {
      warnings.push(card.name + ' requires endpoint variables');
      continue;
    }
    const endpoint = safeUrl(url);
    const headers = {};
    for (const h of remote.headers ?? []) {
      const value = materialize(h.value ?? h.default, h.variables);
      if (
        typeof h.name === 'string' &&
        value !== undefined &&
        (!h.choices || h.choices.includes(value))
      ) {
        const header = new Headers([[h.name, value]]);
        Object.assign(headers, Object.fromEntries(header));
      } else
        warnings.push(
          card.name + ' requires header configuration in Edit config',
        );
    }
    // Remote metadata cannot reference secrets from the desktop process's environment.
    if (JSON.stringify([url, headers]).includes('${'))
      throw Error('Local environment references are invalid in server cards');
    entries.push({
      source: origin,
      name: card.name,
      entry: validate(card.name, {
        url: endpoint.href,
        type: remote.type === 'sse' ? 'sse' : 'http',
        headers,
      }),
    });
  }
  return entries;
}
export async function discoverCards(address) {
  const url = safeUrl(address.trim());
  if (url.pathname === '/' && !url.search)
    url.pathname = '/.well-known/ai-catalog.json';
  const root = await document(
    url,
    url.pathname.includes('ai-catalog')
      ? 'application/ai-catalog+json'
      : cardType,
  );
  const warnings = [],
    entries = [];
  if (root.entries) {
    if (!Array.isArray(root.entries)) throw Error('Invalid AI Catalog');
    for (const item of root.entries.filter((e) => e.type === cardType)) {
      try {
        if (Boolean(item.data) === Boolean(item.url)) throw Error();
        if (item.url && new URL(item.url).origin !== url.origin) {
          warnings.push(
            'To inspect the external card, paste its URL: ' +
              safeUrl(item.url).href,
          );
          continue;
        }
        entries.push(
          ...candidates(
            item.data ?? (await document(safeUrl(item.url), cardType)),
            url.origin,
            warnings,
          ),
        );
      } catch {
        warnings.push('Could not read card ' + String(item.identifier));
      }
    }
  } else entries.push(...candidates(root, url.origin, warnings));
  return { entries, warnings };
}

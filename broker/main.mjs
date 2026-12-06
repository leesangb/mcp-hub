import { createServer } from 'node:net';
import { createInterface } from 'node:readline';
import { existsSync, chmodSync, rmSync, watchFile, unwatchFile } from 'node:fs';
import { ProtocolError } from '@modelcontextprotocol/server';
import { listenHttp } from './http.mjs';
import { discoverCards } from './cards.mjs';
import { presentTool, legacyAlias, alias } from './names.mjs';
import { connectAgent } from './agent.mjs';
import {
  configPath,
  socketPath,
  writePrivate,
  readConfig,
  validate,
  discover,
  enabled,
} from './config.mjs';
import { Upstream } from './upstream.mjs';

process.umask(0o077);
if (!existsSync(configPath)) writePrivate(configPath, { mcpServers: {} });
const upstreams = new Map(),
  agents = new Set(),
  retiring = new Set();
let configError = '',
  candidates = [],
  warnings = [],
  previousList = '',
  previousUI = '',
  previousConfig,
  routes = new Map();

let closing = false;

function catalog() {
  const owners = new Map();
  for (const source of upstreams.values()) {
    for (const [original, label] of [
      ...Object.entries(source.entry.toolNames ?? {}),
      ...source.tools.map((t) => [t.name, t.name]),
      ...(source.entry.disabledTools ?? []).map((k) => [k, k]),
    ]) {
      if (!owners.has(label)) owners.set(label, new Set());
      owners.get(label).add(alias(source.name, original));
    }
  }
  function publicName(source, name) {
    const override =
      Object.hasOwn(source.entry.toolNames ?? {}, name) &&
      source.entry.toolNames[name];
    return override && owners.get(override)?.size === 1
      ? override
      : alias(source.name, name);
  }
  const tools = new Map();
  if (!configError)
    for (const s of upstreams.values()) {
      if (s.status !== 'Connected') continue;
      for (const tool of s.tools)
        if (enabled(s.entry, tool.name)) {
          const listed = presentTool(s.name, tool);
          listed.name = publicName(s, tool.name);
          if (
            listed._meta?.ui?.resourceUri ||
            listed._meta?.['ui/resourceUri']
          ) {
            listed._meta['local.mcp-hub/toolNames'] = Object.fromEntries(
              s.tools
                .filter(
                  (t) =>
                    enabled(s.entry, t.name) &&
                    (!t._meta?.ui?.visibility ||
                      t._meta.ui.visibility.includes('app')),
                )
                .map((t) => [t.name, publicName(s, t.name)]),
            );
          }
          const name = listed.name;
          tools.set(name, {
            server: s,
            original: tool.name,
            tool: listed,
          });
        }
    }
  return tools;
}

function changed() {
  if (closing) return;
  routes = catalog();
  const list = JSON.stringify([...routes.values()].map((x) => x.tool));
  if (previousList !== list) {
    previousList = list;
    for (const agent of agents) agent.sendToolListChanged().catch(() => {});
  }
  const publicNames = new Map(
    [...routes.values()].map((r) => [
      alias(r.server.name, r.original),
      r.tool.name,
    ]),
  );
  const snapshot = JSON.stringify({
    error: configError,
    warnings,
    candidates: candidates.map(({ source, name, entry }, index) => ({
      index,
      source,
      name,
      target: entry.command || new URL(entry.url).origin,
      exists: upstreams.has(name),
    })),
    servers: [...upstreams.values()].map((s) => ({
      name: s.name,
      status: s.status,
      checked: s.checked ? new Date(s.checked).toLocaleTimeString() : null,
      latency: s.latency,
      transport: s.entry.command
        ? 'stdio'
        : s.entry.type === 'sse'
          ? 'SSE'
          : 'HTTP',
      oauth:
        s.entry.auth === 'oauth' ||
        (!s.entry.auth &&
          s.entry.url &&
          s.status === 'Authentication required') ||
        false,
      tools: s.tools.map((t) => ({
        name: t.name,
        public_name:
          publicNames.get(alias(s.name, t.name)) ??
          s.entry.toolNames?.[t.name] ??
          alias(s.name, t.name),
        enabled: enabled(s.entry, t.name),
      })),
    })),
  });
  if (snapshot !== previousUI) {
    previousUI = snapshot;
    process.stdout.write(snapshot + '\n');
  }
}

function connectionKey({
  enabledTools,
  disabledTools,
  toolNames,
  ...connection
}) {
  return JSON.stringify(connection);
}
function sync() {
  let config;
  try {
    config = readConfig();
    configError = '';
  } catch {
    configError = 'Invalid config.json. Fix the file to reconnect.';
  }
  configureHttp(config?.agentHttp);
  const nextConfig = config ? JSON.stringify(config) : null;
  if (nextConfig === previousConfig) return;
  previousConfig = nextConfig;
  const definitions = new Map(Object.entries(config?.mcpServers || {}));
  for (const [name, s] of upstreams) {
    const entry = definitions.get(name);
    if (!entry || connectionKey(entry) !== connectionKey(s.entry)) {
      upstreams.delete(name);
      const closing = s.close();
      retiring.add(closing);
      void closing.finally(() => retiring.delete(closing));
    } else s.entry = entry;
  }
  for (const [name, entry] of definitions)
    if (!upstreams.has(name)) {
      const s = new Upstream(name, entry, changed, (n) => {
        for (const a of agents) a.notification(n).catch(() => {});
      });
      upstreams.set(name, s);
      s.refresh();
    }
  changed();
}

function lookupTool(name) {
  const canonical = routes.get(name);
  if (canonical) return canonical;
  const cached = [...routes.values()].find(
    (r) =>
      alias(r.server.name, r.original) === name ||
      legacyAlias(r.server.name, r.original) === name,
  );
  if (cached) return cached;
  const candidates = [...upstreams.values()].filter(
    (s) =>
      s.tools.some((t) => t.name === name) ||
      s.entry.disabledTools?.includes(name) ||
      Object.values(s.entry.toolNames ?? {}).includes(name),
  );
  const matches = [...routes.values()].filter(
    (r) =>
      r.original === name ||
      (Object.hasOwn(r.server.entry.toolNames ?? {}, r.original) &&
        r.server.entry.toolNames[r.original] === name),
  );
  if (!matches.length) return;
  if (
    matches.length !== 1 ||
    candidates.length !== 1 ||
    [...upstreams.values()].some((s) => s.status !== 'Connected')
  ) {
    throw new ProtocolError(
      -32602,
      'Tool name needs a server. Use ' +
        matches
          .map((r) => r.tool.name)
          .sort()
          .join(' or '),
    );
  }
  return matches[0];
}
async function ready() {
  sync();
  await Promise.race([
    Promise.all([...upstreams.values()].map((s) => s.pending)),
    new Promise((resolve) => setTimeout(resolve, 1200).unref()),
  ]);
  sync();
}
const hub = {
  agents,
  sources: upstreams,
  routes: () => routes,
  lookupTool,
  sync,
  ready,
};
// Signed webhooks and unmodified Apps may embed an original, unqualified name.
// A scoped view uses the same policy and active connections as the main endpoint.
hub.forSource = (name) => {
  if (!upstreams.has(name)) return;
  const list = () =>
    new Map([...routes].filter(([, r]) => r.server.name === name));
  return {
    ...hub,
    get sources() {
      return new Map([...upstreams].filter(([k]) => k === name));
    },
    routes: list,
    lookupTool(label) {
      for (const r of list().values())
        if (
          [
            r.original,
            r.tool.name,
            alias(name, r.original),
            legacyAlias(name, r.original),
          ].includes(label)
        )
          return r;
    },
  };
};
const listener = createServer((socket) => connectAgent(socket, hub));
let httpConfig,
  httpClose,
  httpChange = Promise.resolve();
function configureHttp(config) {
  const key = JSON.stringify(config);
  if (key === httpConfig) return;
  httpConfig = key;
  httpChange = httpChange
    .then(async () => {
      await httpClose?.();
      httpClose = undefined;
      if (config && !closing && httpConfig === key)
        httpClose = await listenHttp(config, hub);
    })
    .catch(() => {
      process.stdout.write(
        JSON.stringify({
          notice:
            'HTTP listener unavailable. Check the port and token environment variable.',
        }) + '\n',
      );
    });
}

// The desktop parent holds the exclusive directory lock before spawning this process.
rmSync(socketPath, { force: true });
listener.listen(socketPath, () => {
  chmodSync(socketPath, 0o600);
  sync();
});
watchFile(configPath, { interval: 1000 }, sync);
const health = setInterval(() => {
  sync();
  for (const s of upstreams.values()) s.refresh();
}, 30000);
const input = createInterface({ input: process.stdin });
let discovery = 0;
input.on('line', async (line) => {
  try {
    const action = JSON.parse(line);
    if (action.op === 'discover') {
      const revision = ++discovery;
      const result = action.url
        ? await discoverCards(action.url)
        : action.path
          ? discover([['Selected file', action.path]])
          : discover();
      if (revision !== discovery) return;
      candidates = result.entries;
      warnings = result.warnings;
      changed();
      return;
    }
    if (action.op === 'refresh' || action.op === 'authorize') {
      if (action.op === 'authorize') {
        const cfg = readConfig();
        const entry = cfg.mcpServers[action.name];
        if (!entry?.url || (entry.auth && entry.auth !== 'oauth'))
          throw Error('Expected a browser-authenticated remote server');
        if (entry.auth !== 'oauth') {
          entry.auth = 'oauth';
          validate(action.name, entry);
          writePrivate(configPath, cfg);
        }
      }
      sync();
      const s = upstreams.get(action.name);
      if (s && action.op === 'authorize')
        Promise.resolve(s.pending).then(() => s.refresh(true));
      else s?.refresh();
      return;
    }
    const cfg = readConfig();
    if (action.op === 'import') {
      const candidate = candidates[action.index];
      if (!candidate || Object.hasOwn(cfg.mcpServers, candidate.name))
        throw Error('Server already registered or unavailable');
      Object.defineProperty(cfg.mcpServers, candidate.name, {
        value: validate(candidate.name, candidate.entry),
        enumerable: true,
      });
    } else if (action.op === 'toggle') {
      const s = upstreams.get(action.name);
      if (!s?.tools.some((t) => t.name === action.tool))
        throw Error('Refresh the server and retry');
      const entry = cfg.mcpServers[action.name];
      if (!entry) throw Error('Server removed');
      const disabled = new Set(entry.disabledTools);
      if (action.enabled) {
        disabled.delete(action.tool);
        if (entry.enabledTools && !entry.enabledTools.includes(action.tool))
          entry.enabledTools.push(action.tool);
      } else disabled.add(action.tool);
      entry.disabledTools = [...disabled];
    } else throw Error('Unknown action');
    writePrivate(configPath, cfg);
    sync();
  } catch (e) {
    process.stdout.write(
      JSON.stringify({
        notice: 'Could not apply change. Check config.json and refresh.',
      }) + '\n',
    );
  }
});

async function shutdown() {
  if (closing) return;
  closing = true;
  listener.close();
  await httpChange;
  await httpClose?.();
  clearInterval(health);
  unwatchFile(configPath);
  await Promise.allSettled([
    ...retiring,
    ...[...upstreams.values()].map((s) => s.close()),
  ]);
  process.exit(0);
}
process.stdout.on('error', shutdown);
input.once('close', shutdown);
process.once('SIGTERM', shutdown);

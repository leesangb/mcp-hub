import { readFileSync, writeFileSync, renameSync, mkdirSync } from 'node:fs';
import { homedir } from 'node:os';
import { join, dirname, resolve, basename } from 'node:path';
import { randomUUID } from 'node:crypto';
import TOML from '@iarna/toml';
import { parse } from 'jsonc-parser';

export const home = homedir();
export const directory =
  process.env.MCP_HUB_HOME || join(home, 'Library/Application Support/MCP Hub');
export const configPath = join(directory, 'config.json');
export const socketPath = join(directory, 'agent.sock');

export function writePrivate(path, value) {
  mkdirSync(dirname(path), { recursive: true, mode: 0o700 });
  const temp = path + '.' + randomUUID();
  writeFileSync(temp, JSON.stringify(value, null, 2) + '\n', {
    flag: 'wx',
    mode: 0o600,
  });
  renameSync(temp, path);
}

function object(value) {
  return value && typeof value === 'object' && !Array.isArray(value);
}

const fields = new Set([
  'type',
  'description',
  'command',
  'args',
  'env',
  'envVars',
  'cwd',
  'url',
  'headers',
  'envHeaders',
  'bearerTokenEnv',
  'auth',
  'clientId',
  'scopes',
  'enabled',
  'enabledTools',
  'dpop',
  'redirectUri',
  'tokenEndpointAuthMethod',
  'clientMetadataUrl',
  'expectedIssuer',
  'clientSecretEnv',
  'privateKeyEnv',
  'assertionEnv',
  'assertionFile',
  'algorithm',
  'idpTokenEndpoint',
  'idpUrl',
  'idpClientId',
  'idpClientSecretEnv',
  'idTokenEnv',
  'disabledTools',
  'toolNames',
  'startup_timeout_sec',
  'tool_timeout_sec',
]);

export function validate(name, entry) {
  if (!name.trim() || !object(entry))
    throw Error('Expected a named server definition');
  if (Object.keys(entry).some((key) => !fields.has(key)))
    throw Error('Unsupported server setting');
  const strings = (a) =>
    Array.isArray(a) && a.every((v) => typeof v === 'string');
  const stringMap = (a) =>
    object(a) && Object.values(a).every((v) => typeof v === 'string');
  if (
    entry.toolNames &&
    (!stringMap(entry.toolNames) ||
      Object.values(entry.toolNames).some(
        (n) =>
          !/^[A-Za-z0-9_-]{1,64}$/.test(n) ||
          n.includes('__') ||
          /_[a-f0-9]{14}$/.test(n),
      ))
  )
    throw Error(
      'Choose short tool names without a reserved server or hash suffix',
    );
  if (Boolean(entry.command) === Boolean(entry.url))
    throw Error('Set one command or URL');
  if (
    entry.command &&
    (typeof entry.command !== 'string' || basename(entry.command) === 'mcp-hub')
  )
    throw Error('Expected an upstream executable');
  if (entry.url) {
    const url = new URL(entry.url);
    if (
      !['https:', 'http:'].includes(url.protocol) ||
      url.username ||
      url.password
    )
      throw Error('Expected an HTTP(S) URL without embedded credentials');
  }
  if (
    entry.type &&
    !(entry.command ? ['stdio'] : ['http', 'sse', 'streamable-http']).includes(
      entry.type,
    )
  )
    throw Error('Unsupported transport');
  for (const key of [
    'args',
    'disabledTools',
    'enabledTools',
    'scopes',
    'envVars',
  ]) {
    if (entry[key] !== undefined && !strings(entry[key]))
      throw Error('Expected string array for ' + key);
  }
  for (const key of ['headers', 'env', 'envHeaders']) {
    if (entry[key] !== undefined && !stringMap(entry[key]))
      throw Error('Expected string map for ' + key);
  }
  for (const key of ['startup_timeout_sec', 'tool_timeout_sec']) {
    if (
      entry[key] !== undefined &&
      !(Number.isFinite(entry[key]) && entry[key] > 0 && entry[key] <= 86400)
    )
      throw Error('Expected a positive timeout in seconds for ' + key);
  }
  if (
    entry.auth !== undefined &&
    !['oauth', 'client_credentials', 'enterprise', 'workload'].includes(
      entry.auth,
    )
  )
    throw Error('Unsupported authentication mode');
  if (
    entry.dpop !== undefined &&
    (typeof entry.dpop !== 'boolean' || entry.auth !== 'oauth')
  )
    throw Error('dpop requires browser OAuth');
  if (
    entry.auth &&
    (entry.bearerTokenEnv ||
      [
        ...Object.keys(entry.headers ?? {}),
        ...Object.keys(entry.envHeaders ?? {}),
      ].some((h) => ['authorization', 'dpop'].includes(h.toLowerCase())))
  )
    throw Error('OAuth manages the Authorization and DPoP headers');
  if (
    entry.url &&
    (entry.auth ||
      entry.bearerTokenEnv ||
      Object.keys(entry.headers ?? {}).length ||
      Object.keys(entry.envHeaders ?? {}).length)
  ) {
    const endpoint = new URL(entry.url);
    if (
      endpoint.protocol === 'http:' &&
      !['127.0.0.1', 'localhost', '[::1]'].includes(endpoint.hostname)
    )
      throw Error('Credentials require HTTPS or a loopback endpoint');
  }
  if (
    entry.auth === 'workload' &&
    (!entry.expectedIssuer || !!entry.assertionEnv === !!entry.assertionFile)
  )
    throw Error('Set the workload issuer and one assertion source');
  if (entry.redirectUri) {
    const callback = new URL(entry.redirectUri);
    if (
      callback.protocol !== 'http:' ||
      callback.hostname !== '127.0.0.1' ||
      !callback.port ||
      callback.username ||
      callback.password ||
      callback.hash ||
      callback.search
    )
      throw Error('Expected a loopback OAuth redirect URI with a port');
  }
  if (entry.clientSecretEnv && !entry.expectedIssuer)
    throw Error('Pin the issuer of confidential client credentials');
  if (
    entry.tokenEndpointAuthMethod &&
    !['client_secret_basic', 'client_secret_post', 'none'].includes(
      entry.tokenEndpointAuthMethod,
    )
  )
    throw Error('Invalid token endpoint authentication method');
  if (entry.auth && !entry.url)
    throw Error('Remote authentication requires a URL');
  if (entry.auth === 'client_credentials' || entry.auth === 'enterprise') {
    if (!entry.clientId || !entry.expectedIssuer)
      throw Error(
        'Expected a client ID and registered authorization server issuer',
      );
    if (
      entry.auth === 'client_credentials' &&
      !!entry.clientSecretEnv === !!entry.privateKeyEnv
    )
      throw Error('Set a client secret or private key environment variable');
    if (
      entry.auth === 'enterprise' &&
      (!entry.idpUrl ||
        !entry.idpClientId ||
        !entry.idTokenEnv ||
        !entry.clientSecretEnv)
    )
      throw Error(
        'Expected an enterprise IdP, client registration and identity token source',
      );
  }
  for (const key of [
    'expectedIssuer',
    'idpUrl',
    'idpTokenEndpoint',
    'clientMetadataUrl',
  ])
    if (entry[key]) {
      const url = new URL(entry[key]);
      if (
        url.protocol !== 'https:' &&
        !(
          url.protocol === 'http:' &&
          ['localhost', '127.0.0.1', '[::1]'].includes(url.hostname)
        )
      )
        throw Error('Expected a secure identity endpoint');
      if (url.username || url.password || url.hash)
        throw Error('Unexpected identity endpoint component');
    }
  if (entry.enabled !== undefined && typeof entry.enabled !== 'boolean')
    throw Error('Expected boolean enabled');
  for (const key of ['cwd', 'clientId', 'bearerTokenEnv']) {
    if (entry[key] !== undefined && typeof entry[key] !== 'string')
      throw Error('Expected string for ' + key);
  }
  return entry;
}

export function readConfig() {
  const value = JSON.parse(readFileSync(configPath, 'utf8'));
  if (!object(value.mcpServers))
    throw Error('Expected an mcpServers object in config.json');
  for (const [name, entry] of Object.entries(value.mcpServers))
    validate(name, entry);
  if (
    value.agentHttp !== undefined &&
    (!object(value.agentHttp) ||
      !Number.isInteger(value.agentHttp.port) ||
      value.agentHttp.port <= 0 ||
      value.agentHttp.port > 65535 ||
      !value.agentHttp.tokenEnv ||
      typeof value.agentHttp.tokenEnv !== 'string')
  )
    throw Error('Expected agentHttp.port and agentHttp.tokenEnv');
  return value;
}

export function enabled(entry, tool) {
  return (
    !entry.disabledTools?.includes(tool) &&
    (!entry.enabledTools || entry.enabledTools.includes(tool))
  );
}

export function sourceFiles() {
  return [
    [
      'Claude Desktop',
      'Library/Application Support/Claude/claude_desktop_config.json',
    ],
    ['Claude Desktop', 'Library/Application Support/Claude/settings.json'],
    ['Claude Code', '.claude.json'],
    ['Claude Code', '.claude/mcp.json'],
    ['Cursor', '.cursor/mcp.json'],
    ['Cursor', 'Library/Application Support/Cursor/User/mcp.json'],
    ['Codex', '.codex/config.toml'],
    ['VS Code', 'Library/Application Support/Code/User/mcp.json'],
    ['Windsurf', '.codeium/windsurf/mcp_config.json'],
    ['mcporter', '.mcporter/mcporter.json'],
    ['mcporter', '.mcporter/mcporter.jsonc'],
  ].map(([label, path]) => [label, join(home, path)]);
}

export function discover(sources = sourceFiles()) {
  const entries = [],
    warnings = [];
  for (const [source, path] of sources) {
    try {
      const raw = readFileSync(path, 'utf8');
      const errors = [];
      const doc = path.endsWith('.toml')
        ? TOML.parse(raw)
        : parse(raw, errors, { allowTrailingComma: true });
      if (errors.length || !object(doc)) throw Error();
      for (const [name, value] of Object.entries(
        doc.mcpServers ?? doc.mcp_servers ?? doc.servers ?? {},
      )) {
        if (value?.enabled === false || value?.disabled === true) continue;
        try {
          // Skip entries with access controls or substitution syntax the hub cannot preserve.
          if (!object(value)) throw Error();
          const entry = { ...value };
          delete entry.disabled;
          const aliases = {
            env_vars: 'envVars',
            http_headers: 'headers',
            env_http_headers: 'envHeaders',
            bearer_token_env_var: 'bearerTokenEnv',
            baseUrl: 'url',
            serverUrl: 'url',
            enabled_tools: 'enabledTools',
            disabled_tools: 'disabledTools',
          };
          for (const [from, to] of Object.entries(aliases))
            if (from in entry) {
              entry[to] = entry[from];
              delete entry[from];
            }
          if (entry.cwd) entry.cwd = resolve(dirname(path), entry.cwd);
          else if (
            entry.command &&
            entry.args?.some(
              (arg) => arg.startsWith('./') || arg.startsWith('../'),
            )
          )
            entry.cwd = dirname(path);
          if (
            entry.command?.startsWith('./') ||
            entry.command?.startsWith('../')
          )
            entry.command = resolve(entry.cwd || dirname(path), entry.command);
          if (
            Object.values(entry.args || []).some((v) => v.includes('${')) ||
            /\$\{(?:input|workspaceFolder|command|config)[:}]/.test(
              JSON.stringify(entry),
            )
          )
            throw Error();
          validate(name, entry);
          entries.push({ source, name, entry });
        } catch {
          warnings.push(source + ' / ' + name + ' has an unsupported setting');
        }
      }
    } catch (error) {
      if (error.code !== 'ENOENT') warnings.push('Could not read ' + source);
    }
  }
  return { entries, warnings };
}

export function expand(value) {
  return value.replace(/\$\{(?:env:)?([A-Za-z_][A-Za-z_0-9]*)\}/g, (_, key) => {
    if (process.env[key] === undefined)
      throw Error('Missing environment variable ' + key);
    return process.env[key];
  });
}

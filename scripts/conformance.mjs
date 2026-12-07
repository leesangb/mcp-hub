// Run both sides of the official referee against an isolated local hub and
// a running SDK "everythingServer". All client credentials belong to fixtures.
import { spawn } from 'node:child_process';
import { createServer, request } from 'node:http';
import { once } from 'node:events';
import { createInterface } from 'node:readline';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { tmpdir } from 'node:os';
import { randomBytes } from 'node:crypto';

const reference = new URL(process.argv[2] ?? 'http://127.0.0.1:3000/mcp');
if (!['127.0.0.1', 'localhost', '[::1]'].includes(reference.hostname))
  throw Error('Provide a local SDK conformance server');
const revision = process.argv[3] ?? '2026-07-28';
if (!['2025-11-25', '2026-07-28'].includes(revision))
  throw Error('Unsupported requirements revision');
const results = mkdtempSync(join(tmpdir(), 'mcp-hub-conformance-'));
const appDirectory = join(results, 'hub');
mkdirSync(appDirectory, { mode: 0o700 });
const reserve = createServer().listen(0, '127.0.0.1');
await once(reserve, 'listening');
const port = reserve.address().port;
await new Promise((resolve) => reserve.close(resolve));
const token = randomBytes(24).toString('base64url');
writeFileSync(
  join(appDirectory, 'config.json'),
  JSON.stringify({
    agentHttp: { port, tokenEnv: 'MCP_HUB_CONFORMANCE_TOKEN' },
    mcpServers: {
      reference: {
        url: reference.href,
        toolNames: { json_schema_2020_12_tool: 'json_schema_2020_12_tool' },
      },
      jobs: {
        command: process.execPath,
        args: [resolve('tests/task-server.mjs')],
      },
    },
  }),
);
const broker = spawn(
  resolve(process.env.HUB_TEST_BIN || 'target/debug/mcp-hub'),
  ['--broker'],
  {
    env: {
      ...process.env,
      MCP_HUB_HOME: appDirectory,
      MCP_HUB_CONFORMANCE_TOKEN: token,
    },
    stdio: ['pipe', 'pipe', 'inherit'],
  },
);
const stopped = once(broker, 'exit');
let proxy;
try {
  for await (const line of createInterface({ input: broker.stdout })) {
    const status = JSON.parse(line);
    if (
      status.servers?.length === 2 &&
      status.servers.every((s) => s.status === 'Connected')
    )
      break;
    if (
      status.error ||
      status.notice ||
      status.servers?.some((s) => s.status === 'Unavailable')
    )
      throw Error(
        'Conformance upstream unavailable. Start the SDK everythingServer and check its URL.',
      );
  }
  if (broker.exitCode !== null)
    throw Error('Broker stopped before becoming ready');
  // The referee has no credential flag. Inject only our disposable test token
  // while retaining its origin and host validation cases.
  proxy = createServer((req, res) => {
    const host =
      req.headers.host === '127.0.0.1:' + proxy.address().port
        ? '127.0.0.1:' + port
        : req.headers.host;
    const upstream = request(
      {
        host: '127.0.0.1',
        port,
        path: req.url,
        method: req.method,
        headers: { ...req.headers, host, authorization: 'Bearer ' + token },
      },
      (out) => {
        res.writeHead(out.statusCode, out.headers);
        out.pipe(res);
      },
    );
    upstream.on('error', () => res.destroy());
    res.on('close', () => upstream.destroy());
    req.pipe(upstream);
  }).listen(0, '127.0.0.1');
  await once(proxy, 'listening');
  for (const args of [
    ['server', '--url', 'http://127.0.0.1:' + proxy.address().port + '/mcp'],
    ['client', '--command', 'node tests/conformance-client.mjs'],
  ]) {
    const cli = spawn(
      resolve('node_modules/.bin/conformance'),
      [
        ...args,
        '--requirements',
        revision,
        '--timeout',
        '30000',
        '-o',
        results,
      ],
      { stdio: 'inherit' },
    );
    const [code] = await once(cli, 'exit');
    if (code !== 0) process.exitCode = 1;
  }
} finally {
  proxy?.close();
  proxy?.closeAllConnections();
  broker.stdin.end();
  await stopped;
  rmSync(appDirectory, { recursive: true, force: true });
  console.log('Results in ' + results);
}

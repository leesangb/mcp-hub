import test from 'node:test';
import assert from 'node:assert/strict';
import {
  mkdtempSync,
  writeFileSync,
  readFileSync,
  rmSync,
  statSync,
} from 'node:fs';
import { join, resolve } from 'node:path';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';
import { Client } from '@modelcontextprotocol/sdk/client/index.js';
import { StdioClientTransport } from '@modelcontextprotocol/sdk/client/stdio.js';

test(
  'two agents share an imported server and enforce its saved tool policy',
  { timeout: 20000 },
  async (t) => {
    const dir = mkdtempSync('/tmp/mcp-hub-test-');
    const config = join(dir, 'config.json');
    const source = join(dir, 'codex.toml');
    writeFileSync(
      config,
      JSON.stringify({
        mcpServers: { unavailable: { command: '/no/such/mcp' } },
      }),
    );
    const entry = {
      command: process.execPath,
      args: [resolve('tests/stdio-fixture.mjs'), '--wait-for-signal'],
    };
    writeFileSync(
      source,
      '[mcp_servers.local]\ncommand = ' +
        JSON.stringify(entry.command) +
        '\nargs = ' +
        JSON.stringify(entry.args),
    );
    const backend = spawn(
      resolve(process.env.HUB_TEST_BIN || 'target/debug/mcp-hub'),
      ['--broker'],
      {
        env: { ...process.env, MCP_HUB_HOME: dir },
        stdio: ['pipe', 'pipe', 'inherit'],
      },
    );
    const exited = once(backend, 'exit');
    t.after(async () => {
      backend.stdin.end();
      await exited;
      rmSync(dir, { recursive: true, force: true });
    });
    let state;
    createInterface({ input: backend.stdout }).on('line', (line) => {
      const event = JSON.parse(line);
      if (event.servers) state = event;
    });
    const waitFor = async (predicate) => {
      for (let i = 0; i < 150; i++) {
        if (predicate(state)) return;
        await delay(30);
      }
      assert.fail('Timed out waiting for UI state: ' + JSON.stringify(state));
    };
    const send = (msg) => backend.stdin.write(JSON.stringify(msg) + '\n');
    send({ op: 'discover', path: source });
    await waitFor((s) => s?.candidates?.length === 1);
    assert.equal(state.candidates[0].name, 'local');
    send({ op: 'import', id: state.candidates[0].id });
    await waitFor((s) =>
      s?.servers?.some((x) => x.name === 'local' && x.status === 'Connected'),
    );
    assert.deepEqual(JSON.parse(readFileSync(config)).mcpServers.local, entry);
    assert.equal(statSync(config).mode & 0o777, 0o600);
    const clients = [];
    try {
      for (const name of ['a', 'b']) {
        const client = new Client({ name, version: '1' });
        await client.connect(
          new StdioClientTransport({
            command: resolve(
              process.env.HUB_TEST_BIN || 'target/debug/mcp-hub',
            ),
            args: ['--stdio'],
            env: { MCP_HUB_HOME: dir },
          }),
        );
        clients.push(client);
      }
      const [a, b] = clients;
      const { tools } = await a.listTools();
      assert.equal(tools.length, 1);
      const call = { name: tools[0].name, arguments: { text: 'hello' } };
      const first = await a.callTool(call);
      assert.match(first.content[0].text, /^hello@\d+$/);
      assert.deepEqual(await b.callTool(call), first);
      const policy = JSON.parse(readFileSync(config));
      policy.mcpServers.local.toolNames = { echo: 'repeat_text' };
      writeFileSync(config, JSON.stringify(policy));
      assert.equal((await a.listTools()).tools[0].name, 'repeat_text');
      assert.deepEqual(
        await b.callTool({ ...call, name: 'repeat_text' }),
        first,
      );
      send({ op: 'toggle', name: 'local', tool: 'echo', enabled: false });
      await waitFor(
        (s) =>
          s?.servers?.find((x) => x.name === 'local')?.tools[0]?.enabled ===
          false,
      );
      assert.deepEqual((await a.listTools()).tools, []);
      await assert.rejects(b.callTool(call), /disabled tool/);
      await assert.rejects(
        b.callTool({ ...call, name: 'repeat_text' }),
        /disabled tool/,
      );
      send({ op: 'toggle', name: 'local', tool: 'echo', enabled: true });
      await waitFor(
        (s) =>
          s?.servers?.find((x) => x.name === 'local')?.tools[0]?.enabled ===
          true,
      );
      assert.deepEqual(await b.callTool(call), first);
      writeFileSync(config, '{');
      await assert.rejects(a.callTool(call), /disabled tool/);
      assert.deepEqual((await b.listTools()).tools, []);
      backend.stdin.end();
      await exited;
      const pid = Number(first.content[0].text.split('@')[1]);
      assert.throws(() => process.kill(pid, 0), { code: 'ESRCH' });
    } finally {
      await Promise.all(clients.map((c) => c.close()));
    }
  },
);

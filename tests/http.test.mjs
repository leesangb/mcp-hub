import test from 'node:test';
import assert from 'node:assert/strict';
import { createServer } from 'node:net';
import { mkdtempSync, writeFileSync, rmSync } from 'node:fs';
import { resolve, join } from 'node:path';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { createInterface } from 'node:readline';
import {
  Client,
  StreamableHTTPClientTransport,
  SSEClientTransport,
} from '@modelcontextprotocol/client';

test(
  'loopback HTTP serves both eras, requires a bearer token, and publishes a discoverable card',
  { timeout: 15000 },
  async () => {
    const listener = createServer().listen(0, '127.0.0.1');
    await once(listener, 'listening');
    const port = listener.address().port;
    await new Promise((r) => listener.close(r));
    const dir = mkdtempSync('/tmp/mcp-hub-http-');
    const entry = {
      command: process.execPath,
      args: [resolve('tests/stdio-fixture.mjs')],
    };
    writeFileSync(
      join(dir, 'config.json'),
      JSON.stringify({
        agentHttp: { port, tokenEnv: 'LOCAL_TOKEN' },
        mcpServers: {
          test: entry,
          other: { ...entry, disabledTools: ['echo'] },
        },
      }),
    );
    const hub = spawn(
      resolve(process.env.HUB_TEST_BIN || 'target/debug/mcp-hub'),
      ['--broker'],
      {
        env: { ...process.env, MCP_HUB_HOME: dir, LOCAL_TOKEN: 'fixture' },
        stdio: ['pipe', 'pipe', 'inherit'],
      },
    );
    const done = once(hub, 'exit'),
      origin = 'http://127.0.0.1:' + port;
    try {
      const updates = createInterface({ input: hub.stdout })[
        Symbol.asyncIterator
      ]();
      let snapshot;
      do {
        snapshot = JSON.parse((await updates.next()).value);
      } while (snapshot.servers?.[0]?.status !== 'Connected');
      assert.equal((await fetch(origin + '/mcp')).status, 401);
      hub.stdin.write(JSON.stringify({ op: 'discover', url: origin }) + '\n');
      let event, candidates = snapshot.candidates;
      do {
        event = JSON.parse((await updates.next()).value);
        if (event.candidates) candidates = event.candidates;
      } while (!Object.hasOwn(event, 'discoveryFinished'));
      assert.equal(event.discoveryFailed, undefined);
      assert.deepEqual(candidates, [], 'the hub must exclude its own HTTP endpoint');
      const catalog = await (
        await fetch(origin + '/.well-known/ai-catalog.json')
      ).json();
      const card = await (await fetch(catalog.entries[0].url)).json();
      assert.equal(card.remotes[0].url, origin + '/mcp');
      const crossOrigin = await fetch(origin + '/mcp/server-card', {
        headers: { origin: 'https://app.example' },
      });
      assert.equal(crossOrigin.headers.get('access-control-allow-origin'), '*');
      for (const revision of [
        '2024-10-07',
        '2024-11-05',
        '2025-03-26',
        '2025-06-18',
      ]) {
        const old = new Client(
          { name: 'archived', version: '1' },
          {
            versionNegotiation: { mode: 'legacy' },
            supportedProtocolVersions: [revision],
          },
        );
        const transport = new SSEClientTransport(new URL(origin + '/sse'), {
          requestInit: { headers: { authorization: 'Bearer fixture' } },
        });
        try {
          await old.connect(transport);
          assert.equal(old.getNegotiatedProtocolVersion(), revision);
          assert.match(
            (
              await old.callTool({
                name: 'test__echo',
                arguments: { text: 'old' },
              })
            ).content[0].text,
            /^old@/,
          );
        } finally {
          await old.close();
        }
      }
      const scoped = new Client({ name: 'scoped', version: '1' });
      try {
        await scoped.connect(
          new StreamableHTTPClientTransport(
            new URL(origin + '/mcp?server=other'),
            { requestInit: { headers: { authorization: 'Bearer fixture' } } },
          ),
        );
        assert.deepEqual((await scoped.listTools()).tools, []);
        await assert.rejects(
          scoped.callTool({ name: 'test__echo', arguments: { text: 'hello' } }),
          /Unknown or disabled/,
        );
      } finally {
        await scoped.close();
      }
      for (const kind of ['modern', 'legacy', 'sse']) {
        const mode = kind === 'modern' ? { pin: '2026-07-28' } : 'legacy';
        const c = new Client(
          { name: 'tester', version: '1' },
          {
            versionNegotiation: { mode },
            capabilities: { elicitation: { form: {} } },
          },
        );
        c.setRequestHandler('elicitation/create', () => ({
          action: 'accept',
          content: { name: 'HTTP' },
        }));
        const Transport =
          kind === 'sse' ? SSEClientTransport : StreamableHTTPClientTransport;
        const transport = new Transport(
          new URL(origin + (kind === 'sse' ? '/sse' : '/mcp')),
          { requestInit: { headers: { authorization: 'Bearer fixture' } } },
        );
        try {
          await c.connect(transport, { timeout: 1500 });
          const {
            tools: [tool],
          } = await c.listTools(undefined, { timeout: 1500 });
          assert.equal(tool.name, 'test__echo');
          const result = await c.callTool(
            { name: tool.name, arguments: { text: 'interactive' } },
            { timeout: 2500 },
          );
          assert.equal(result.content[0].text, 'HTTP 1');
          if (transport.sessionId && transport.terminateSession)
            await transport.terminateSession();
        } finally {
          await c.close();
        }
      }
    } finally {
      hub.stdin.end();
      await done;
      rmSync(dir, { recursive: true, force: true });
    }
  },
);

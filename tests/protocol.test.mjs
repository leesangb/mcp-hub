import test from 'node:test';
import assert from 'node:assert/strict';
import { Client } from '@modelcontextprotocol/client';
import { createHash } from 'node:crypto';
import { StdioClientTransport } from '@modelcontextprotocol/client/stdio';
import { spawn } from 'node:child_process';
import { mkdtempSync, writeFileSync, rmSync } from 'node:fs';
import { resolve, join } from 'node:path';
import { createInterface } from 'node:readline';
import { once } from 'node:events';

test(
  'current and legacy agents read, complete, elicit and subscribe through one hub',
  { timeout: 20000 },
  async () => {
    const dir = mkdtempSync('/tmp/mcp-hub-eras-');
    writeFileSync(
      join(dir, 'config.json'),
      JSON.stringify({
        mcpServers: {
          second: {
            command: process.execPath,
            args: [resolve('tests/stdio-fixture.mjs')],
          },
          old: {
            toolNames: { echo: 'ask' },
            command: process.execPath,
            args: [resolve('tests/stdio-fixture.mjs')],
          },
          fixture: {
            command: process.execPath,
            args: [resolve('tests/protocol-fixture.mjs')],
          },
        },
      }),
    );
    const hub = spawn(
      resolve(process.env.HUB_TEST_BIN || 'target/debug/mcp-hub'),
      ['--broker'],
      {
        env: { ...process.env, MCP_HUB_HOME: dir },
        stdio: ['pipe', 'pipe', 'inherit'],
      },
    );
    const done = once(hub, 'exit');
    const stream = createInterface({ input: hub.stdout });
    try {
      for await (const line of stream)
        if (
          JSON.parse(line).servers?.filter((s) => s.status === 'Connected')
            .length === 3
        )
          break;
      for (const mode of [{ pin: '2026-07-28' }, 'legacy']) {
        const c = new Client(
          { name: 'reader', version: '1' },
          {
            capabilities: { elicitation: { form: {} } },
            versionNegotiation: { mode },
          },
        );
        c.setRequestHandler('elicitation/create', () => ({
          action: 'accept',
          content: { name: 'Han' },
        }));
        try {
          await c.connect(
            new StdioClientTransport({
              command: resolve(
                process.env.HUB_TEST_BIN || 'target/debug/mcp-hub',
              ),
              args: ['--stdio'],
              env: { MCP_HUB_HOME: dir },
            }),
          );
          assert.equal(
            c.getProtocolEra(),
            mode === 'legacy' ? 'legacy' : 'modern',
          );
          const {
            resources: [r],
          } = await c.listResources();
          const {
            contents: [body],
          } = await c.readResource({ uri: r.uri });
          assert.equal(body.text, 'test://docs/one');
          assert.equal(body.uri, r.uri);
          const {
            resourceTemplates: [template],
          } = await c.listResourceTemplates();
          assert.equal(template.uriTemplate.replace('{name}', 'one'), r.uri);
          const {
            prompts: [prompt],
          } = await c.listPrompts();
          assert.equal(
            (await c.getPrompt({ name: prompt.name })).messages[0].content
              .resource.uri,
            r.uri,
          );
          assert.deepEqual(
            (
              await c.complete({
                ref: { type: 'ref/prompt', name: prompt.name },
                argument: { name: 'name', value: 'new' },
              })
            ).completion.values,
            ['new-one'],
          );
          const { tools } = await c.listTools();
          assert.ok(tools.some((t) => t.name === 'old__echo'));
          assert.ok(tools.some((t) => t.name === 'second__echo'));
          await assert.rejects(
            c.callTool({ name: 'echo', arguments: { text: 'wrong' } }),
            /old__echo or second__echo/,
          );
          await assert.rejects(
            c.callTool({ name: 'ask' }),
            /fixture__ask or old__echo/,
          );
          const previous =
            'old__echo_' +
            createHash('sha256')
              .update(JSON.stringify(['old', 'echo']))
              .digest('hex')
              .slice(0, 14);
          assert.match(
            (
              await c.callTool({
                name: previous,
                arguments: { text: 'cached' },
              })
            ).content[0].text,
            /^cached@/,
          );
          const old = await c.callTool(
            {
              name: tools.find((t) => t.name.includes('old__echo')).name,
              arguments: { text: 'interactive' },
            },
            { timeout: 3000 },
          );
          assert.equal(old.content[0].text, 'Han 1');
          const parallel = await c.callTool(
            { name: 'old__echo', arguments: { text: 'two questions' } },
            { timeout: 3000 },
          );
          assert.equal(parallel.content[0].text, 'Han,Han');
          const answer = await c.callTool(
            { name: tools.find((t) => t.name === 'fixture__ask').name },
            { timeout: 3000 },
          );
          assert.equal(answer.content[0].text, 'Han');
          const changed = Promise.withResolvers();
          c.setNotificationHandler('notifications/resources/updated', (n) =>
            changed.resolve(n.params.uri),
          );
          const subscription =
            c.getProtocolEra() === 'modern'
              ? await c.listen({ resourceSubscriptions: [r.uri] })
              : await c.subscribeResource({ uri: r.uri });
          await c.callTool({
            name: tools.find((t) => t.name === 'fixture__change').name,
          });
          assert.equal(
            await Promise.race([
              changed.promise,
              new Promise((_, reject) =>
                setTimeout(() => reject(Error('No update')), 1500).unref(),
              ),
            ]),
            r.uri,
          );
          if (subscription.close) await subscription.close();
          else await c.unsubscribeResource({ uri: r.uri });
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

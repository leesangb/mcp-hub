import test from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { createInterface } from 'node:readline';
import { mkdtempSync, writeFileSync, rmSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { StdioClientTransport } from '@modelcontextprotocol/client/stdio';
import { Client } from '@modelcontextprotocol/client';
import { SkillsClient } from '@modelcontextprotocol/client/ext/skills';

test(
  'skill integrity, stable task handles, event streams and app resources survive the gateway',
  { timeout: 18000 },
  async () => {
    const dir = mkdtempSync('/tmp/mcp-hub-ext-');
    writeFileSync(
      join(dir, 'config.json'),
      JSON.stringify({
        mcpServers: {
          fixture: {
            command: process.execPath,
            args: [resolve('tests/extension-fixture.mjs')],
          },
        },
      }),
    );
    const bin = {
      command: resolve(process.env.HUB_TEST_BIN || 'target/debug/mcp-hub'),
      args: ['--stdio'],
      env: { MCP_HUB_HOME: dir },
    };
    let taskId;
    for (let round = 0; round < 2; round++) {
      const broker = spawn(
        resolve(process.env.HUB_TEST_BIN || 'target/debug/mcp-hub'),
        ['--broker'],
        {
          env: { ...process.env, MCP_HUB_HOME: dir },
          stdio: ['pipe', 'pipe', 'inherit'],
        },
      );
      const done = once(broker, 'exit'),
        raw = new StdioClientTransport(bin);
      const client = new Client(
        { name: 'skills', version: '1' },
        { versionNegotiation: { mode: { pin: '2026-07-28' } } },
      );
      try {
        for await (const line of createInterface({ input: broker.stdout }))
          if (JSON.parse(line).servers[0]?.status === 'Connected') break;
        await raw.start();
        const pending = new Map(),
          events = [];
        raw.onmessage = (m) => {
          if (m.id === undefined) events.push(m);
          else if (m.error)
            pending.get(m.id)?.reject(Error(JSON.stringify(m.error)));
          else pending.get(m.id)?.resolve(m.result);
        };
        let serial = 0;
        const rpc = async (method, params = {}) => {
          const id = ++serial,
            reply = Promise.withResolvers();
          pending.set(id, reply);
          try {
            await raw.send({
              jsonrpc: '2.0',
              id,
              method,
              params: {
                ...params,
                _meta: {
                  'io.modelcontextprotocol/protocolVersion': '2026-07-28',
                  'io.modelcontextprotocol/clientCapabilities': {
                    extensions: {
                      'io.modelcontextprotocol/tasks': {},
                      'io.modelcontextprotocol/events': {},
                    },
                  },
                },
              },
            });
            return await reply.promise;
          } finally {
            pending.delete(id);
          }
        };
        // A reconnect may start directly with tasks/get, without server/discover.
        if (round === 1) {
          const task = await rpc('tasks/get', { taskId });
          assert.equal(task.result.content[0].text, 'done');
          assert.equal(task.taskId, taskId);
          continue;
        }
        const caps = (await rpc('server/discover')).capabilities.extensions;
        assert.ok(caps['io.modelcontextprotocol/tasks']);
        assert.ok(caps['io.modelcontextprotocol/skills']);
        const {
          tools: [tool],
        } = await rpc('tools/list');
        const app = await rpc('resources/read', {
          uri: tool._meta.ui.resourceUri,
        });
        assert.equal(app.contents[0].mimeType, 'text/html;profile=mcp-app');
        const task = await rpc('tools/call', {
          name: tool.name,
          arguments: {},
        });
        assert.equal(task.resultType, 'task');
        assert.notEqual(task.taskId, 'original-id');
        taskId = task.taskId;
        await rpc('tasks/update', { taskId, inputResponses: {} });
        await rpc('tasks/cancel', { taskId });
        const {
          events: [e],
        } = await rpc('events/list');
        assert.equal(
          (
            await rpc('events/poll', {
              name: e.name,
              arguments: {},
              cursor: null,
            })
          ).events[0].name,
          e.name,
        );
        await rpc('events/stream', {
          name: e.name,
          arguments: {},
          cursor: null,
        });
        assert.deepEqual(
          events
            .filter((n) => n.method.startsWith('notifications/events/'))
            .map(
              (n) => n.params._meta['io.modelcontextprotocol/subscriptionId'],
            ),
          [serial, serial],
        );
        assert.equal(
          (await rpc('events/subscribe', { name: e.name })).id,
          'signed-original-id',
        );
        await rpc('events/unsubscribe', { name: e.name });
        const listenId = serial + 1;
        const listening = rpc('subscriptions/listen', {
          notifications: { taskIds: [taskId], eventsListChanged: true },
        }).catch(() => {});
        for (
          let i = 0;
          i < 100 &&
          !events.some((n) => n.method === 'notifications/events/list_changed');
          i++
        )
          await new Promise((resolve) => setTimeout(resolve, 10));
        const onStream = events.filter(
          (n) =>
            n.params?._meta?.['io.modelcontextprotocol/subscriptionId'] ===
            listenId,
        );
        assert.deepEqual(onStream[0]?.params.notifications.taskIds, [taskId]);
        assert.equal(onStream[0].params.notifications.eventsListChanged, true);
        assert.equal(
          onStream.find((n) => n.method === 'notifications/tasks')?.params
            .taskId,
          taskId,
        );
        assert.ok(
          onStream.some(
            (n) => n.method === 'notifications/events/list_changed',
          ),
        );
        await raw.send({
          jsonrpc: '2.0',
          method: 'notifications/cancelled',
          params: { requestId: listenId },
        });
        void listening;
        await client.connect(new StdioClientTransport(bin));
        const skills = new SkillsClient(client);
        const {
          skills: [skill],
        } = await skills.list();
        assert.equal((await skills.read(skill)).verified, true);
      } finally {
        await client.close();
        await raw.close();
        broker.stdin.end();
        await done;
        if (round === 1) rmSync(dir, { recursive: true, force: true });
      }
    }
  },
);

test(
  '2025 task handles resolve on create, list, get, result and cancel',
  { timeout: 12000 },
  async () => {
    const directory = mkdtempSync('/tmp/mcp-hub-old-tasks-');
    writeFileSync(
      join(directory, 'config.json'),
      JSON.stringify({
        mcpServers: {
          old: {
            command: process.execPath,
            args: [resolve('tests/legacy-task-fixture.mjs')],
          },
        },
      }),
    );
    const broker = spawn(
      resolve(process.env.HUB_TEST_BIN || 'target/debug/mcp-hub'),
      ['--broker'],
      {
        env: { ...process.env, MCP_HUB_HOME: directory },
        stdio: ['pipe', 'pipe', 'inherit'],
      },
    );
    const exit = once(broker, 'exit');
    const transport = new StdioClientTransport({
      command: resolve(process.env.HUB_TEST_BIN || 'target/debug/mcp-hub'),
      args: ['--stdio'],
      env: { MCP_HUB_HOME: directory },
    });
    try {
      for await (const line of createInterface({ input: broker.stdout }))
        if (JSON.parse(line).servers[0]?.status === 'Connected') break;
      await transport.start();
      let id = 0,
        notice;
      async function request(method, params) {
        const reply = Promise.withResolvers();
        transport.onmessage = (m) => {
          if (m.method === 'notifications/tasks/status') {
            notice = m.params;
            return;
          }
          if (m.method === 'elicitation/create') {
            void transport.send({
              jsonrpc: '2.0',
              id: m.id,
              result: { action: 'accept', content: { name: 'received' } },
            });
            return;
          }
          if (m.id === id) {
            if (m.error) reply.reject(Error(m.error.message));
            else reply.resolve(m.result);
          }
        };
        await transport.send({ jsonrpc: '2.0', id: ++id, method, params });
        return reply.promise;
      }
      const info = await request('initialize', {
        protocolVersion: '2025-11-25',
        clientInfo: { name: 'legacy', version: '1' },
        capabilities: {
          elicitation: { form: {} },
          tasks: { requests: { elicitation: { create: {} } } },
        },
      });
      assert.ok(info.capabilities.tasks?.requests?.tools?.call);
      await transport.send({
        jsonrpc: '2.0',
        method: 'notifications/initialized',
      });
      const { task } = await request('tools/call', {
        name: 'old__job',
        arguments: {},
        task: {},
      });
      assert.notEqual(task.taskId, 'local');
      const args = { taskId: task.taskId };
      assert.equal(
        (await request('tasks/list', {})).tasks[0].taskId,
        task.taskId,
      );
      assert.equal((await request('tasks/get', args)).status, 'working');
      const result = await request('tasks/result', args);
      assert.equal(result.content[0].text, 'received');
      assert.deepEqual(
        result._meta['io.modelcontextprotocol/related-task'],
        args,
      );
      assert.equal((await request('tasks/cancel', args)).status, 'cancelled');
      assert.equal(notice.taskId, task.taskId);
    } finally {
      await transport.close();
      broker.stdin.end();
      await exit;
      rmSync(directory, { recursive: true, force: true });
    }
  },
);

test(
  'Tasks translate in both directions, including a pending input on each generation',
  { timeout: 15000 },
  async () => {
    const directory = mkdtempSync('/tmp/mcp-hub-task-versions-');
    const fixture = (file) => ({
      command: process.execPath,
      args: [resolve('tests/' + file)],
    });
    writeFileSync(
      join(directory, 'config.json'),
      JSON.stringify({
        mcpServers: {
          old: fixture('legacy-task-fixture.mjs'),
          current: fixture('task-server.mjs'),
        },
      }),
    );
    const broker = spawn(
      resolve(process.env.HUB_TEST_BIN || 'target/debug/mcp-hub'),
      ['--broker'],
      {
        env: { ...process.env, MCP_HUB_HOME: directory },
        stdio: ['pipe', 'pipe', 'inherit'],
      },
    );
    const done = once(broker, 'exit');
    try {
      for await (const line of createInterface({ input: broker.stdout }))
        if (
          JSON.parse(line).servers.filter((s) => s.status === 'Connected')
            .length === 2
        )
          break;
      for (const era of ['modern', 'legacy']) {
        const capabilities = {
          elicitation: { form: {} },
          extensions: { 'io.modelcontextprotocol/tasks': {} },
        };
        const channel = new StdioClientTransport({
          command: resolve(process.env.HUB_TEST_BIN || 'target/debug/mcp-hub'),
          args: ['--stdio'],
          env: { MCP_HUB_HOME: directory },
        });
        await channel.start();
        let count = 0;
        const meta =
          era === 'modern'
            ? {
                'io.modelcontextprotocol/protocolVersion': '2026-07-28',
                'io.modelcontextprotocol/clientCapabilities': capabilities,
              }
            : {};
        let questions = 0;
        const waiting = new Map();
        channel.onmessage = (frame) => {
          if (frame.method === 'elicitation/create') {
            questions++;
            void channel.send({
              jsonrpc: '2.0',
              id: frame.id,
              result: {
                action: 'accept',
                content: { name: 'Kim', confirm: true },
              },
            });
            return;
          }
          const pending = waiting.get(frame.id);
          if (frame.error) pending?.reject(Error(frame.error.message));
          else pending?.resolve(frame.result);
          waiting.delete(frame.id);
        };
        async function request(method, params) {
          const id = ++count,
            reply = Promise.withResolvers();
          waiting.set(id, reply);
          await channel.send({
            jsonrpc: '2.0',
            id,
            method,
            params: { ...params, _meta: meta },
          });
          return reply.promise;
        }
        try {
          if (era === 'legacy') {
            const init = await request('initialize', {
              protocolVersion: '2025-11-25',
              clientInfo: { name: 'old', version: '1' },
              capabilities,
            });
            assert.ok(init.capabilities.tasks);
            await channel.send({
              jsonrpc: '2.0',
              method: 'notifications/initialized',
            });
            const { task } = await request('tools/call', {
              name: 'current__confirm_delete',
              arguments: { filename: 'a' },
              task: {},
            });
            const answers = await Promise.all([
              request('tasks/result', { taskId: task.taskId }),
              request('tasks/result', { taskId: task.taskId }),
            ]);
            assert.equal(questions, 1);
            assert.deepEqual(answers[0], answers[1]);
            assert.equal(answers[0].content[0].text, 'Confirmed');
          } else {
            const discovery = await request('server/discover', {});
            assert.ok(
              discovery.capabilities.extensions[
                'io.modelcontextprotocol/tasks'
              ],
            );
            const created = await request('tools/call', {
              name: 'old__job',
              arguments: { askLater: true },
            });
            assert.equal(created.resultType, 'task');
            const args = { taskId: created.taskId };
            let task = await request('tasks/get', args);
            for (let i = 0; i < 50 && !task.inputRequests; i++) {
              await new Promise((r) => setTimeout(r, 20));
              task = await request('tasks/get', args);
            }
            assert.equal(task.status, 'input_required');
            const [key] = Object.keys(task.inputRequests);
            await request('tasks/update', {
              ...args,
              inputResponses: {
                [key]: { action: 'accept', content: { name: 'Kim' } },
              },
            });
            for (let i = 0; i < 50 && task.status !== 'completed'; i++) {
              await new Promise((r) => setTimeout(r, 20));
              task = await request('tasks/get', args);
            }
            assert.equal(task.result.content[0].text, 'Kim');
          }
        } finally {
          await channel.close();
        }
      }
    } finally {
      broker.stdin.end();
      await done;
      rmSync(directory, { recursive: true, force: true });
    }
  },
);

test(
  'two disconnected agents can resume legacy jobs with identical upstream IDs',
  { timeout: 10000 },
  async () => {
    const { NativeHub } = await import('./native-hub.mjs');
    const hub = new NativeHub('origin', {
      command: process.execPath,
      args: [resolve('tests/legacy-task-fixture.mjs')],
    });
    hub.clientCapabilities = {
      elicitation: { form: {} },
      extensions: { 'io.modelcontextprotocol/tasks': {} },
    };
    try {
      await hub.refresh();
      const handles = [];
      for (let index = 0; index < 2; index++) {
        const job = await hub.call({
          name: 'origin__job',
          arguments: { askLater: true },
        });
        assert.equal(job.resultType, 'task');
        handles.push(job.taskId);
        hub.disconnect();
      }
      assert.notEqual(handles[0], handles[1]);
      for (const [index, taskId] of handles.entries()) {
        let task;
        for (let i = 0; i < 60; i++) {
          task = await hub.request('tasks/get', { taskId });
          if (task.inputRequests) break;
          await new Promise((resolve) => setTimeout(resolve, 10));
        }
        assert.equal(task.status, 'input_required');
        const [key] = Object.keys(task.inputRequests);
        const name = 'agent-' + index;
        await hub.request('tasks/update', {
          taskId,
          inputResponses: { [key]: { action: 'accept', content: { name } } },
        });
        task = await hub.request('tasks/get', { taskId });
        assert.equal(task.result.content[0].text, name);
      }
    } finally {
      await hub.close();
    }
  },
);

import { startModernJob, modernJob } from './task-versions.mjs';
import { taskExtension } from './tasks.mjs';
import { argumentHeaders } from './extension-methods.mjs';
import { z } from 'zod';
import { ProtocolError } from '@modelcontextprotocol/server';
import {
  CreateTaskResultV1Schema,
  TaskV1Schema,
} from '@modelcontextprotocol/ext-tasks/core/v1';
import { taskHandle, taskOwner } from './tasks.mjs';
import { contentUris } from './names.mjs';

export const legacyTaskMethods = new Set([
  'tasks/get',
  'tasks/result',
  'tasks/list',
  'tasks/cancel',
]);
export const legacyPrefix = 'local.mcp-hub/legacy/';
export function installLegacyTasks(server, online, hub, owner, sendFrame) {
  const sources = () =>
    online().filter(
      (s) =>
        s.client.getNegotiatedProtocolVersion() === '2025-11-25' &&
        s.client.getServerCapabilities().tasks,
    );
  const caps = sources().map((s) => s.client.getServerCapabilities().tasks);
  const modern = () =>
    online().filter(
      (s) => s.client.getServerCapabilities()?.extensions?.[taskExtension],
    );
  if (modern().length)
    caps.push({ cancel: {}, requests: { tools: { call: {} } } });
  if (!caps.length) return;
  server.registerCapabilities({
    tasks: {
      ...(caps.some((c) => c.list) && { list: {} }),
      ...(caps.some((c) => c.cancel) && { cancel: {} }),
      ...(caps.some((c) => c.requests?.tools?.call) && {
        requests: { tools: { call: {} } },
      }),
    },
  });
  const peers = new Map(),
    observed = new Map();
  function observe(source, peer) {
    if (observed.has(peer)) return;
    const listener = (n) =>
      void sendFrame({
        jsonrpc: '2.0',
        method: n.method,
        params: { ...n.params, taskId: taskHandle(source, n.params.taskId) },
      }).catch(() => {});
    peer.taskUpdates.on('status', listener);
    observed.set(peer, listener);
  }
  owner.once('close', () => {
    for (const [peer, listener] of observed)
      peer.taskUpdates.off('status', listener);
  });

  owner.once('close', () => {
    for (const p of peers.values()) void p.peer.close();
    peers.clear();
  });
  function connection(source) {
    const capabilities = server.getClientCapabilities() ?? {};
    if (
      !capabilities.roots &&
      !capabilities.sampling &&
      !capabilities.elicitation
    ) {
      observe(source, source);
      return source;
    }
    if (peers.has(source)) return peers.get(source).ready;
    const reverse = ({ method, params }, context) => {
      const { _meta, task, ...args } = params ?? {};
      const related = _meta?.['io.modelcontextprotocol/related-task'];
      const meta = related
        ? {
            ..._meta,
            'io.modelcontextprotocol/related-task': {
              taskId: taskHandle(source, related.taskId),
            },
          }
        : _meta;
      const options = { signal: context.mcpReq.signal };
      const data = { ...args, ...(meta && { _meta: meta }) };
      if (method === 'roots/list') return server.listRoots(data, options);
      if (method === 'sampling/createMessage')
        return server.createMessage(data, options);
      return server.elicitInput(data, options);
    };
    const peer = source.forAgent(capabilities, reverse);
    observe(source, peer);
    peer.legacyTaskReceiver = true;
    const ready = peer
      .open(false)
      .then(() => peer)
      .catch(async (e) => {
        peers.delete(source);
        await peer.close();
        throw e;
      });
    peers.set(source, { peer, ready });
    return ready;
  }
  const params = z.looseObject({});
  server.setRequestHandler(
    legacyPrefix + 'tools/call',
    { params },
    async (args, ctx) => {
      hub.sync();
      const route = hub.lookupTool(args.name);
      if (route && modern().includes(route.server))
        return startModernJob(
          route.server,
          { ...args, name: route.original },
          server,
          {
            signal: ctx.mcpReq.signal,
            headers: argumentHeaders(route.tool.inputSchema, args.arguments),
          },
        );
      if (
        !route ||
        !sources().includes(route.server) ||
        !route.server.client.getServerCapabilities().tasks.requests?.tools
          ?.call ||
        route.tool.execution?.taskSupport === 'forbidden'
      )
        throw new ProtocolError(-32602, 'Tool cannot run as a task');
      const up = await connection(route.server);
      hub.sync();
      if (hub.lookupTool(args.name)?.server !== route.server)
        throw new ProtocolError(-32602, 'Unknown or disabled tool');
      const result = await up.wire.request(
        'tools/call',
        { ...args, name: route.original },
        { signal: ctx.mcpReq.signal },
      );
      if (!CreateTaskResultV1Schema.safeParse(result).success)
        throw new ProtocolError(-32603, 'Invalid upstream task');
      return {
        ...result,
        task: {
          ...result.task,
          taskId: taskHandle(route.server, result.task.taskId),
        },
      };
    },
  );
  for (const method of legacyTaskMethods)
    server.setRequestHandler(
      legacyPrefix + method,
      { params },
      async (args, ctx) => {
        const opts = { signal: ctx.mcpReq.signal };
        if (method === 'tasks/list') {
          const tasks = [];
          for (const source of sources().filter(
            (s) => s.client.getServerCapabilities().tasks.list,
          )) {
            const seen = new Set();
            let cursor;
            do {
              const up = await connection(source);
              const page = await up.wire.request(
                method,
                { ...args, cursor },
                opts,
              );
              for (const task of page.tasks)
                tasks.push({
                  ...TaskV1Schema.parse(task),
                  taskId: taskHandle(source, task.taskId),
                });
              cursor = page.nextCursor;
              if (seen.has(cursor))
                throw new ProtocolError(-32603, 'Repeated task cursor');
              seen.add(cursor);
            } while (cursor);
          }
          return { tasks };
        }
        const { source, id } = taskOwner(
          [...sources(), ...modern()],
          args.taskId,
        );
        if (modern().includes(source))
          return modernJob(source, id, args.taskId, method, server, opts);
        if (
          method === 'tasks/cancel' &&
          !source.client.getServerCapabilities().tasks.cancel
        )
          throw new ProtocolError(-32601, 'Task cancellation unavailable');
        const up = await connection(source);
        const result = await up.wire.request(
          method,
          { ...args, taskId: id },
          opts,
        );
        if (method === 'tasks/result')
          return {
            ...result,
            ...(result.content && {
              content: result.content.map((x) => contentUris(source.name, x)),
            }),
            ...(result._meta?.['io.modelcontextprotocol/related-task'] && {
              _meta: {
                ...result._meta,
                'io.modelcontextprotocol/related-task': { taskId: args.taskId },
              },
            }),
          };
        return {
          ...result,
          ...TaskV1Schema.parse(result),
          taskId: args.taskId,
        };
      },
    );
}

import { legacyTaskSource, legacyJob } from './task-versions.mjs';
import {
  ProtocolError,
  SUBSCRIPTION_ID_META_KEY,
  CLIENT_CAPABILITIES_META_KEY,
} from '@modelcontextprotocol/server';
import { z } from 'zod';
import { taskExtension, taskOwner, presentTask } from './tasks.mjs';
import { alias } from './names.mjs';

export const eventsExtension = 'io.modelcontextprotocol/events';
export const methodPrefix = 'local.mcp-hub/';
export const taskMethods = new Set([
  'tasks/get',
  'tasks/update',
  'tasks/cancel',
]);
export const eventMethods = [
  'events/poll',
  'events/stream',
  'events/subscribe',
  'events/unsubscribe',
];
const paramsSchema = z.looseObject({});
export function field(value) {
  const s = String(value);
  return s &&
    s.trim() === s &&
    /^[\x20-\x7e\t]*$/.test(s) &&
    !/^=\?base64\?.*\?=$/.test(s)
    ? s
    : '=?base64?' + Buffer.from(s).toString('base64') + '?=';
}
export function decodedField(value) {
  if (value == null || !value.startsWith('=?base64?')) return value;
  const match = /^=\?base64\?([a-zA-Z0-9+/]*={0,2})\?=$/.exec(value);
  if (!match) return undefined;
  const bytes = Buffer.from(match[1], 'base64');
  if (bytes.toString('base64') !== match[1]) return undefined;
  try {
    return new TextDecoder('utf-8', { fatal: true }).decode(bytes);
  } catch {
    return undefined;
  }
}
function declarations(
  schema,
  path = [],
  reachable = true,
  seen = new Set(),
  out = [],
) {
  if (!schema || typeof schema !== 'object') return out;
  if (Object.hasOwn(schema, 'x-mcp-header')) {
    const name = schema['x-mcp-header'];
    if (
      !reachable ||
      !path.length ||
      typeof name !== 'string' ||
      !/^[!#$%&'*+.^_`|~a-zA-Z0-9-]+$/.test(name) ||
      seen.has(name.toLowerCase()) ||
      !['string', 'boolean', 'integer'].includes(schema.type)
    )
      throw Error('Invalid x-mcp-header');
    seen.add(name.toLowerCase());
    out.push({ name, path });
  }
  for (const [k, v] of Object.entries(schema)) {
    if (k === 'properties') {
      for (const [key, child] of Object.entries(v ?? {}))
        declarations(child, [...path, key], reachable, seen, out);
    } else if (typeof v === 'object') {
      declarations(v, path, false, seen, out);
    }
  }
  return out;
}
export function argumentHeaders(schema, args) {
  const headers = {};
  for (const { name, path } of declarations(schema)) {
    let value = args;
    for (const part of path)
      value = value && Object.hasOwn(value, part) ? value[part] : undefined;
    if (['number', 'string', 'boolean'].includes(typeof value))
      headers['Mcp-Param-' + name] = field(value);
  }
  return headers;
}
export function validateArgumentHeaders(expected, headers) {
  const allowed = new Headers(expected);
  for (const [name, value] of allowed)
    if (decodedField(headers.get(name)) !== decodedField(value))
      throw new ProtocolError(
        -32020,
        'Mirrored argument does not match the request',
      );
  for (const [name] of headers)
    if (name.startsWith('mcp-param-') && !allowed.has(name))
      throw new ProtocolError(-32020, 'Unexpected mirrored argument');
}
export function installExtensions(server, era, online, outbound, sendFrame) {
  const supporting = (id) =>
    online().filter((s) => s.client.getServerCapabilities()?.extensions?.[id]);
  if (era !== 'modern') return;
  const taskSources = () =>
    online().filter(
      (s) =>
        legacyTaskSource(s) ||
        s.client.getServerCapabilities()?.extensions?.[taskExtension],
    );
  if (taskSources().length) {
    server.registerCapabilities({ extensions: { [taskExtension]: {} } });
    for (const method of taskMethods)
      server.setRequestHandler(
        methodPrefix + method,
        { params: paramsSchema },
        async (params, ctx) => {
          if (
            !ctx.mcpReq.envelope?.[CLIENT_CAPABILITIES_META_KEY]?.extensions?.[
              taskExtension
            ]
          )
            throw new ProtocolError(-32021, 'Client must declare Tasks', {
              requiredCapabilities: { extensions: { [taskExtension]: {} } },
            });
          const { source, id } = taskOwner(taskSources(), params.taskId);
          const args = outbound({ ...params, taskId: id }, ctx, source);
          if (method === 'tasks/update')
            args.inputResponses =
              ctx.mcpReq.inputResponses ?? params.inputResponses;
          if (legacyTaskSource(source))
            return legacyJob(source, id, params.taskId, method, args, {
              signal: ctx.mcpReq.signal,
            });
          const result = await source.wire.request(method, args, {
            signal: ctx.mcpReq.signal,
            headers: { 'Mcp-Name': field(id) },
          });
          return presentTask(source, result, params.taskId);
        },
      );
  }
  if (!supporting(eventsExtension).length) return;
  server.registerCapabilities({
    extensions: {
      [eventsExtension]: {
        listChanged: supporting(eventsExtension).some(
          (s) =>
            s.client.getServerCapabilities().extensions[eventsExtension]
              .listChanged,
        ),
      },
    },
  });
  let routes = new Map();
  async function list(params, ctx) {
    const all = [];
    for (const source of supporting(eventsExtension)) {
      const seen = new Set();
      let cursor;
      do {
        const page = await source.wire.request(
          'events/list',
          outbound({ ...params, cursor }, ctx, source),
          { signal: ctx.mcpReq.signal },
        );
        for (const event of page.events) {
          try {
            declarations(event.inputSchema);
          } catch {
            continue;
          }
          all.push({ source, event });
        }
        cursor = page.nextCursor;
        if (seen.has(cursor))
          throw new ProtocolError(-32603, 'Repeated event cursor');
        seen.add(cursor);
      } while (cursor);
    }
    const counts = new Map(),
      next = new Map();
    for (const { event } of all)
      counts.set(event.name, (counts.get(event.name) ?? 0) + 1);
    for (const { source, event } of all) {
      const name =
        counts.get(event.name) === 1
          ? event.name
          : alias(source.name, event.name);
      // Webhook occurrences are signed out-of-band by the original server.
      const delivery =
        name === event.name
          ? event.delivery
          : event.delivery.filter((x) => x !== 'webhook');
      if (delivery.length)
        next.set(name, { source, event: { ...event, delivery }, name });
    }
    routes = next;
    return {
      events: [...routes.values()].map((r) => ({ ...r.event, name: r.name })),
      ttlMs: 0,
      cacheScope: 'private',
    };
  }
  server.setRequestHandler('events/list', { params: paramsSchema }, list);
  for (const method of eventMethods)
    server.setRequestHandler(
      method,
      { params: paramsSchema },
      async (params, ctx) => {
        await list({}, ctx);
        const route = routes.get(params.name);
        if (!route) throw new ProtocolError(-32023, 'Unknown event type');
        const { source, event, name } = route;
        const delivery =
          method === 'events/poll'
            ? 'poll'
            : method === 'events/stream'
              ? 'push'
              : 'webhook';
        if (!event.delivery.includes(delivery))
          throw new ProtocolError(-32602, 'Unsupported delivery mode');
        const args = outbound({ ...params, name: event.name }, ctx, source);
        const mirrored = argumentHeaders(event.inputSchema, params.arguments);
        if (ctx.http?.req)
          validateArgumentHeaders(mirrored, ctx.http.req.headers);
        const result = await source.wire.request(method, args, {
          signal: ctx.mcpReq.signal,
          timeout: delivery === 'push' ? 0 : 60000,
          headers: {
            ...mirrored,
            'Mcp-Name': field(event.name),
          },
          event: (frame) => {
            if (!frame.method.startsWith('notifications/events/')) return;
            void sendFrame({
              ...frame,
              params: {
                ...frame.params,
                ...(frame.params.name && { name }),
                _meta: {
                  ...frame.params._meta,
                  [SUBSCRIPTION_ID_META_KEY]: ctx.mcpReq.id,
                },
              },
            }).catch(() => {});
          },
        });
        if (result.events)
          return {
            ...result,
            events: result.events.map((e) => ({ ...e, name })),
          };
        if (delivery === 'push')
          return {
            ...result,
            _meta: {
              ...result._meta,
              [SUBSCRIPTION_ID_META_KEY]: ctx.mcpReq.id,
            },
          };
        return result;
      },
    );
}

export async function subscribeExtensions(
  hub,
  params,
  downstreamId,
  send,
  signal,
) {
  const requested = params.notifications;
  const capabilities =
    params._meta?.[CLIENT_CAPABILITIES_META_KEY]?.extensions ?? {};
  const sources = [...hub.sources.values()].filter((s) => s.client);
  const groups = new Map();
  function group(source) {
    if (!groups.has(source))
      groups.set(source, { ids: new Map(), events: false });
    return groups.get(source);
  }
  if (capabilities[taskExtension])
    for (const handle of requested.taskIds ?? []) {
      try {
        const { source, id } = taskOwner(sources, handle);
        group(source).ids.set(id, handle);
      } catch {}
    }
  if (requested.eventsListChanged && capabilities[eventsExtension])
    for (const source of sources) {
      if (
        source.client.getServerCapabilities()?.extensions?.[eventsExtension]
          ?.listChanged
      )
        group(source).events = true;
    }
  const honored = {};
  await Promise.all(
    [...groups].map(async ([source, { ids, events }]) => {
      if (legacyTaskSource(source)) {
        for (const [binding, handle] of ids) {
          const peer =
            typeof binding === 'string'
              ? source
              : source.taskConnections?.get(binding.connection);
          if (!peer?.client) continue;
          const id = typeof binding === 'string' ? binding : binding.native;
          const notify = (n) => {
            if (n.params.taskId === id && !signal.aborted)
              void send({
                jsonrpc: '2.0',
                method: 'notifications/tasks',
                params: {
                  taskId: handle,
                  status: n.params.status,
                  _meta: { [SUBSCRIPTION_ID_META_KEY]: downstreamId },
                },
              }).catch(() => {});
          };
          peer.taskUpdates.on('status', notify);
          signal.addEventListener(
            'abort',
            () => peer.taskUpdates.off('status', notify),
            { once: true },
          );
          (honored.taskIds ??= []).push(handle);
        }
        return;
      }
      const opened = Promise.withResolvers();
      const deadline = AbortSignal.timeout(5000);
      let acknowledged = false;
      const abort = new AbortController();
      const expire = () => {
        if (!acknowledged) abort.abort();
      };
      deadline.addEventListener('abort', expire, { once: true });
      const onEvent = (frame) => {
        if (frame.method === 'notifications/subscriptions/acknowledged') {
          const accepted = frame.params.notifications;
          if (accepted.eventsListChanged && events)
            honored.eventsListChanged = true;
          const handles = (accepted.taskIds ?? [])
            .filter((id) => ids.has(id))
            .map((id) => ids.get(id));
          if (handles.length)
            honored.taskIds = [...(honored.taskIds ?? []), ...handles];
          acknowledged = true;
          opened.resolve();
          return;
        }
        if (!acknowledged || signal.aborted) return;
        if (
          frame.method === 'notifications/tasks' &&
          !ids.has(frame.params?.taskId)
        )
          return;
        if (
          ![
            'notifications/tasks',
            'notifications/events/list_changed',
          ].includes(frame.method)
        )
          return;
        const body =
          frame.method === 'notifications/tasks'
            ? presentTask(source, frame.params, ids.get(frame.params.taskId))
            : frame.params;
        void send({
          ...frame,
          params: {
            ...body,
            _meta: { ...body?._meta, [SUBSCRIPTION_ID_META_KEY]: downstreamId },
          },
        }).catch(() => {});
      };
      const notifications = {
        ...(ids.size && { taskIds: [...ids.keys()] }),
        ...(events && { eventsListChanged: true }),
      };
      void source.wire
        .request(
          'subscriptions/listen',
          { notifications, _meta: params._meta },
          {
            signal: AbortSignal.any([signal, abort.signal]),
            timeout: 0,
            event: onEvent,
          },
        )
        .then(opened.resolve, opened.resolve)
        .finally(() => deadline.removeEventListener('abort', expire));
      await opened.promise;
    }),
  );
  return honored;
}

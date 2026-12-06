// Normalize the changes between the legacy Tasks experiment and the current
// extension only at the gateway boundary. Keep upstream task state authoritative.
import { randomUUID } from 'node:crypto';
import { setTimeout as wait } from 'node:timers/promises';
import {
  ProtocolError,
  CLIENT_CAPABILITIES_META_KEY,
} from '@modelcontextprotocol/server';
import { TaskV1Schema } from '@modelcontextprotocol/ext-tasks/core/v1';
import { taskExtension, presentTask, taskHandle } from './tasks.mjs';
import { contentUris } from './names.mjs';

export function legacyTaskSource(source) {
  return (
    source.client?.getNegotiatedProtocolVersion() === '2025-11-25' &&
    !!source.client.getServerCapabilities()?.tasks?.requests?.tools?.call
  );
}
function v2Fields(task) {
  const { ttl, pollInterval, ...rest } = TaskV1Schema.parse(task);
  return {
    ...rest,
    ttlMs: ttl,
    ...(pollInterval !== undefined && { pollIntervalMs: pollInterval }),
  };
}
function v1Fields(task, publicId) {
  const {
    taskId,
    status,
    statusMessage,
    createdAt,
    lastUpdatedAt,
    ttlMs,
    pollIntervalMs,
  } = task;
  return {
    taskId: publicId ?? taskId,
    status,
    statusMessage,
    createdAt,
    lastUpdatedAt,
    ttl: ttlMs,
    pollInterval: pollIntervalMs,
  };
}
export async function startLegacyJob(source, up, params, opts) {
  const { _meta, requestState, inputResponses, ...call } = params;
  const result = await up.wire.request(
    'tools/call',
    { ...call, task: {} },
    { signal: opts.signal },
  );
  if (!result.task) return result;
  const task = v2Fields(result.task);

  const binding =
    up === source
      ? task.taskId
      : {
          native: task.taskId,
          connection: (up.taskConnectionId ??= randomUUID()),
        };
  if (up !== source) {
    source.taskConnections ??= new Map();
    source.taskConnections.set(binding.connection, up);
  }
  const handle = taskHandle(source, binding);
  if (up !== source) {
    (up.publishedLegacyIds ??= new Set()).add(task.taskId);
    (source.convertedJobs ??= new Map()).set(handle, {
      binding,
      handle,
      peer: up,
      expires:
        task.ttlMs === null
          ? Infinity
          : Date.parse(task.createdAt) + task.ttlMs,
    });
  }
  return { ...task, taskId: handle, resultType: 'task' };
}
export function taskInput(peer, request, signal, active) {
  const related =
    request.params?._meta?.['io.modelcontextprotocol/related-task']?.taskId;
  if (!related || (active && !peer.publishedLegacyIds?.has(related))) return;
  const key = randomUUID(),
    answer = Promise.withResolvers();
  peer.taskInputs ??= new Map();
  if (!peer.taskInputs.has(related)) peer.taskInputs.set(related, new Map());
  const items = peer.taskInputs.get(related);
  const { _meta, task, ...params } = request.params ?? {};
  items.set(key, { request: { method: request.method, params }, answer });
  const abort = () =>
    answer.reject(new ProtocolError(-32000, 'Upstream input cancelled'));
  if (signal.aborted) abort();
  else signal.addEventListener('abort', abort, { once: true });
  return answer.promise.finally(() => {
    signal.removeEventListener('abort', abort);
    items.delete(key);
    if (!items.size) peer.taskInputs.delete(related);
  });
}
export async function legacyJob(source, binding, handle, method, params, opts) {
  const connection =
    typeof binding === 'string'
      ? source
      : source.taskConnections?.get(binding.connection);
  const record = source.convertedJobs?.get(handle);
  if (record?.expires <= Date.now()) {
    releaseJob(record);
    source.convertedJobs.delete(handle);
    throw new ProtocolError(-32602, 'Expired task');
  }
  if (record?.snapshot) {
    if (method === 'tasks/get') return record.snapshot;
    return { resultType: 'complete' };
  }
  if (!connection?.client)
    throw new ProtocolError(
      -32602,
      'The originating task connection has closed',
    );
  const peer = connection;
  const id = typeof binding === 'string' ? binding : binding.native;
  const inputs = peer.taskInputs?.get(id);
  if (method === 'tasks/update') {
    for (const [k, value] of Object.entries(params.inputResponses ?? {}))
      inputs?.get(k)?.answer.resolve(value);
    return { resultType: 'complete' };
  }
  if (method === 'tasks/cancel') {
    const cancelled = await peer.wire.request(method, { taskId: id }, opts);
    if (record && cancelled.status === 'cancelled') {
      record.snapshot = {
        ...v2Fields(cancelled),
        taskId: handle,
        resultType: 'complete',
      };
      releaseJob(record);
    }
    for (const item of inputs?.values() ?? [])
      item.answer.reject(Error('Task cancelled'));
    return { resultType: 'complete' };
  }
  const task = v2Fields(
    await peer.wire.request('tasks/get', { taskId: id }, opts),
  );
  const snapshot = { ...task, resultType: 'complete', taskId: handle };
  if (task.status === 'input_required' && !inputs?.size) {
    const inFlight = (peer.taskResultRequests ??= new Map());
    if (!inFlight.has(id)) {
      const response = peer.wire.request(
        'tasks/result',
        { taskId: id },
        { timeout: 0 },
      );
      inFlight.set(id, response);
      response.catch(() => {});
    }
  }
  if (inputs?.size)
    return {
      ...snapshot,
      status: 'input_required',
      inputRequests: Object.fromEntries(
        [...inputs].map(([k, v]) => [k, v.request]),
      ),
    };
  function terminal(value) {
    peer.taskResultRequests?.delete(id);
    if (record) {
      record.snapshot = value;
      releaseJob(record);
    }
    return value;
  }
  if (task.status === 'cancelled') return terminal(snapshot);
  if (task.status === 'completed' || task.status === 'failed') {
    try {
      const result = await (peer.taskResultRequests?.get(id) ??
        peer.wire.request('tasks/result', { taskId: id }, opts));
      if (task.status === 'failed')
        return terminal({
          ...snapshot,
          error: {
            code: -32603,
            message: task.statusMessage ?? 'Upstream task failed',
          },
        });
      const meta = { ...result._meta };
      delete meta['io.modelcontextprotocol/related-task'];
      return terminal({
        ...snapshot,
        result: {
          ...result,
          _meta: meta,
          content: result.content?.map((x) => contentUris(source.name, x)),
        },
      });
    } catch (error) {
      if (task.status !== 'failed') throw error;
      return terminal({
        ...snapshot,
        error: {
          code: error.code ?? -32603,
          message: error.message,
          data: error.data,
        },
      });
    }
  }
  // A v1 server can mark a task input_required ahead of the actual callback.
  return task.status === 'input_required'
    ? { ...snapshot, status: 'working' }
    : snapshot;
}

function releaseJob(record) {
  const peer = record.peer;
  if (!peer) return;
  peer.publishedLegacyIds?.delete(record.binding.native);
  peer.taskResultRequests?.delete(record.binding.native);
  record.peer = undefined;
  if (!peer.publishedLegacyIds?.size && peer.detached) void peer.close();
}
export function sweepConvertedJobs(source) {
  for (const [handle, record] of source.convertedJobs ?? []) {
    if (
      record.expires <= Date.now() ||
      (record.peer?.dead && !record.snapshot)
    ) {
      releaseJob(record);
      source.convertedJobs.delete(handle);
      continue;
    }
    if (record.peer?.detached && !record.checking && !record.snapshot) {
      record.checking = legacyJob(
        source,
        record.binding,
        handle,
        'tasks/get',
        {},
        { timeout: 5000 },
      )
        .catch((e) => {
          if (e.code === -32602) {
            releaseJob(record);
            source.convertedJobs.delete(handle);
          }
        })
        .finally(() => {
          record.checking = undefined;
        });
    }
  }
}

async function collect(inputs, server, opts) {
  return Object.fromEntries(
    await Promise.all(
      Object.entries(inputs).map(async ([key, { method, params }]) => {
        if (method === 'elicitation/create')
          return [key, await server.elicitInput(params, opts)];
        if (method === 'sampling/createMessage')
          return [key, await server.createMessage(params, opts)];
        if (method === 'roots/list')
          return [key, await server.listRoots(params, opts)];
        throw new ProtocolError(-32601, 'Unknown task input method');
      }),
    ),
  );
}
function modernParams(params, server) {
  const caps = server.getClientCapabilities() ?? {};
  return {
    ...params,
    _meta: {
      ...params._meta,
      [CLIENT_CAPABILITIES_META_KEY]: {
        ...caps,
        extensions: { ...caps.extensions, [taskExtension]: {} },
      },
    },
  };
}
export async function startModernJob(source, args, server, opts) {
  const { task, ...native } = args;
  const params = modernParams(native, server);
  let result = await source.wire.request('tools/call', params, opts);
  while (result.resultType === 'input_required') {
    const inputResponses = await collect(result.inputRequests, server, opts);
    result = await source.wire.request(
      'tools/call',
      { ...params, inputResponses, requestState: result.requestState },
      opts,
    );
  }
  if (result.resultType !== 'task')
    return {
      ...result,
      content: result.content?.map((x) => contentUris(source.name, x)),
    };
  const published = presentTask(source, result);
  return { task: v1Fields(result, published.taskId) };
}
export async function modernJob(source, id, handle, method, server, opts) {
  const params = modernParams({ taskId: id }, server);
  if (method === 'tasks/cancel')
    await source.wire.request(method, params, opts);
  for (;;) {
    const task = await source.wire.request('tasks/get', params, opts);
    if (method !== 'tasks/result') return v1Fields(task, handle);
    if (task.status === 'completed')
      return {
        ...presentTask(source, task, handle).result,
        _meta: {
          ...task.result?._meta,
          'io.modelcontextprotocol/related-task': { taskId: handle },
        },
      };
    if (task.status === 'failed' || task.status === 'cancelled')
      throw new ProtocolError(
        task.error?.code ?? -32603,
        task.error?.message ?? 'Task cancelled',
        task.error?.data,
      );
    if (task.status === 'input_required') {
      const pending = (source.taskFulfillment ??= new Map());
      // Another result waiter can observe the same input snapshot while the
      // first agent is answering. Re-read under the per-task gate.
      if (pending.has(id)) {
        await pending.get(id);
        continue;
      }
      const fulfill = (async () => {
        const latest = await source.wire.request('tasks/get', params, opts);
        if (latest.status !== 'input_required') return;
        const inputResponses = await collect(
          latest.inputRequests,
          server,
          opts,
        );
        await source.wire.request(
          'tasks/update',
          { ...params, inputResponses },
          opts,
        );
      })().finally(() => pending.delete(id));
      pending.set(id, fulfill);
      await fulfill;
    } else
      await wait(
        Math.min(60000, Math.max(10, task.pollIntervalMs ?? 500)),
        undefined,
        { signal: opts.signal },
      );
  }
}

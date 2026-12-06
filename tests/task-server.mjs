// Stateful upstream for the fixture tools required by the official Tasks referee.
import { randomUUID } from 'node:crypto';
import { createInterface } from 'node:readline';
const extension = 'io.modelcontextprotocol/tasks';
const tools = [
  'greet',
  'slow_compute',
  'confirm_delete',
  'multi_input',
  'failing_job',
  'protocol_error_job',
  'test_tool_with_task',
];
const jobs = new Map(),
  subscriptions = new Map();
const info = { name: 'tasks-fixture', version: '1' };
const send = (frame) =>
  process.stdout.write(JSON.stringify({ jsonrpc: '2.0', ...frame }) + '\n');
const text = (value) => ({ content: [{ type: 'text', text: value }] });
const form = {
  method: 'elicitation/create',
  params: {
    mode: 'form',
    message: 'Confirm?',
    requestedSchema: {
      type: 'object',
      properties: { name: { type: 'string' }, confirm: { type: 'boolean' } },
    },
  },
};
function change(job, fields) {
  Object.assign(job, fields, { lastUpdatedAt: new Date().toISOString() });
  for (const [id, ids] of subscriptions)
    if (ids.includes(job.taskId))
      send({
        method: 'notifications/tasks',
        params: {
          taskId: job.taskId,
          status: job.status,
          _meta: { 'io.modelcontextprotocol/subscriptionId': id },
        },
      });
}
for await (const line of createInterface({ input: process.stdin })) {
  const { method, params = {}, id } = JSON.parse(line);
  const reply = (result) =>
    send({
      id,
      result: {
        resultType: 'complete',
        _meta: { 'io.modelcontextprotocol/serverInfo': info },
        ...result,
      },
    });
  const error = (code, message, data) =>
    send({ id, error: { code, message, data } });
  if (method === 'notifications/cancelled') {
    subscriptions.delete(params.requestId);
    continue;
  }
  if (id === undefined) continue;
  if (method === 'server/discover') {
    reply({
      supportedVersions: ['2026-07-28'],
      capabilities: { tools: {}, extensions: { [extension]: {} } },
      ttlMs: 0,
      cacheScope: 'private',
    });
    continue;
  }
  if (method === 'tools/list') {
    reply({
      tools: tools.map((name) => ({
        name,
        description: name.replaceAll('_', ' '),
        inputSchema: { type: 'object' },
      })),
      ttlMs: 0,
      cacheScope: 'private',
    });
    continue;
  }
  if (method === 'subscriptions/listen') {
    const taskIds = (params.notifications.taskIds ?? []).filter((id) =>
      jobs.has(id),
    );
    subscriptions.set(id, taskIds);
    send({
      method: 'notifications/subscriptions/acknowledged',
      params: {
        notifications: { taskIds },
        _meta: { 'io.modelcontextprotocol/subscriptionId': id },
      },
    });
    continue;
  }
  if (method === 'tools/call') {
    const { name, arguments: args = {} } = params;
    if (name === 'greet') {
      reply(text('Hello, ' + args.name + '!'));
      continue;
    }
    if (!tools.includes(name)) {
      error(-32602, 'Unknown tool');
      continue;
    }
    if (
      !params._meta?.['io.modelcontextprotocol/clientCapabilities']
        ?.extensions?.[extension]
    ) {
      if (name === 'failing_job') {
        error(-32021, 'Tasks required', {
          requiredCapabilities: { extensions: { [extension]: {} } },
        });
        continue;
      }
      reply(text('Finished'));
      continue;
    }
    if (name === 'test_tool_with_task' && !params.inputResponses) {
      reply({
        resultType: 'input_required',
        inputRequests: { user_name: form },
      });
      continue;
    }
    const now = new Date().toISOString();
    const job = {
      taskId: randomUUID(),
      status: 'working',
      createdAt: now,
      lastUpdatedAt: now,
      ttlMs: null,
      pollIntervalMs: 100,
    };
    jobs.set(job.taskId, job);
    reply({ ...job, resultType: 'task' });
    if (['confirm_delete', 'multi_input'].includes(name)) {
      change(job, {
        status: 'input_required',
        inputRequests:
          name === 'multi_input'
            ? { first: form, second: form }
            : { confirm: form },
      });
      continue;
    }
    setTimeout(
      () => {
        if (job.status !== 'working') return;
        if (name === 'protocol_error_job') {
          change(job, {
            status: 'failed',
            error: { code: -32603, message: 'job failed' },
          });
          return;
        }
        const answer =
          params.inputResponses?.user_name?.content?.name ??
          args.label ??
          'Done';
        change(job, {
          status: 'completed',
          result: {
            ...text(answer),
            ...(name === 'failing_job' && { isError: true }),
          },
        });
      },
      (args.seconds ?? 0) * 1000,
    ).unref();
    continue;
  }
  const job = jobs.get(params.taskId);
  if (!job) {
    error(-32602, 'Unknown task');
    continue;
  }
  if (method === 'tasks/get') {
    reply(job);
    continue;
  }
  if (method === 'tasks/cancel') {
    if (['working', 'input_required'].includes(job.status))
      change(job, { status: 'cancelled' });
    reply({});
    continue;
  }
  if (method === 'tasks/update') {
    for (const key of Object.keys(params.inputResponses ?? {}))
      if (job.inputRequests) delete job.inputRequests[key];
    if (
      job.status === 'input_required' &&
      Object.keys(job.inputRequests).length === 0
    ) {
      delete job.inputRequests;
      change(job, { status: 'completed', result: text('Confirmed') });
    }
    reply({});
    continue;
  }
  error(-32601, 'Unknown method');
}

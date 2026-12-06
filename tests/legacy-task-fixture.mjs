import { createInterface } from 'node:readline';
const task = {
  taskId: 'local',
  status: 'working',
  ttl: null,
  createdAt: '2026-01-01T00:00:00Z',
  lastUpdatedAt: '2026-01-01T00:00:00Z',
};
let interactive = false,
  pending,
  answer = 'finished';
const send = (m) =>
  process.stdout.write(JSON.stringify({ jsonrpc: '2.0', ...m }) + '\n');
const readers = new Set();
for await (const line of createInterface({ input: process.stdin })) {
  const frame = JSON.parse(line),
    { id, method, params } = frame;
  if (!method && id === 'later') {
    answer = frame.result.content.name;
    task.status = 'completed';
    for (const reader of readers)
      send({
        id: reader,
        result: { content: [{ type: 'text', text: answer }] },
      });
    readers.clear();
    continue;
  }
  if (!method && id === 'ask') {
    if (!frame.result?.task?.taskId)
      throw Error('Expected task-augmented answer');
    send({
      id: 'answer',
      method: 'tasks/result',
      params: { taskId: frame.result.task.taskId },
    });
    continue;
  }
  if (!method && id === 'answer') {
    answer = frame.result.content.name;
    send({ id: pending, result: { task } });
    continue;
  }
  if (id === undefined) continue;
  let result;
  switch (method) {
    case 'initialize':
      interactive = !!params.capabilities.tasks?.requests?.elicitation?.create;
      result = {
        protocolVersion: '2025-11-25',
        serverInfo: { name: 'old-tasks', version: '1' },
        capabilities: {
          tools: {},
          tasks: { list: {}, cancel: {}, requests: { tools: { call: {} } } },
        },
      };
      break;
    case 'tools/list':
      result = {
        tools: [
          {
            name: 'job',
            inputSchema: { type: 'object' },
            execution: { taskSupport: 'required' },
          },
        ],
      };
      break;
    case 'tools/call':
      if (params.arguments?.finish) task.status = 'completed';
      if (params.arguments?.askLater) {
        task.status = 'input_required';
        setTimeout(
          () =>
            send({
              id: 'later',
              method: 'elicitation/create',
              params: {
                _meta: {
                  'io.modelcontextprotocol/related-task': { taskId: 'local' },
                },
                mode: 'form',
                message: 'Name?',
                requestedSchema: {
                  type: 'object',
                  properties: { name: { type: 'string' } },
                },
              },
            }),
          40,
        );
      }
      if (interactive && !params.arguments?.askLater) {
        pending = id;
        send({
          id: 'ask',
          method: 'elicitation/create',
          params: {
            task: {},
            mode: 'form',
            message: 'Name?',
            requestedSchema: {
              type: 'object',
              properties: { name: { type: 'string' } },
            },
          },
        });
        continue;
      }
      if (params.task && params.name === 'job') result = { task };
      break;
    case 'tasks/list':
      result = { tasks: [task] };
      break;
    case 'tasks/get':
      if (params.taskId === 'local') result = task;
      break;
    case 'tasks/result':
      if (task.status === 'input_required') {
        readers.add(id);
        continue;
      }
      if (params.taskId === 'local')
        result = {
          content: [{ type: 'text', text: answer }],
          _meta: {
            'io.modelcontextprotocol/related-task': { taskId: 'local' },
          },
        };
      break;
    case 'tasks/cancel':
      if (params.taskId === 'local') {
        task.status = 'cancelled';
        send({ method: 'notifications/tasks/status', params: task });
        result = task;
      }
      break;
    case 'ping':
      result = {};
      break;
  }
  process.stdout.write(
    JSON.stringify({
      jsonrpc: '2.0',
      id,
      ...(result
        ? { result }
        : { error: { code: -32601, message: 'Unknown method' } }),
    }) + '\n',
  );
}

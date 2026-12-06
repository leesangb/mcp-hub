import { createInterface } from 'node:readline';
import { createHash } from 'node:crypto';
const input = createInterface({ input: process.stdin });
const info = { name: 'extensions', version: '1' };
const task = {
  taskId: 'original-id',
  createdAt: '2026-01-01T00:00:00Z',
  lastUpdatedAt: '2026-01-01T00:00:00Z',
  ttlMs: null,
};
const doc =
  '---\nname: demo\ndescription: Example skill\n---\nRead this file.\n';
const skill = {
  uri: 'skill://docs/demo/SKILL.md',
  frontmatter: { name: 'demo', description: 'Example skill' },
  resources: [
    {
      uri: 'skill://docs/demo/SKILL.md',
      size: Buffer.byteLength(doc),
      digest: 'sha256:' + createHash('sha256').update(doc).digest('hex'),
    },
  ],
};
const send = (m) =>
  process.stdout.write(JSON.stringify({ jsonrpc: '2.0', ...m }) + '\n');
input.on('line', (line) => {
  const { id, method, params } = JSON.parse(line);
  if (id === undefined) return;
  let result = {
    resultType: 'complete',
    ttlMs: 0,
    cacheScope: 'private',
    _meta: { 'io.modelcontextprotocol/serverInfo': info },
  };
  switch (method) {
    case 'server/discover':
      Object.assign(result, {
        supportedVersions: ['2026-07-28'],
        capabilities: {
          tools: {},
          resources: {},
          extensions: {
            'io.modelcontextprotocol/tasks': {},
            'io.modelcontextprotocol/skills': { directoryRead: true },
            'io.modelcontextprotocol/events': { listChanged: true },
            'io.modelcontextprotocol/ui': {
              mimeTypes: ['text/html;profile=mcp-app'],
            },
          },
        },
      });
      break;
    case 'tools/list':
      result.tools = [
        {
          name: 'run',
          inputSchema: { type: 'object' },
          _meta: { ui: { resourceUri: 'ui://docs/panel' } },
        },
      ];
      break;
    case 'tools/call':
      Object.assign(result, task, { resultType: 'task', status: 'working' });
      break;
    case 'subscriptions/listen': {
      const meta = { 'io.modelcontextprotocol/subscriptionId': id };
      const filter = params.notifications;
      send({
        method: 'notifications/subscriptions/acknowledged',
        params: { notifications: filter, _meta: meta },
      });
      if (filter.taskIds?.includes(task.taskId))
        setTimeout(
          () =>
            send({
              method: 'notifications/tasks',
              params: { ...task, status: 'working', _meta: meta },
            }),
          25,
        );
      if (filter.eventsListChanged)
        setTimeout(
          () =>
            send({
              method: 'notifications/events/list_changed',
              params: { _meta: meta },
            }),
          25,
        );
      return;
    }
    case 'tasks/get':
      if (params.taskId !== task.taskId)
        return send({ id, error: { code: -32602, message: 'wrong task ID' } });
      Object.assign(result, task, {
        status: 'completed',
        result: { content: [{ type: 'text', text: 'done' }] },
      });
      break;
    case 'tasks/cancel':
    case 'tasks/update':
      break;
    case 'resources/list':
      result.resources = [
        {
          uri: 'ui://docs/panel',
          name: 'App',
          mimeType: 'text/html;profile=mcp-app',
        },
      ];
      break;
    case 'resources/templates/list':
      result.resourceTemplates = [];
      break;
    case 'resources/read':
      result.contents = [
        {
          uri: params.uri,
          text: params.uri === skill.uri ? doc : '<main>demo</main>',
          mimeType:
            params.uri === skill.uri
              ? 'text/markdown'
              : 'text/html;profile=mcp-app',
        },
      ];
      break;
    case 'skills/list':
      result.skills = [skill];
      break;
    case 'skills/get':
      if (params.uri !== skill.uri) throw Error('wrong skill');
      result.skill = skill;
      break;
    case 'resources/directory/read':
      result.resources = [{ uri: skill.uri, name: 'SKILL.md' }];
      break;
    case 'events/list':
      result.events = [
        {
          name: 'item.changed',
          inputSchema: { type: 'object' },
          payloadSchema: { type: 'object' },
          delivery: ['poll', 'push', 'webhook'],
        },
      ];
      break;
    case 'events/poll':
      result.events = [
        {
          eventId: '1',
          name: params.name,
          timestamp: task.createdAt,
          data: {},
        },
      ];
      Object.assign(result, {
        cursor: '1',
        truncated: false,
        hasMore: false,
        nextPollMs: 1000,
      });
      break;
    case 'events/stream':
      for (const kind of ['active', 'event'])
        send({
          method: 'notifications/events/' + kind,
          params: {
            name: params.name,
            _meta: { 'io.modelcontextprotocol/subscriptionId': id },
          },
        });
      break;
    case 'events/subscribe':
      Object.assign(result, { id: 'signed-original-id', refreshBefore: null });
      break;
    case 'events/unsubscribe':
      break;
    default:
      return send({ id, error: { code: -32601, message: 'unknown method' } });
  }
  send({ id, result });
});

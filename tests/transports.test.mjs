import test from 'node:test';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { once } from 'node:events';
import { Server } from '@modelcontextprotocol/sdk/server/index.js';
import { SSEServerTransport } from '@modelcontextprotocol/sdk/server/sse.js';
import {
  ListToolsRequestSchema,
  CallToolRequestSchema,
} from '@modelcontextprotocol/sdk/types.js';

function fixture() {
  const server = new Server(
    { name: 'fixture', version: '1' },
    { capabilities: { tools: {} } },
  );
  server.setRequestHandler(ListToolsRequestSchema, () => ({
    tools: [{ name: 'probe', inputSchema: { type: 'object' } }],
  }));
  server.setRequestHandler(CallToolRequestSchema, () => ({
    content: [{ type: 'text', text: 'ok' }],
  }));
  return server;
}

test('legacy SSE forwards configured headers on handshake and tool calls', async (t) => {
  const { Upstream } = await import('../broker/upstream.mjs');
  let transport,
    stalled = true;
  const http = createServer(async (req, res) => {
    if (req.headers['x-test-key'] !== 'example')
      return res.writeHead(401).end();
    if (req.url === '/sse') {
      if (stalled) {
        res.writeHead(200, { 'Content-Type': 'text/event-stream' });
        res.flushHeaders();
        return;
      }
      transport = new SSEServerTransport('/messages', res);
      await fixture().connect(transport);
    } else {
      await transport.handlePostMessage(req, res);
    }
  }).listen(0, '127.0.0.1');
  await once(http, 'listening');
  const upstream = new Upstream(
    'legacy',
    {
      url: 'http://127.0.0.1:' + http.address().port + '/sse',
      type: 'sse',
      startup_timeout_sec: 0.5,
      headers: { 'X-Test-Key': 'example' },
    },
    () => {},
  );
  try {
    await upstream.refresh();
    assert.equal(upstream.status, 'Unavailable');
    stalled = false;
    await upstream.refresh();
    assert.equal(upstream.status, 'Connected');
    assert.deepEqual(
      (await upstream.client.callTool({ name: 'probe' })).content,
      [{ type: 'text', text: 'ok' }],
    );
  } finally {
    await upstream.close();
    await transport?.close();
    http.close();
    http.closeAllConnections();
  }
});

import { createServer } from 'node:http';
import { EventEmitter } from 'node:events';
import { createHash, randomUUID, timingSafeEqual } from 'node:crypto';
import {
  PerRequestHTTPServerTransport,
  WebStandardStreamableHTTPServerTransport,
  classifyInboundRequest,
  parseJSONRPCMessage,
} from '@modelcontextprotocol/server';
import { toNodeHandler } from '@modelcontextprotocol/node';
import {
  argumentHeaders,
  validateArgumentHeaders,
  decodedField,
  eventMethods,
} from './extension-methods.mjs';
import { serveAgent } from './agent.mjs';

const rpcError = (status, id, code, message, data) =>
  Response.json(
    {
      jsonrpc: '2.0',
      id: id ?? null,
      error: { code, message, ...(data && { data }) },
    },
    { status },
  );
export async function listenHttp({ port, tokenEnv }, hub) {
  const secret = process.env[tokenEnv];
  if (!secret) throw Error('Missing HTTP bearer token environment variable');
  const expected = createHash('sha256')
    .update('Bearer ' + secret)
    .digest();
  const origin = 'http://127.0.0.1:' + port,
    shared = {},
    sessions = new Map(),
    sseSessions = new Map(),
    active = new Set();
  const card = {
    $schema:
      'https://static.modelcontextprotocol.io/schemas/v1/server-card.schema.json',
    name: 'local.mcp-hub/desktop',
    version: '0.1.0',
    description: 'Local MCP Hub',
    remotes: [
      {
        type: 'streamable-http',
        url: origin + '/mcp',
        headers: [{ name: 'Authorization', isRequired: true, isSecret: true }],
      },
      {
        type: 'sse',
        url: origin + '/sse',
        headers: [{ name: 'Authorization', isRequired: true, isSecret: true }],
      },
    ],
  };
  function attach(wire, persistent, view = hub) {
    const owner = new EventEmitter();
    const handle = serveAgent(
      wire,
      owner,
      view,
      persistent ? undefined : shared,
    );
    active.add(handle);
    owner.once('close', () => active.delete(handle));
    return handle;
  }
  async function fetchRequest(req) {
    const url = new URL(req.url);
    const loopback = new Set(['127.0.0.1', 'localhost', '[::1]']);
    const authority = req.headers.get('host') ?? '';
    const allowed = /^(?:127\.0\.0\.1|localhost|\[::1\])(?::\d+)?$/i.test(
      authority,
    );
    const originHeader = req.headers.get('origin');
    const caller = originHeader && URL.parse(originHeader);
    if (!allowed) return new Response(null, { status: 403 });
    if (req.method === 'GET' && url.pathname === '/mcp/server-card')
      return Response.json(card, {
        headers: {
          'content-type': 'application/mcp-server-card+json',
          'Access-Control-Allow-Origin': '*',
        },
      });
    if (req.method === 'GET' && url.pathname === '/.well-known/ai-catalog.json')
      return Response.json(
        {
          specVersion: '1.0',
          entries: [
            {
              identifier: 'urn:air:localhost:mcp:hub',
              type: 'application/mcp-server-card+json',
              url: origin + '/mcp/server-card',
            },
          ],
        },
        {
          headers: {
            'content-type': 'application/ai-catalog+json',
            'Access-Control-Allow-Origin': '*',
          },
        },
      );
    if (
      originHeader &&
      (!caller || caller.protocol !== 'http:' || !loopback.has(caller.hostname))
    )
      return new Response(null, { status: 403 });
    if (!['/mcp', '/sse', '/messages'].includes(url.pathname))
      return new Response(null, { status: 404 });
    if (
      !timingSafeEqual(
        expected,
        createHash('sha256')
          .update(req.headers.get('authorization') ?? '')
          .digest(),
      )
    )
      return new Response(null, {
        status: 401,
        headers: { 'WWW-Authenticate': 'Bearer realm="MCP Hub"' },
      });
    const sourceName =
      url.pathname === '/mcp' ? url.searchParams.get('server') : null;
    hub.sync();
    const view = sourceName === null ? hub : hub.forSource(sourceName);
    if (!view) return new Response(null, { status: 404 });
    let body;
    if (req.method === 'POST') {
      if (
        !req.headers
          .get('content-type')
          ?.toLowerCase()
          .startsWith('application/json')
      )
        return new Response(null, { status: 415 });
      try {
        body = await req.clone().json();
      } catch {
        return rpcError(400, null, -32700, 'Invalid JSON');
      }
    }
    if (url.pathname === '/sse') {
      if (req.method !== 'GET') return new Response(null, { status: 405 });
      const id = randomUUID(),
        encoder = new TextEncoder();
      let sink;
      const stream = new ReadableStream({
        start(controller) {
          sink = controller;
        },
        cancel() {
          return session.close();
        },
      });
      const session = {
        async start() {
          sink.enqueue(
            encoder.encode(
              'event: endpoint\ndata: /messages?sessionId=' + id + '\n\n',
            ),
          );
        },
        async send(frame) {
          sink.enqueue(
            encoder.encode(
              'event: message\ndata: ' + JSON.stringify(frame) + '\n\n',
            ),
          );
        },
        async close() {
          if (!sseSessions.delete(id)) return;
          try {
            sink.close();
          } catch {}
          session.onclose?.();
        },
      };
      sseSessions.set(id, session);
      attach(session, true);
      req.signal.addEventListener('abort', () => void session.close(), {
        once: true,
      });
      return new Response(stream, {
        headers: {
          'Content-Type': 'text/event-stream',
          'Cache-Control': 'no-cache',
        },
      });
    }
    if (url.pathname === '/messages') {
      if (req.method !== 'POST') return new Response(null, { status: 405 });
      const session = sseSessions.get(url.searchParams.get('sessionId'));
      if (!session) return new Response(null, { status: 404 });
      try {
        session.onmessage(parseJSONRPCMessage(body));
      } catch {
        return rpcError(400, body?.id, -32600, 'Invalid JSON-RPC message');
      }
      return new Response(null, { status: 202 });
    }
    const header = (k) => req.headers.get(k) ?? undefined;
    const route = classifyInboundRequest({
      httpMethod: req.method,
      body,
      protocolVersionHeader: header('mcp-protocol-version'),
      mcpMethodHeader: header('mcp-method'),
      mcpNameHeader: header('mcp-name'),
    });
    if (route.kind === 'reject')
      return rpcError(
        route.httpStatus,
        body?.id,
        route.code,
        route.message,
        route.data,
      );
    if (route.kind === 'modern') {
      if (route.classification.revision !== '2026-07-28')
        return rpcError(400, body.id, -32022, 'Unsupported protocol version', {
          supported: ['2026-07-28'],
          requested: route.classification.revision,
        });
      const accept = header('accept') ?? '';
      if (
        !accept.includes('application/json') ||
        !accept.includes('text/event-stream')
      )
        return new Response(null, { status: 406 });
      if (body.id !== undefined) {
        const parameter =
          eventMethods.includes(body.method) ||
          ['tools/call', 'prompts/get'].includes(body.method)
            ? 'name'
            : body.method === 'resources/read'
              ? 'uri'
              : ['tasks/get', 'tasks/update', 'tasks/cancel'].includes(
                    body.method,
                  )
                ? 'taskId'
                : undefined;
        if (
          !header('mcp-protocol-version') ||
          header('mcp-method') !== body.method ||
          (parameter &&
            typeof body.params?.[parameter] === 'string' &&
            decodedField(header('mcp-name')) !== body.params[parameter])
        )
          return rpcError(
            400,
            body.id,
            -32020,
            'MCP request headers do not match the message',
          );
      }
      if (body.method === 'tools/call') {
        hub.sync();
        let route;
        try {
          route = view.lookupTool(body.params?.name);
        } catch (error) {
          return rpcError(200, body.id, error.code, error.message);
        }
        const mirrored = argumentHeaders(
          route?.tool.inputSchema,
          body.params?.arguments,
        );
        try {
          validateArgumentHeaders(mirrored, req.headers);
        } catch (e) {
          return rpcError(400, body.id, e.code, e.message);
        }
      }
      const wire = new PerRequestHTTPServerTransport({
        classification: route.classification,
      });
      // The stdio subscription router emits notifications without a transport
      // route. On HTTP each exchange has its own response stream.
      const send = wire.send.bind(wire);
      let protocolError;
      wire.send = (message, options) => {
        if (message.id === body.id && message.error)
          protocolError = message.error.code;
        return send(message, { ...options, relatedRequestId: body.id });
      };
      const handle = attach(wire, false, view);
      req.signal.addEventListener('abort', () => void handle.close(), {
        once: true,
      });
      const response = await wire.handleMessage(route.message, {
        request: req,
      });
      if (response.status === 202) setImmediate(() => void handle.close());
      if (
        response.headers.get('content-type')?.includes('application/json') &&
        response.status === 200
      ) {
        const status =
          protocolError === -32601
            ? 404
            : [-32020, -32021, -32022].includes(protocolError)
              ? 400
              : 200;
        if (status !== 200)
          return new Response(response.body, {
            status,
            headers: response.headers,
          });
      }
      return response;
    }
    let session = sessions.get(header('mcp-session-id'));
    if (session && sourceName !== session.sourceName)
      return rpcError(404, body?.id, -32001, 'Unknown session');
    if (!session) {
      if (header('mcp-session-id'))
        return rpcError(404, body?.id, -32001, 'Unknown session');
      if (body?.method !== 'initialize')
        return req.method === 'GET'
          ? new Response(null, { status: 405 })
          : rpcError(400, body?.id, -32000, 'Initialize the connection');
      const wire = new WebStandardStreamableHTTPServerTransport({
        sessionIdGenerator: randomUUID,
        onsessioninitialized: (id) => sessions.set(id, session),
        onsessionclosed: (id) => {
          sessions.delete(id);
          void session.handle.close();
        },
      });
      session = { wire, sourceName, handle: attach(wire, true, view) };
    }
    return session.wire.handleRequest(req, { parsedBody: body });
  }
  const handler = toNodeHandler({ fetch: fetchRequest });
  const node = createServer((req, res) => {
    void handler(req, res);
  });
  await new Promise((resolve, reject) => {
    node.once('error', reject);
    node.listen(port, '127.0.0.1', resolve);
  });
  return async () => {
    shared.interactive?.close();
    node.close();
    node.closeAllConnections();
    await Promise.allSettled([...active].map((h) => h.close()));
    sessions.clear();
  };
}

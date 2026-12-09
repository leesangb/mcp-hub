import test from 'node:test';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { once } from 'node:events';
import {
  mkdtempSync,
  rmSync,
  statSync,
  readFileSync,
  writeFileSync,
} from 'node:fs';
import { createHash } from 'node:crypto';
import { NativeHub } from './native-hub.mjs';

import { Server } from '@modelcontextprotocol/sdk/server/index.js';
import { StreamableHTTPServerTransport } from '@modelcontextprotocol/sdk/server/streamableHttp.js';
import {
  ListToolsRequestSchema,
  CallToolRequestSchema,
} from '@modelcontextprotocol/sdk/types.js';

test(
  'HTTP OAuth authorization, persistence and refresh use the same registered client',
  { timeout: 20000 },
  async (t) => {
    const dir = mkdtempSync('/tmp/mcp-hub-oauth-');
    process.env.MCP_HUB_HOME = dir;

    let origin,
      challenge,
      access = 'initial-token',
      browserVisits = 0,
      refreshes = 0;
    const http = createServer(async (req, res) => {
      const url = new URL(req.url, origin);
      if (url.pathname !== '/mcp')
        assert.equal(req.headers['x-workspace'], undefined);
      const json = (code, body) =>
        res
          .writeHead(code, { 'Content-Type': 'application/json' })
          .end(JSON.stringify(body));
      if (url.pathname.startsWith('/.well-known/oauth-protected-resource')) {
        return json(200, {
          resource: origin,
          authorization_servers: [origin],
        });
      }
      if (url.pathname === '/.well-known/oauth-authorization-server') {
        return json(200, {
          issuer: origin,
          authorization_endpoint: origin + '/authorize',
          token_endpoint: origin + '/token',
          registration_endpoint: origin + '/register',
          response_types_supported: ['code'],
          code_challenge_methods_supported: ['S256'],
        });
      }
      if (url.pathname === '/register') {
        let metadata = '';
        for await (const chunk of req) metadata += chunk;
        return json(201, { ...JSON.parse(metadata), client_id: 'test-client' });
      }
      if (url.pathname === '/token') {
        let body = '';
        for await (const chunk of req) body += chunk;
        const data = new URLSearchParams(body);
        assert.equal(data.get('resource'), origin);
        if (data.get('grant_type') === 'refresh_token') {
          assert.equal(data.get('refresh_token'), 'refresh');
          refreshes++;
        } else {
          assert.equal(data.get('code'), 'test-code');
          assert.equal(
            createHash('sha256')
              .update(data.get('code_verifier'))
              .digest('base64url'),
            challenge,
          );
        }
        return json(200, {
          access_token: access,
          token_type: 'Bearer',
          refresh_token: 'refresh',
        });
      }
      if (url.pathname !== '/mcp') return json(404, {});
      if (req.headers.authorization !== 'Bearer ' + access) {
        return res
          .writeHead(401, {
            'WWW-Authenticate':
              'Bearer resource_metadata="' +
              origin +
              '/.well-known/oauth-protected-resource"',
          })
          .end();
      }
      if (req.method !== 'POST') return res.writeHead(405).end();
      const server = new Server(
        { name: 'remote', version: '1' },
        { capabilities: { tools: {} } },
      );
      server.setRequestHandler(ListToolsRequestSchema, () => ({
        tools: [{ name: 'probe', inputSchema: { type: 'object' } }],
      }));
      server.setRequestHandler(CallToolRequestSchema, () => ({
        content: [{ type: 'text', text: 'authorized' }],
      }));
      const transport = new StreamableHTTPServerTransport({
        sessionIdGenerator: undefined,
        enableJsonResponse: true,
      });
      await server.connect(transport);
      await transport.handleRequest(req, res);
      await server.close();
    }).listen(0, '127.0.0.1');
    t.after(() => {
      http.close();
      http.closeAllConnections();
    });
    await once(http, 'listening');
    origin = 'http://127.0.0.1:' + http.address().port;
    const open = async (address) => {
      const params = new URL(address).searchParams;
      challenge = params.get('code_challenge');
      browserVisits++;
      const callback = new URL(params.get('redirect_uri'));
      callback.searchParams.set('state', 'wrong');
      assert.equal((await fetch(callback)).status, 400);
      callback.searchParams.set('state', params.get('state'));
      callback.searchParams.set('code', 'test-code');
      assert.equal((await fetch(callback)).status, 200);
    };
    const unauthenticated = new NativeHub(
      'remote',
      { url: origin + '/mcp' },
      { directory: dir, open },
    );
    await unauthenticated.refresh();
    assert.equal(
      unauthenticated.status,
      'Authentication required',
      unauthenticated.failure?.stack,
    );
    await unauthenticated.close();
    process.env.HUB_TEST_RESOURCE = 'mcp';
    const entry = {
      url: origin + '/${HUB_TEST_RESOURCE}',
      auth: 'oauth',
      headers: { 'x-workspace': 'private' },
    };
    let remote = new NativeHub('remote', entry, { directory: dir, open });
    try {
      await remote.refresh();
      assert.equal(remote.status, 'Sign in required');
      assert.equal(browserVisits, 0);
      const busy = createServer().listen(33419, '127.0.0.1');
      await once(busy, 'listening');
      try {
        await remote.refresh(true);
        assert.equal(remote.status, 'Sign-in port busy');
      } finally {
        await new Promise((resolve) => busy.close(resolve));
      }
      await remote.refresh(true);
      assert.equal(remote.status, 'Connected', remote.failure?.stack);
      assert.equal(remote.tools[0].name, 'probe');
      assert.deepEqual(
        (await remote.client.callTool({ name: 'probe' })).content,
        [{ type: 'text', text: 'authorized' }],
      );
      await remote.close();
      const cachePath = dir + '/credentials.json';
      assert.equal(statSync(cachePath).mode & 0o777, 0o600);
      const cached = JSON.parse(readFileSync(cachePath, 'utf8'));
      const [remoteKey] = Object.keys(cached);
      assert.match(remoteKey, /^remote:[a-f0-9]{64}$/);
      delete cached[remoteKey].tokens.resource;
      cached.other = { tokens: { access_token: 'other-test-token' } };
      writeFileSync(cachePath, JSON.stringify(cached));
      remote = new NativeHub('remote', entry, { directory: dir, open });
      access = 'renewed-token';
      await remote.refresh();
      assert.equal(remote.status, 'Connected', remote.failure?.stack);
      assert.equal(browserVisits, 1);
      assert.equal(refreshes, 1);
      const refreshed = JSON.parse(readFileSync(cachePath, 'utf8'));
      assert.equal(refreshed[remoteKey].tokens.access_token, access);
      assert.deepEqual(refreshed.other, cached.other);
      await remote.close();
      process.env.HUB_TEST_RESOURCE = 'different-resource';
      remote = new NativeHub('remote', entry, { directory: dir, open });
      await remote.refresh();
      assert.equal(remote.status, 'Sign in required');
      assert.equal(browserVisits, 1);
    } finally {
      await remote.close();
      http.close();
      http.closeAllConnections();
      rmSync(dir, { recursive: true, force: true });
    }
  },
);

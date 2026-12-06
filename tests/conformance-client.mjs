// Drive actual upstream connections. Only the system browser is substituted by
// a client following the official local referee's authorization redirect.
import childProcess from 'node:child_process';
import { syncBuiltinESMExports } from 'node:module';
import { mkdtempSync, rmSync } from 'node:fs';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { createServer } from 'node:net';
import { once } from 'node:events';
import { discoverOAuthServerInfo } from '@modelcontextprotocol/client';
const endpoint = process.argv[2],
  scenario = process.env.MCP_CONFORMANCE_SCENARIO ?? '';
const context = JSON.parse(process.env.MCP_CONFORMANCE_CONTEXT || '{}');
const loopback = (url) =>
  ['127.0.0.1', 'localhost', '[::1]'].includes(new URL(url).hostname);
if (!loopback(endpoint)) throw Error('The referee must run locally');
const dir = mkdtempSync(join(tmpdir(), 'mcp-hub-referee-'));
process.env.MCP_HUB_HOME = dir;
const { Upstream } = await import('../broker/upstream.mjs');
const entry = { url: endpoint };
const machine = scenario.includes('client-credentials') || !!context.idp_issuer;
const browser = scenario.startsWith('auth/') && !machine && !context.valid_jwt;
if (context.valid_jwt) {
  const { authorizationServerUrl } = await discoverOAuthServerInfo(endpoint);
  process.env.TEST_WORKLOAD_JWT = context.valid_jwt;
  Object.assign(entry, {
    auth: 'workload',
    clientId: context.client_id,
    expectedIssuer: String(authorizationServerUrl),
    assertionEnv: 'TEST_WORKLOAD_JWT',
  });
}
if (machine || (browser && context.client_secret)) {
  const discovery = await discoverOAuthServerInfo(endpoint);
  Object.assign(entry, {
    expectedIssuer: context.issuer ?? String(discovery.authorizationServerUrl),
    clientId: context.client_id,
  });
  if (machine)
    entry.auth = context.idp_issuer ? 'enterprise' : 'client_credentials';
  if (context.private_key_pem) {
    process.env.TEST_MCP_PRIVATE_KEY = context.private_key_pem;
    Object.assign(entry, {
      privateKeyEnv: 'TEST_MCP_PRIVATE_KEY',
      algorithm: context.signing_algorithm,
    });
  } else {
    process.env.TEST_MCP_SECRET = context.client_secret;
    entry.clientSecretEnv = 'TEST_MCP_SECRET';
  }
  if (context.idp_issuer) {
    process.env.TEST_MCP_ID_TOKEN = context.idp_id_token;
    Object.assign(entry, {
      idpUrl: context.idp_issuer,
      idpTokenEndpoint: context.idp_token_endpoint,
      idpClientId: context.idp_client_id,
      idTokenEnv: 'TEST_MCP_ID_TOKEN',
    });
  }
}
if (browser) {
  if (scenario.startsWith('auth/dpop')) entry.dpop = true;
  const local = createServer().listen(0, '127.0.0.1');
  await once(local, 'listening');
  Object.assign(entry, {
    auth: 'oauth',
    redirectUri: 'http://127.0.0.1:' + local.address().port + '/callback',
    clientMetadataUrl: 'https://conformance-test.local/client-metadata.json',
  });
  await new Promise((resolve) => local.close(resolve));
  childProcess.execFile = (command, [address], done) => {
    (async () => {
      if (command !== '/usr/bin/open' || !loopback(address))
        throw Error('Unexpected browser destination');
      const auth = await fetch(address, { redirect: 'manual' });
      const url = new URL(auth.headers.get('location'), address);
      if (url.origin + url.pathname !== entry.redirectUri)
        throw Error('Unexpected authorization callback');
      const callback = await fetch(url);
      if (!callback.ok) throw Error('Browser callback failed');
    })().then(() => done(null), done);
  };
  syncBuiltinESMExports();
}
const upstream = new Upstream('conformance', entry, () => {});
try {
  if (scenario === 'elicitation-sep1034-client-defaults') {
    upstream.clientCapabilities = {
      elicitation: { form: { applyDefaults: true } },
    };
    upstream.reverse = async () => ({ action: 'accept', content: {} });
  }
  await upstream.refresh(browser);
  if (upstream.status !== 'Connected')
    throw upstream.failure ?? Error(upstream.status);
  const call = async (name, args = {}) =>
    upstream.call({ name, arguments: args }, undefined, {
      toolDefinition: upstream.tools.find((t) => t.name === name),
    });
  if (scenario === 'elicitation-sep1034-client-defaults')
    await call('test_client_elicitation_defaults');
  else if (scenario === 'sse-retry') await call('test_reconnection');
  else if (browser) {
    try {
      await call('test-tool');
    } catch (error) {
      if (!upstream.oauth?.challenge) throw error;
      await upstream.refresh(true);
      if (!upstream.client) throw upstream.failure;
      await call('test-tool');
    }
  } else if (scenario === 'sep-2322-client-request-state') {
    for (const name of [
      'test_mrtr_echo_state',
      'test_mrtr_no_state',
      'test_mrtr_unrelated',
      'test_mrtr_no_result_type',
    ]) {
      const params = {
        name,
        arguments: {},
        _meta: {
          'io.modelcontextprotocol/clientCapabilities': { elicitation: {} },
        },
      };
      let result;
      try {
        result = await upstream.call(params, undefined, {
          allowInputRequired: true,
        });
      } catch (e) {
        if (name === 'test_mrtr_no_result_type') continue;
        throw e;
      }
      if (result.resultType === 'input_required') {
        const inputResponses = Object.fromEntries(
          Object.keys(result.inputRequests).map((k) => [
            k,
            { action: 'accept', content: { confirmed: true } },
          ]),
        );
        await upstream.call(
          {
            ...params,
            inputResponses,
            ...(result.requestState !== undefined && {
              requestState: result.requestState,
            }),
          },
          undefined,
          { allowInputRequired: true },
        );
      }
    }
  } else if (scenario === 'json-schema-2020-12-preservation') {
    const focal = upstream.tools.find(
      (t) => t.name === 'json_schema_2020_12_tool',
    );
    await call('json_schema_echo', { schema: focal.inputSchema });
  } else if (context.toolCalls)
    for (const request of context.toolCalls)
      await call(request.name, request.arguments);
  else if (scenario === 'http-standard-headers') {
    const [tool] = upstream.tools;
    if (tool) await call(tool.name);
    const {
      resources: [r],
    } = await upstream.client.listResources();
    if (r) await upstream.client.readResource({ uri: r.uri });
    const {
      prompts: [p],
    } = await upstream.client.listPrompts();
    if (p) await upstream.client.getPrompt({ name: p.name });
  } else if (scenario === 'http-invalid-tool-headers') {
    for (const t of upstream.tools) await call(t.name, { region: 'us-west1' });
  } else if (upstream.tools.some((t) => t.name === 'add_numbers'))
    await call('add_numbers', { a: 2, b: 3 });
} finally {
  await upstream.close();
  rmSync(dir, { recursive: true, force: true });
}

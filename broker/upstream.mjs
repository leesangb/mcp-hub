import { sweepConvertedJobs } from './task-versions.mjs';
import { EventEmitter } from 'node:events';
import { bindTaskReceiver } from '@modelcontextprotocol/ext-tasks/receiver';
import {
  Client,
  SSEClientTransport,
  StreamableHTTPClientTransport,
} from '@modelcontextprotocol/client';
import { StdioClientTransport } from '@modelcontextprotocol/client/stdio';
import { eventMethods, field } from './extension-methods.mjs';
import { ExtensionWire } from './extension-wire.mjs';
import { ResourceSubscriptions } from './subscriptions.mjs';
import { OAuth, machineProvider } from './oauth.mjs';
import { expand, validate } from './config.mjs';

export const identity = { name: 'mcp-hub', version: '0.1.0' };
const timeout = 10000;
const expandMap = (values) =>
  Object.fromEntries(
    Object.entries(values || {}).map(([key, value]) => [key, expand(value)]),
  );

function remoteTransport(entry, provider) {
  const url = new URL(entry.url);
  const credentials = new Headers(expandMap(entry.headers));
  for (const [header, variable] of Object.entries(entry.envHeaders || {})) {
    if (!process.env[variable])
      throw Error('Missing environment variable ' + variable);
    credentials.set(header, process.env[variable]);
  }
  if (entry.bearerTokenEnv) {
    const token = process.env[entry.bearerTokenEnv];
    if (!token)
      throw Error('Missing environment variable ' + entry.bearerTokenEnv);
    credentials.set('Authorization', 'Bearer ' + token);
  }
  const options = {
    authProvider: provider,
    fetch: async (target, init = {}) => {
      const headers = new Headers(init.headers);
      const destination = new URL(target);
      // Legacy SSE advertises a separate same-origin endpoint for JSON-RPC POSTs.
      const resourceRequest =
        destination.origin === url.origin &&
        (destination.pathname === url.pathname ||
          (entry.type === 'sse' &&
            init.method === 'POST' &&
            headers.get('content-type')?.startsWith('application/json') &&
            typeof init.body === 'string' &&
            JSON.parse(init.body).jsonrpc === '2.0'));
      if (resourceRequest)
        credentials.forEach((value, key) => headers.set(key, value));
      if (
        new URL(target).href === url.href &&
        init.method === 'POST' &&
        typeof init.body === 'string' &&
        headers.get('mcp-protocol-version') === '2026-07-28'
      ) {
        const message = JSON.parse(init.body);
        if (
          eventMethods.includes(message.method) &&
          typeof message.params?.name === 'string'
        )
          headers.set('Mcp-Name', field(message.params.name));
      }
      const controller = new AbortController();
      const timer = setTimeout(
        () => controller.abort(),
        Math.max(
          entry.tool_timeout_sec ?? 60,
          entry.startup_timeout_sec ?? 10,
        ) * 1000,
      );
      try {
        const response = await fetch(target, {
          ...init,
          redirect: 'error',
          headers,
          signal: init.signal
            ? AbortSignal.any([init.signal, controller.signal])
            : controller.signal,
        });
        if (response.status === 401 && resourceRequest && provider?.tokens?.())
          provider.invalidateCredentials?.('discovery');
        return response;
      } finally {
        clearTimeout(timer);
      }
    },
  };
  return entry.type === 'sse'
    ? new SSEClientTransport(url, options)
    : new StreamableHTTPClientTransport(url, options);
}

export class Upstream {
  constructor(name, entry, changed, notify = () => {}) {
    this.name = name;
    this.entry = entry;
    this.changed = changed;
    this.notify = notify;
    this.subscriptions = new ResourceSubscriptions();
    this.taskUpdates = new EventEmitter();
    this.children = new Set();
    this.status = entry.enabled === false ? 'Disabled' : 'Connecting';
    this.tools = [];
    this.checked = null;
  }
  capabilities(caps = {}) {
    const auth = this.entry.auth;
    const extension =
      auth === 'client_credentials'
        ? 'io.modelcontextprotocol/oauth-client-credentials'
        : auth === 'enterprise'
          ? 'io.modelcontextprotocol/enterprise-managed-authorization'
          : undefined;
    return extension
      ? { ...caps, extensions: { ...caps.extensions, [extension]: {} } }
      : caps;
  }
  forAgent(capabilities, onRequest, notify) {
    const child = new Upstream(this.name, this.entry, () => {}, notify);
    child.clientCapabilities = capabilities;
    child.reverse = onRequest;
    child.parent = this;
    this.children.add(child);
    return child;
  }
  async open(interactive) {
    const entry = this.entry.command
      ? this.entry
      : validate(this.name, { ...this.entry, url: expand(this.entry.url) });
    const startupMs = (entry.startup_timeout_sec ?? 10) * 1000;
    if (entry.auth === 'oauth') {
      if (this.oauth?.challenge) {
        if (!interactive) throw Error('Sign in required');
        this.oauth.interactive = true;
        const challenge = this.oauth.challenge;
        this.oauth.challenge = undefined;
        await this.oauth.redirectToAuthorization(challenge);
        await this.authTransport.finishAuth(await this.oauth.callback);
        this.oauth.close();
      }
      this.oauth = new OAuth(this.name, entry);
      this.oauth.interactive = interactive;
      if (!interactive && !this.oauth.tokens()) throw Error('Sign in required');
    }
    const provider =
      entry.auth && entry.auth !== 'oauth'
        ? machineProvider(entry)
        : this.oauth;
    const makeTransport = () =>
      entry.command
        ? new StdioClientTransport({
            command: entry.command,
            args: entry.args || [],
            env: {
              ...Object.fromEntries(
                (entry.envVars || [])
                  .filter((key) => process.env[key] !== undefined)
                  .map((key) => [key, process.env[key]]),
              ),
              ...expandMap(entry.env),
            },
            cwd: entry.cwd,
            stderr: 'ignore',
          })
        : remoteTransport(entry, provider);
    const connect = async (transport) => {
      this.authTransport = transport;
      const client = new Client(identity, {
        capabilities: this.capabilities(
          this.clientCapabilities ?? {
            extensions: {
              'io.modelcontextprotocol/ui': {
                mimeTypes: ['text/html;profile=mcp-app'],
              },
            },
          },
        ),
        versionNegotiation: {
          mode:
            this.preferLegacy ||
            entry.type === 'sse' ||
            this.parent?.client?.getProtocolEra() === 'legacy'
              ? 'legacy'
              : 'auto',
          probe: { timeoutMs: Math.min(startupMs / 2, 1000) },
        },
        inputRequired: { autoFulfill: false },
      });
      this.opening = client;
      client.setNotificationHandler('notifications/tools/list_changed', () => {
        this.refresh();
      });
      for (const method of [
        'notifications/resources/list_changed',
        'notifications/prompts/list_changed',
      ])
        client.setNotificationHandler(method, (n) => this.notify(n));
      client.setNotificationHandler('notifications/resources/updated', (n) =>
        this.subscriptions.updated(n.params),
      );
      if (this.reverse) {
        for (const [key, method] of [
          ['elicitation', 'elicitation/create'],
          ['roots', 'roots/list'],
          ['sampling', 'sampling/createMessage'],
        ]) {
          if (this.clientCapabilities[key])
            client.setRequestHandler(method, this.reverse);
        }
        for (const method of [
          'notifications/message',
          'notifications/elicitation/complete',
        ])
          client.setNotificationHandler(method, (n) => this.notify(n));
      }
      if (this.legacyTaskReceiver && this.clientCapabilities.tasks) {
        const supported = this.clientCapabilities.tasks.requests ?? {};
        const fulfill = (request, { signal }) =>
          this.reverse(request, { mcpReq: { signal } });
        const receiver = bindTaskReceiver(client, {
          methods: {
            'elicitation/create': !!supported.elicitation?.create,
            'sampling/createMessage': !!supported.sampling?.createMessage,
          },
          sampling: fulfill,
          elicitation: fulfill,
        });
        this.receiver = receiver;
        client.registerCapabilities({ tasks: receiver.capabilities });
      }
      let deadline;
      try {
        await Promise.race([
          client.connect(transport, { timeout: startupMs }),
          new Promise((_, reject) => {
            deadline = setTimeout(
              () => reject(Error('Connection timed out')),
              startupMs,
            );
          }),
        ]);
      } finally {
        clearTimeout(deadline);
      }
      if (this.dead) {
        await client.close();
        throw Error('Removed');
      }
      this.client = client;
      this.wire = new ExtensionWire(client, identity, (frame) =>
        this.taskUpdates.emit('status', frame),
      );
      await this.subscriptions.attach(client);
      const caps = client.getServerCapabilities();
      if (client.getProtocolEra() === 'modern') {
        const filter = Object.fromEntries(
          [
            ['toolsListChanged', caps.tools],
            ['promptsListChanged', caps.prompts],
            ['resourcesListChanged', caps.resources],
          ]
            .filter(([, c]) => c?.listChanged)
            .map(([key]) => [key, true]),
        );
        if (Object.keys(filter).length) client.listen(filter).catch(() => {});
      }
      client.onclose = () => {
        if (this.client === client) {
          this.client = undefined;
          this.status = 'Disconnected';
          this.tools = [];
          this.changed();
        }
      };
    };
    const transport = makeTransport();
    try {
      await connect(transport);
    } catch (err) {
      await this.opening?.close().catch(() => {});
      if (!this.oauth?.callback || !interactive) throw err;
      this.status = 'Waiting for browser';
      this.changed();
      const code = await this.oauth.callback;
      await transport.finishAuth(code);
      this.oauth.close();
      await connect(makeTransport());
    }
  }

  refresh(interactive = false) {
    if (this.dead || this.entry.enabled === false) return;
    if (!this.pending) {
      this.pending = this.check(interactive).finally(() => {
        this.pending = undefined;
      });
    }
    return this.pending;
  }

  async check(interactive) {
    sweepConvertedJobs(this);
    const start = Date.now();
    try {
      if (!this.client) await this.open(interactive);
      if (this.client.getServerCapabilities()?.tools) {
        const page = await this.client.listTools(undefined, {
          timeout,
          cacheMode: 'refresh',
        });
        this.tools = page.tools;
      } else {
        if (this.client.getProtocolEra() === 'modern')
          await this.client.discover({ timeout });
        else await this.client.ping({ timeout });
        this.tools = [];
      }
      this.status = 'Connected';
      this.latency = Date.now() - start;
    } catch (e) {
      this.failure = e;
      await this.client?.close().catch(() => {});
      this.client = undefined;
      this.tools = [];
      this.status =
        this.entry.auth === 'oauth' &&
        (!this.oauth?.tokens() || e.message === 'Sign in required')
          ? 'Sign in required'
          : e.status === 401 ||
              e.cause?.status === 401 ||
              e.name === 'UnauthorizedError'
            ? 'Authentication required'
            : 'Unavailable';
      if (e.code === 'EADDRINUSE') this.status = 'Sign-in port busy';
      if (e.code === 'ENOENT') this.status = 'Executable not found';
      if (e.message?.startsWith('Missing environment variable '))
        this.status = e.message;
    } finally {
      this.checked = Date.now();
      this.oauth?.close();
      this.changed();
    }
  }

  async close() {
    this.dead = true;
    this.receiver?.close();
    this.parent?.children.delete(this);
    this.parent?.taskConnections?.delete(this.taskConnectionId);
    await Promise.allSettled([...this.children].map((c) => c.close()));
    this.oauth?.close();
    await this.opening?.close().catch(() => {});
  }
  async call(params, signal, options = {}) {
    const client = this.client;
    try {
      return await client.callTool(params, {
        ...options,
        signal,
        timeout: (this.entry.tool_timeout_sec ?? 60) * 1000,
      });
    } catch (e) {
      if (
        e.status === 401 ||
        e.cause?.status === 401 ||
        e.name === 'UnauthorizedError' ||
        e.message === 'Sign in required'
      ) {
        await client.close();
        this.status = 'Authentication required';
        this.tools = [];
        this.changed();
      }
      throw e;
    }
  }
}

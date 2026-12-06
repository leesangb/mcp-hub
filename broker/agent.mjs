import { legacyTaskSource, startLegacyJob } from './task-versions.mjs';
import {
  legacyTaskMethods,
  legacyPrefix,
  installLegacyTasks,
} from './legacy-tasks.mjs';
import {
  Server,
  ProtocolError,
  CLIENT_CAPABILITIES_META_KEY,
  LOG_LEVEL_META_KEY,
  SUBSCRIPTION_ID_META_KEY,
} from '@modelcontextprotocol/server';
import {
  serveStdio,
  StdioServerTransport,
} from '@modelcontextprotocol/server/stdio';
import { alias, resourceUri, decodeResource, contentUris } from './names.mjs';
import {
  methodPrefix,
  taskMethods,
  subscribeExtensions,
  argumentHeaders,
  installExtensions,
} from './extension-methods.mjs';
import { taskExtension, presentTask, stamped } from './tasks.mjs';
import { installSkills } from './skills.mjs';
import { InteractiveCalls } from './interactive.mjs';
import { identity } from './upstream.mjs';

const invalid = (message) => new ProtocolError(-32602, message);
const cache = { ttlMs: 0, cacheScope: 'private' };
export function connectAgent(socket, hub) {
  return serveAgent(new StdioServerTransport(socket, socket), socket, hub);
}
export function serveAgent(wire, socket, hub, shared) {
  let current, negotiated;
  const taskReplies = new Map();
  const leases = new Map(),
    extraFilters = new Map();
  let ended = false;
  async function release(id) {
    extraFilters.get(id)?.abort.abort();
    extraFilters.delete(id);
    const lease = leases.get(id);
    leases.delete(id);
    if (lease)
      await Promise.allSettled(lease.map(async (pending) => (await pending)()));
  }
  async function watch(uri, agent) {
    const sources = [...hub.sources.values()].filter(
      (s) => s.client?.getServerCapabilities()?.resources,
    );
    const route =
      decodeResource(sources, uri) ??
      (!uri.startsWith('mcp-hub://') && sources.length === 1
        ? { source: sources[0], original: uri }
        : undefined);
    if (!route) throw invalid('Unknown resource');
    return route.source.subscriptions.acquire(route.original, (params) =>
      agent.sendResourceUpdated({ ...params, uri }).catch(() => {}),
    );
  }
  class AgentTransport {
    close() {
      return wire.close();
    }
    async start() {
      const dispatch = this.onmessage;
      wire.onerror = (e) => this.onerror?.(e);
      wire.onclose = () => {
        this.onclose?.();
        socket.emit('close');
      };
      wire.onmessage = (message, extra) => {
        if (message.method === 'notifications/cancelled')
          void release(message.params?.requestId);
        if (
          message.method === 'subscriptions/listen' &&
          (message.params?.notifications?.eventsListChanged ||
            Array.isArray(message.params?.notifications?.taskIds))
        )
          extraFilters.set(message.id, {
            params: message.params,
            abort: new AbortController(),
          });
        if (message.method?.startsWith(methodPrefix)) {
          if (message.id !== undefined)
            void this.send({
              jsonrpc: '2.0',
              id: message.id,
              error: { code: -32601, message: 'Unknown method' },
            });
          return;
        }
        if (
          taskMethods.has(message.method) &&
          message.params?._meta?.['io.modelcontextprotocol/protocolVersion'] ===
            '2026-07-28'
        )
          message = { ...message, method: methodPrefix + message.method };
        if (
          negotiated === '2025-11-25' &&
          !message.params?._meta?.['io.modelcontextprotocol/protocolVersion'] &&
          (legacyTaskMethods.has(message.method) ||
            (message.method === 'tools/call' && message.params?.task))
        ) {
          message = { ...message, method: legacyPrefix + message.method };
        }
        dispatch(message, extra);
      };
      return wire.start();
    }
    async send(message, opts) {
      if (message.result?.protocolVersion && message.result?.serverInfo)
        negotiated = message.result.protocolVersion;
      if (message.method === 'notifications/subscriptions/acknowledged') {
        const id = message.params._meta[SUBSCRIPTION_ID_META_KEY];
        const ext = extraFilters.get(id);
        if (ext)
          Object.assign(
            message.params.notifications,
            await subscribeExtensions(
              hub,
              ext.params,
              id,
              (m) => wire.send(m, opts),
              ext.abort.signal,
            ),
          );
        const uris = message.params.notifications?.resourceSubscriptions ?? [];
        const pending = uris.map((uri) => watch(uri, current));
        leases.set(id, pending);
        const accepted = await Promise.allSettled(pending);
        if (ended || !leases.has(id)) return;
        if (uris.length)
          message.params.notifications.resourceSubscriptions = uris.filter(
            (_, i) => accepted[i].status === 'fulfilled',
          );
      }
      if (!message.method && extraFilters.has(message.id))
        void release(message.id);
      if (!message.method && taskReplies.has(message.id)) {
        if (message.result)
          message = {
            ...message,
            result: stamped(taskReplies.get(message.id), identity),
          };
        taskReplies.delete(message.id);
      }
      return wire.send(message, opts);
    }
  }
  const transport = new AgentTransport();
  const handle = serveStdio(
    async ({ era }) => {
      await hub.ready();
      const instructions = [...hub.sources.values()]
        .map((source) => {
          const guidance = source.client?.getInstructions();
          return guidance ? source.name + '\n' + guidance : '';
        })
        .filter(Boolean)
        .join('\n\n');
      const server = new Server(identity, {
        ...(instructions && { instructions }),
        capabilities: {
          tools: { listChanged: true },
          prompts: { listChanged: true },
          resources: { listChanged: true, subscribe: true },
          completions: {},
          logging: {},
        },
      });
      current = server;
      const interactive =
        shared && era === 'modern'
          ? (shared.interactive ??= new InteractiveCalls(era, server))
          : new InteractiveCalls(era, server);
      if (interactive !== shared?.interactive)
        socket.once('close', () => interactive.close());
      if (era === 'legacy') {
        server.setRequestHandler('logging/setLevel', ({ params }) => {
          interactive.logLevel = params.level;
          return {};
        });
        server.setNotificationHandler('notifications/roots/list_changed', () =>
          interactive.rootsChanged(),
        );
      }
      const online = () => {
        hub.sync();
        return [...hub.sources.values()].filter(
          (s) => s.status === 'Connected' && s.client,
        );
      };
      const capable = (key) =>
        online().filter((s) => s.client.getServerCapabilities()?.[key]);
      if (era === 'legacy')
        installLegacyTasks(server, online, hub, socket, (m) => wire.send(m));
      const uriRoute = (uri) => {
        const route = decodeResource(online(), uri);
        if (
          !route &&
          !uri.startsWith('mcp-hub://') &&
          capable('resources').length === 1
        )
          return {
            source: capable('resources')[0],
            original: uri,
            unqualified: true,
          };
        if (!route) throw invalid('Unknown resource');
        return route;
      };
      async function list(method, key, cap, project) {
        const pages = await Promise.all(
          capable(cap).map(async (source) => {
            const result = await source.client[method](undefined, {
              cacheMode: 'bypass',
            });
            return result[key].map((item) => project(source, item));
          }),
        );
        return { [key]: pages.flat(), ...cache };
      }
      let promptRoutes = new Map();
      const listPrompts = async () => {
        const next = new Map();
        const result = await list(
          'listPrompts',
          'prompts',
          'prompts',
          (source, item) => {
            const name = alias(source.name, item.name);
            next.set(name, { source, original: item.name });
            return { ...item, name };
          },
        );
        promptRoutes = next;
        return result;
      };
      async function promptRoute(name) {
        await listPrompts();
        const route = promptRoutes.get(name);
        if (!route) {
          const matches = [...promptRoutes.values()].filter(
            (r) => r.original === name && online().includes(r.source),
          );
          if (matches.length === 1) return matches[0];
        }
        if (!route || !online().includes(route.source))
          throw invalid('Unknown prompt');
        return route;
      }
      const options = (ctx, params) => ({
        signal: ctx.mcpReq.signal,
        allowInputRequired: true,
        ...(params._meta?.progressToken !== undefined && {
          onprogress: (p) =>
            ctx.mcpReq.notify({
              method: 'notifications/progress',
              params: { ...p, progressToken: params._meta.progressToken },
            }),
        }),
      });
      function outbound(params, ctx, source) {
        const meta = { ...params._meta };
        delete meta.progressToken;
        if (source.client.getProtocolEra() === 'modern') {
          meta[CLIENT_CAPABILITIES_META_KEY] = source.capabilities(
            ctx.mcpReq.envelope?.[CLIENT_CAPABILITIES_META_KEY] ??
              server.getClientCapabilities() ??
              {},
          );
          if (ctx.mcpReq.envelope?.[LOG_LEVEL_META_KEY])
            meta[LOG_LEVEL_META_KEY] = ctx.mcpReq.envelope[LOG_LEVEL_META_KEY];
        }
        const state = ctx.mcpReq.requestState();
        return {
          ...params,
          _meta: meta,
          ...(state !== undefined && { requestState: state }),
          ...(ctx.mcpReq.inputResponses && {
            inputResponses: ctx.mcpReq.inputResponses,
          }),
        };
      }
      installExtensions(server, era, online, outbound, (message) =>
        transport.send(message),
      );
      installSkills(server, online, uriRoute, outbound);
      server.setRequestHandler('tools/list', async () => {
        await hub.ready();
        return {
          tools: [...hub.routes().values()].map((x) => x.tool),
          ...cache,
        };
      });
      server.setRequestHandler('tools/call', async ({ params }, ctx) => {
        hub.sync();
        const route = hub.lookupTool(params.name);
        if (!route?.server.client) throw invalid('Unknown or disabled tool');
        const args = {
          ...outbound(params, ctx, route.server),
          name: route.original,
        };
        if (
          era === 'modern' &&
          legacyTaskSource(route.server) &&
          ['optional', 'required'].includes(route.tool.execution?.taskSupport)
        ) {
          if (
            ctx.mcpReq.envelope?.[CLIENT_CAPABILITIES_META_KEY]?.extensions?.[
              taskExtension
            ]
          ) {
            const result = await interactive.execute(
              route.server,
              'tools/call',
              args,
              ctx,
              options(ctx, params),
              (up, opts) => {
                hub.sync();
                if (hub.lookupTool(params.name)?.server !== route.server)
                  throw invalid('Unknown or disabled tool');
                return startLegacyJob(route.server, up, args, opts);
              },
            );
            if (result.resultType === 'task') {
              taskReplies.set(ctx.mcpReq.id, result);
              return { content: [] };
            }
            if (result.resultType === 'input_required') return result;
            return server.projectCallToolResult(
              result,
              route.tool.outputSchema,
            );
          }
          if (route.tool.execution.taskSupport === 'required')
            throw new ProtocolError(-32021, 'Client must declare Tasks', {
              requiredCapabilities: { extensions: { [taskExtension]: {} } },
            });
        }
        if (
          era === 'modern' &&
          route.server.client.getServerCapabilities()?.extensions?.[
            taskExtension
          ] &&
          args._meta?.[CLIENT_CAPABILITIES_META_KEY]?.extensions?.[
            taskExtension
          ]
        ) {
          if (params._meta?.progressToken !== undefined)
            args._meta.progressToken = params._meta.progressToken;
          const raw = await route.server.wire.request('tools/call', args, {
            signal: ctx.mcpReq.signal,
            headers: argumentHeaders(route.tool.inputSchema, args.arguments),
            event: (n) => {
              if (n.method === 'notifications/progress')
                void ctx.mcpReq
                  .notify({
                    ...n,
                    params: {
                      ...n.params,
                      progressToken: params._meta?.progressToken,
                    },
                  })
                  .catch(() => {});
            },
          });
          if (raw.resultType === 'task') {
            taskReplies.set(ctx.mcpReq.id, presentTask(route.server, raw));
            return { content: [] };
          }
          if (raw.resultType === 'input_required') return raw;
          return server.projectCallToolResult(
            {
              ...raw,
              ...(raw.content && {
                content: raw.content.map((x) =>
                  contentUris(route.server.name, x),
                ),
              }),
            },
            route.tool.outputSchema,
          );
        }
        const result = await interactive.execute(
          route.server,
          'tools/call',
          args,
          ctx,
          options(ctx, params),
          (up, opts) => {
            hub.sync();
            if (hub.lookupTool(params.name)?.server !== route.server)
              throw invalid('Unknown or disabled tool');
            return up.call(args, opts.signal, {
              ...opts,
              toolDefinition: route.server.tools.find(
                (t) => t.name === route.original,
              ),
            });
          },
        );
        if (result.resultType === 'input_required') return result;
        const converted = {
          ...result,
          ...(result.content && {
            content: result.content.map((x) =>
              contentUris(route.server.name, x),
            ),
          }),
        };
        return server.projectCallToolResult(converted, route.tool.outputSchema);
      });
      server.setRequestHandler('prompts/list', listPrompts);
      server.setRequestHandler('prompts/get', async ({ params }, ctx) => {
        const { source, original } = await promptRoute(params.name);
        const args = { ...outbound(params, ctx, source), name: original };
        const result = await interactive.execute(
          source,
          'prompts/get',
          args,
          ctx,
          options(ctx, params),
          (up, opts) => up.client.getPrompt(args, opts),
        );
        if (result.resultType === 'input_required') return result;
        return {
          ...result,
          messages: result.messages.map((m) => ({
            ...m,
            content: contentUris(source.name, m.content),
          })),
        };
      });
      server.setRequestHandler('resources/list', () =>
        list('listResources', 'resources', 'resources', (s, r) => ({
          ...r,
          uri: resourceUri(s.name, r.uri),
        })),
      );
      server.setRequestHandler('resources/templates/list', () =>
        list(
          'listResourceTemplates',
          'resourceTemplates',
          'resources',
          (s, t) => ({ ...t, uriTemplate: resourceUri(s.name, t.uriTemplate) }),
        ),
      );
      server.setRequestHandler('resources/read', async ({ params }, ctx) => {
        const { source, original, unqualified } = uriRoute(params.uri);
        const args = { ...outbound(params, ctx, source), uri: original };
        const result = await interactive.execute(
          source,
          'resources/read',
          args,
          ctx,
          options(ctx, params),
          (up, opts) =>
            up.client.readResource(args, { ...opts, cacheMode: 'bypass' }),
        );
        if (result.resultType === 'input_required') return result;
        return {
          ...result,
          ...cache,
          contents: result.contents.map((r) => ({
            ...r,
            uri:
              unqualified && r.uri === original
                ? original
                : resourceUri(source.name, r.uri),
          })),
        };
      });
      server.setRequestHandler(
        'completion/complete',
        async ({ params }, ctx) => {
          const ref = params.ref;
          const { source, original } =
            ref.type === 'ref/prompt'
              ? await promptRoute(ref.name)
              : uriRoute(ref.uri);
          return source.client.complete(
            {
              ...outbound(params, ctx, source),
              ref:
                ref.type === 'ref/prompt'
                  ? { ...ref, name: original }
                  : { ...ref, uri: original },
            },
            options(ctx, params),
          );
        },
      );
      if (era === 'legacy') {
        const legacy = new Map();
        server.setRequestHandler(
          'resources/subscribe',
          async ({ params }, ctx) => {
            if (!legacy.has(params.uri)) {
              const { source, original } = uriRoute(params.uri);
              const pending = interactive.execute(
                source,
                'resources/subscribe',
                params,
                ctx,
                options(ctx, params),
                (up) =>
                  up.subscriptions.acquire(original, (update) =>
                    server
                      .sendResourceUpdated({ ...update, uri: params.uri })
                      .catch(() => {}),
                  ),
              );
              legacy.set(params.uri, pending);
              try {
                await pending;
              } catch (e) {
                legacy.delete(params.uri);
                throw e;
              }
            }
            return {};
          },
        );
        server.setRequestHandler(
          'resources/unsubscribe',
          async ({ params }) => {
            const pending = legacy.get(params.uri);
            legacy.delete(params.uri);
            if (pending) await (await pending)();
            return {};
          },
        );
        socket.once('close', () => {
          for (const p of legacy.values())
            p.then((stop) => stop()).catch(() => {});
        });
      }
      server.oninitialized = () => hub.agents.add(server);
      if (era === 'modern') hub.agents.add(server);
      server.onclose = () => hub.agents.delete(server);
      return server;
    },
    { transport },
  );
  socket.once('close', () => {
    ended = true;
    for (const id of new Set([...leases.keys(), ...extraFilters.keys()]))
      void release(id);
    hub.agents.delete(current);
    void handle.close();
  });
  return handle;
}

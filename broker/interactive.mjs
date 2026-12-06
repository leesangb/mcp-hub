import { taskInput } from './task-versions.mjs';
import { randomUUID } from 'node:crypto';
import { isDeepStrictEqual } from 'node:util';
import {
  ProtocolError,
  CLIENT_CAPABILITIES_META_KEY,
  LOG_LEVEL_META_KEY,
  inputRequired,
} from '@modelcontextprotocol/server';

// Pre-2026 stdio callbacks do not identify the request that caused them.
// Serialize interactive calls on an agent-owned session; other agents stay independent.
async function requestInput(turn, request, signal, suspended) {
  signal.throwIfAborted();
  turn.controller.signal.throwIfAborted();
  const state = randomUUID();
  const answer = Promise.withResolvers();
  turn.answer = answer;
  suspended.set(state, turn);
  turn.unbind();
  const abort = () => answer.reject(Error('Upstream input cancelled'));
  signal.addEventListener('abort', abort, { once: true });
  turn.next.resolve(
    inputRequired({ inputRequests: { answer: request }, requestState: state }),
  );
  try {
    return await answer.promise;
  } finally {
    signal.removeEventListener('abort', abort);
    suspended.delete(state);
    turn.answer = undefined;
  }
}
function bindRound(turn, ctx) {
  turn.unbind?.();
  turn.ctx = ctx;
  const signal = ctx.mcpReq.signal;
  const abort = () => turn.controller.abort(signal.reason);
  if (signal.aborted) abort();
  else signal.addEventListener('abort', abort, { once: true });
  turn.unbind = () => signal.removeEventListener('abort', abort);
}
export class InteractiveCalls {
  peers = new Map();
  suspended = new Map();
  constructor(era, agent) {
    this.era = era;
    this.agent = agent;
  }
  async execute(source, method, params, ctx, opts, invoke) {
    const caps =
      ctx.mcpReq.envelope?.[CLIENT_CAPABILITIES_META_KEY] ??
      this.agent.getClientCapabilities() ??
      {};
    const original = { ...params };
    delete original._meta;
    delete original.requestState;
    delete original.inputResponses;
    const token = ctx.mcpReq.requestState();
    if (source.client.getProtocolEra() === 'legacy' && token !== undefined) {
      const turn = this.suspended.get(token);
      if (
        !turn ||
        turn.source !== source ||
        turn.method !== method ||
        !isDeepStrictEqual(turn.original, original) ||
        !ctx.mcpReq.inputResponses?.answer
      )
        throw new ProtocolError(
          -32602,
          'Invalid or expired input continuation',
        );
      this.suspended.delete(token);
      turn.next = Promise.withResolvers();
      bindRound(turn, ctx);
      turn.answer.resolve(ctx.mcpReq.inputResponses.answer);
      return turn.next.promise;
    }
    const logLevel = ctx.mcpReq.envelope?.[LOG_LEVEL_META_KEY] ?? this.logLevel;
    // Discovery lists modern revisions only. Try a legacy initialize for a
    // legacy agent before falling back to the server's negotiated modern era.
    const preferLegacy =
      this.era === 'legacy' &&
      source.client.getProtocolEra() === 'modern' &&
      source.supportsLegacyCallbacks !== false;
    if (
      !logLevel &&
      ((source.client.getProtocolEra() === 'modern' && !preferLegacy) ||
        !(caps.elicitation || caps.sampling || caps.roots))
    )
      return invoke(source, opts);
    const key = JSON.stringify([source.name, caps, logLevel]);
    let peer = this.peers.get(key);
    if (
      peer?.source !== source ||
      peer?.connection.dead ||
      peer?.disconnected ||
      !peer?.opening
    ) {
      const previous = peer;
      if (previous) void previous.connection.close();
      peer = { source, queue: Promise.resolve() };
      const onRequest = async (request, callbackContext) => {
        if (this.era === 'modern') {
          const input = taskInput(
            peer.connection,
            request,
            callbackContext.mcpReq.signal,
            peer.turn,
          );
          if (input) return input;
        }
        const turn = peer.turn;
        if (!turn)
          throw new ProtocolError(
            -32601,
            'No requesting agent for this callback',
          );
        if (this.era === 'legacy')
          return turn.ctx.mcpReq.send(request, {
            signal: callbackContext.mcpReq.signal,
          });
        const ask = () =>
          requestInput(
            turn,
            request,
            callbackContext.mcpReq.signal,
            this.suspended,
          );
        const answer = turn.inputs.then(ask);
        turn.inputs = answer.catch(() => {});
        return answer;
      };
      let upstreamCaps = caps;
      if (
        this.era === 'modern' &&
        source.client.getProtocolEra() === 'legacy' &&
        caps.extensions?.['io.modelcontextprotocol/tasks']
      ) {
        upstreamCaps = {
          ...caps,
          tasks: {
            requests: {
              ...(caps.sampling && { sampling: { createMessage: {} } }),
              ...(caps.elicitation && { elicitation: { create: {} } }),
            },
          },
        };
      }
      const connection = source.forAgent(upstreamCaps, onRequest, (n) => {
        if (n.method === 'notifications/message' && peer.turn && logLevel) {
          const { level, data, logger } = n.params;
          return peer.turn.ctx.mcpReq.log(level, data, logger);
        }
        if (n.method === 'notifications/elicitation/complete')
          return this.agent.notification(n);
      });
      connection.legacyTaskReceiver = !!upstreamCaps.tasks;
      connection.preferLegacy = preferLegacy;
      peer.connection = connection;
      connection.changed = () => {
        if (!connection.client) peer.disconnected = true;
      };
      peer.opening = connection
        .open(false)
        .catch(async (error) => {
          if (
            !preferLegacy ||
            (error.code !== -32601 &&
              error.code !== -32022 &&
              error.status !== 404 &&
              error.status !== 405 &&
              error.code !== -32600)
          )
            throw error;
          source.supportsLegacyCallbacks = false;
          connection.preferLegacy = false;
          return connection.open(false);
        })
        .then(async () => {
          if (
            logLevel &&
            connection.client.getProtocolEra() === 'legacy' &&
            connection.client.getServerCapabilities()?.logging
          )
            await connection.client.setLoggingLevel(logLevel);
        })
        .catch(async (e) => {
          this.peers.delete(key);
          await connection.close();
          throw e;
        });
      this.peers.set(key, peer);
    }
    await peer.opening;
    const turn = {
      inputs: Promise.resolve(),
      next: Promise.withResolvers(),
      ctx,
      method,
      source,
      original,
      controller: new AbortController(),
    };
    bindRound(turn, ctx);
    const response = turn.next.promise;
    const run = async () => {
      try {
        ctx.mcpReq.signal.throwIfAborted();
        if (peer.connection.dead || !peer.connection.client)
          throw new ProtocolError(-32603, 'Upstream session closed');
        peer.turn = turn;
        const result = await invoke(peer.connection, {
          ...opts,
          signal: turn.controller.signal,
        });
        turn.next.resolve(result);
      } catch (e) {
        turn.next.reject(e);
      } finally {
        turn.unbind();
        turn.controller.abort();
        peer.turn = undefined;
        turn.answer?.reject(Error('Upstream call ended'));
      }
    };
    peer.queue = peer.queue.then(run, run);
    return response;
  }
  async rootsChanged() {
    await Promise.allSettled(
      [...this.peers.values()].map((p) =>
        p.connection.client?.sendRootsListChanged(),
      ),
    );
  }
  close() {
    for (const p of this.peers.values()) {
      p.turn?.controller.abort();
      p.turn?.answer?.reject(Error('Agent disconnected'));
      p.connection.detached = true;
      if (!p.connection.publishedLegacyIds?.size) void p.connection.close();
    }
    this.peers.clear();
    this.suspended.clear();
  }
}

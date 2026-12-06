// The core SDK deliberately rejects extension-defined result discriminators.
// Coordinate extension RPCs on its authenticated transport, using a disjoint ID space.
import { randomUUID } from 'node:crypto';
import {
  ProtocolError,
  CLIENT_CAPABILITIES_META_KEY,
  PROTOCOL_VERSION_META_KEY,
  CLIENT_INFO_META_KEY,
  SUBSCRIPTION_ID_META_KEY,
} from '@modelcontextprotocol/client';

export class ExtensionWire {
  pending = new Map();
  constructor(client, identity, notify) {
    this.client = client;
    this.identity = identity;
    const transport = client.transport;
    const receive = transport.onmessage,
      closed = transport.onclose;
    transport.onmessage = (frame, extra) => {
      if (!frame.method && this.pending.has(frame.id)) {
        const op = this.pending.get(frame.id);
        if (frame.error)
          op.reject(
            new ProtocolError(
              frame.error.code,
              frame.error.message,
              frame.error.data,
            ),
          );
        else op.resolve(frame.result);
        return;
      }
      if (
        frame.method === 'notifications/tasks/status' &&
        frame.id === undefined &&
        client.getProtocolEra() === 'legacy'
      ) {
        Promise.resolve(notify?.(frame)).catch(() => {});
        return;
      }
      const owner =
        frame.params?._meta?.[SUBSCRIPTION_ID_META_KEY] ??
        frame.params?.progressToken;
      if (frame.method && frame.id === undefined && this.pending.has(owner)) {
        const op = this.pending.get(owner);
        op.event?.(frame);
        return;
      }
      receive?.(frame, extra);
    };
    transport.onclose = () => {
      for (const op of this.pending.values())
        op.reject(Error('Upstream closed'));
      closed?.();
    };
  }
  async request(
    method,
    params,
    { signal, headers, event, timeout = 60000 } = {},
  ) {
    const id = 'extension:' + randomUUID(),
      transport = this.client.transport;
    if (!transport) throw Error('Upstream disconnected');
    const reply = Promise.withResolvers();
    const meta = { ...params?._meta };
    if (this.client.getProtocolEra() === 'modern') {
      meta[PROTOCOL_VERSION_META_KEY] =
        this.client.getNegotiatedProtocolVersion();
      meta[CLIENT_INFO_META_KEY] ??= this.identity;
      meta[CLIENT_CAPABILITIES_META_KEY] ??= {};
    }
    if (meta.progressToken !== undefined) meta.progressToken = id;
    const abort = new AbortController();
    const cancel = () => {
      abort.abort();
      if (this.client.transport === transport)
        void transport
          .send({
            jsonrpc: '2.0',
            method: 'notifications/cancelled',
            params: { requestId: id, _meta: meta },
          })
          .catch(() => {});
      reply.reject(
        new ProtocolError(-32000, 'Extension request cancelled or timed out'),
      );
    };
    this.pending.set(id, { ...reply, event });
    const timer = timeout ? setTimeout(cancel, timeout).unref() : undefined;
    try {
      signal?.throwIfAborted();
      signal?.addEventListener('abort', cancel, { once: true });
      void transport
        .send(
          { jsonrpc: '2.0', id, method, params: { ...params, _meta: meta } },
          {
            headers,
            requestSignal: abort.signal,
            onRequestStreamEnd: () =>
              reply.reject(Error('Upstream stream ended')),
          },
        )
        .catch(reply.reject);
      return await reply.promise;
    } finally {
      clearTimeout(timer);
      this.pending.delete(id);
      signal?.removeEventListener('abort', cancel);
    }
  }
}

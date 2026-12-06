// A source may have several agents interested in the same upstream URI.
// Hold a single subscription until the last listener goes away.
export class ResourceSubscriptions {
  entries = new Map();
  client;
  async attach(client) {
    this.client = client;
    for (const [uri, entry] of this.entries)
      this.start(uri, entry).catch(() => {});
  }
  start(uri, entry) {
    const client = this.client;
    if (!client?.getServerCapabilities()?.resources?.subscribe)
      throw Error('Upstream has no resource subscription capability');
    entry.pending = (async () => {
      if (client.getProtocolEra() === 'modern') {
        const handle = await client.listen({ resourceSubscriptions: [uri] });
        if (!handle.honoredFilter.resourceSubscriptions?.includes(uri)) {
          await handle.close();
          throw Error('Upstream declined subscription');
        }
        return () => handle.close();
      }
      await client.subscribeResource({ uri });
      return () => client.unsubscribeResource({ uri });
    })();
    return entry.pending;
  }
  async acquire(uri, notify) {
    let entry = this.entries.get(uri);
    if (!entry) {
      entry = { listeners: new Set() };
      this.entries.set(uri, entry);
      try {
        this.start(uri, entry);
      } catch (error) {
        this.entries.delete(uri);
        throw error;
      }
    }
    entry.listeners.add(notify);
    try {
      await entry.pending;
    } catch (error) {
      entry.listeners.delete(notify);
      if (!entry.listeners.size && this.entries.get(uri) === entry)
        this.entries.delete(uri);
      throw error;
    }
    return async () => {
      entry.listeners.delete(notify);
      if (entry.listeners.size || this.entries.get(uri) !== entry) return;
      this.entries.delete(uri);
      const stop = await entry.pending;
      await stop();
    };
  }
  updated(params) {
    for (const send of this.entries.get(params.uri)?.listeners ?? [])
      send(params);
  }
}

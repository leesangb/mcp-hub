// Independent test driver for the same control pipe and socket used by the desktop app and agents.
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdtempSync, writeFileSync, rmSync } from 'node:fs';
import { createInterface } from 'node:readline';
import { join, resolve } from 'node:path';
import { tmpdir } from 'node:os';
import { connect } from 'node:net';

export class NativeHub {
  constructor(name, entry, options = {}) {
    this.name = name;
    this.entry = entry;
    this.options = options;
    this.dir = options.directory ?? mkdtempSync(join(tmpdir(), 'mcp-native-'));
    this.pending = new Map();
    this.sequence = 0;
    this.snapshots = [];
    this.client = {
      callTool: (params) => this.request('tools/call', params),
      listResources: () => this.request('resources/list'),
      readResource: (params) => this.request('resources/read', params),
      listPrompts: () => this.request('prompts/list'),
      getPrompt: (params) => this.request('prompts/get', params),
    };
  }
  send(action) {
    this.process.stdin.write(JSON.stringify(action) + '\n');
  }
  async refresh(interactive = false) {
    this.snapshots.length = 0;
    const ready = new Promise((resolve, reject) => {
      this.checked = resolve;
      this.failed = reject;
    });
    if (!this.process) {
      writeFileSync(
        join(this.dir, 'config.json'),
        JSON.stringify({ mcpServers: { [this.name]: this.entry } }),
      );
      this.process = spawn(
        resolve(process.env.HUB_TEST_BIN ?? 'target/debug/mcp-hub'),
        ['--broker'],
        {
          env: { ...process.env, MCP_HUB_HOME: this.dir },
          stdio: ['pipe', 'pipe', 'inherit'],
        },
      );
      this.exit = once(this.process, 'exit');
      this.exit.then(() => this.failed?.(Error('Gateway exited')));
      createInterface({ input: this.process.stdout }).on('line', (line) => {
        const message = JSON.parse(line);
        if (message.openUrl) {
          Promise.resolve(this.options.open?.(message.openUrl)).catch((error) =>
            this.failed?.(error),
          );
        }
        const server = message.servers?.find((s) => s.name === this.name);
        if (!server || server.status === 'Connecting') return;
        this.status = server.status;
        this.tools = server.tools;
        this.snapshots.push(server);
        this.checked?.();
      });
      await ready;
      if (interactive && this.status === 'Sign in required')
        return this.refresh(true);
    } else {
      this.send({ op: interactive ? 'authorize' : 'refresh', name: this.name });
      await ready;
    }
    this.checked = undefined;
    this.failed = undefined;
    if (this.status === 'Connected') {
      const list = await this.request('tools/list');
      this.tools = list.tools.map((t) => ({
        ...t,
        name:
          this.snapshots.at(-1).tools.find((x) => x.public_name === t.name)
            ?.name ?? t.name,
      }));
    }
  }
  async request(method, params = {}) {
    if (!this.socket) {
      this.socket = connect(join(this.dir, 'agent.sock'));
      await once(this.socket, 'connect');
      createInterface({ input: this.socket }).on('line', (line) => {
        const frame = JSON.parse(line);
        const p = this.pending.get(frame.id);
        if (!p || frame.method) return;
        this.pending.delete(frame.id);
        if (frame.error)
          p.reject(Object.assign(Error(frame.error.message), frame.error));
        else p.resolve(frame.result);
      });
    }
    const id = ++this.sequence,
      pending = Promise.withResolvers();
    this.pending.set(id, pending);
    this.socket.write(
      JSON.stringify({
        jsonrpc: '2.0',
        id,
        method,
        params: {
          ...params,
          _meta: {
            ...params._meta,
            'io.modelcontextprotocol/protocolVersion': '2026-07-28',
            'io.modelcontextprotocol/clientCapabilities':
              params._meta?.['io.modelcontextprotocol/clientCapabilities'] ??
              this.clientCapabilities ??
              {},
          },
        },
      }) + '\n',
    );
    return pending.promise;
  }
  async call(params) {
    let result = await this.request('tools/call', params);
    while (result.resultType === 'input_required' && this.reverse) {
      const answers = {};
      for (const [key, request] of Object.entries(result.inputRequests))
        answers[key] = await this.reverse(request);
      result = await this.request('tools/call', {
        ...params,
        requestState: result.requestState,
        inputResponses: answers,
      });
    }
    return result;
  }
  disconnect() {
    this.socket?.destroy();
    this.socket = undefined;
  }
  async close() {
    this.disconnect();
    if (this.process) {
      this.process.stdin.end();
      await this.exit;
    }
    if (!this.options.directory)
      rmSync(this.dir, { force: true, recursive: true });
  }
}

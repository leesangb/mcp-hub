import { Server } from '@modelcontextprotocol/sdk/server/index.js';
import { StdioServerTransport } from '@modelcontextprotocol/sdk/server/stdio.js';
import {
  ListToolsRequestSchema,
  CallToolRequestSchema,
} from '@modelcontextprotocol/sdk/types.js';

const server = new Server(
  { name: 'fixture', version: '1' },
  { capabilities: { tools: {} } },
);
server.setRequestHandler(ListToolsRequestSchema, () => ({
  tools: [
    {
      name: 'echo',
      description: 'Return the text and process ID',
      inputSchema: { type: 'object', properties: { text: { type: 'string' } } },
    },
  ],
}));
let calls = 0;
server.setRequestHandler(CallToolRequestSchema, async (req) => {
  if (req.params.arguments?.text === 'two questions') {
    const responses = await Promise.all(
      ['First?', 'Second?'].map((message) =>
        server.elicitInput({
          mode: 'form',
          message,
          requestedSchema: {
            type: 'object',
            properties: { name: { type: 'string' } },
          },
        }),
      ),
    );
    return {
      content: [
        { type: 'text', text: responses.map((r) => r.content.name).join(',') },
      ],
    };
  }
  if (req.params.arguments?.text === 'interactive') {
    const sequence = ++calls;
    const answer = await server.elicitInput({
      mode: 'form',
      message: 'Your name?',
      requestedSchema: {
        type: 'object',
        properties: { name: { type: 'string' } },
      },
    });
    return {
      content: [{ type: 'text', text: answer.content.name + ' ' + sequence }],
    };
  }
  return {
    content: [
      { type: 'text', text: req.params.arguments.text + '@' + process.pid },
    ],
  };
});
await server.connect(new StdioServerTransport());

// Model a server that keeps its event loop alive after the client ends stdin.
if (process.argv.includes('--wait-for-signal')) setInterval(() => {}, 60000);

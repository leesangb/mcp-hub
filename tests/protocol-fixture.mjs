import { Server, inputRequired } from '@modelcontextprotocol/server';
import { serveStdio } from '@modelcontextprotocol/server/stdio';

serveStdio(({ era }) => {
  const server = new Server(
    { name: 'fixture', version: '1' },
    {
      capabilities: {
        resources: { subscribe: true, listChanged: true },
        tools: {},
        prompts: {},
        completions: {},
      },
    },
  );
  server.setRequestHandler('resources/list', () => ({
    resources: [{ uri: 'test://docs/one', name: 'one' }],
  }));
  server.setRequestHandler('resources/templates/list', () => ({
    resourceTemplates: [
      { uriTemplate: 'test://docs/{name}', name: 'document' },
    ],
  }));
  server.setRequestHandler('resources/read', ({ params }) => ({
    contents: [{ uri: params.uri, text: params.uri }],
  }));
  server.setRequestHandler('resources/subscribe', () => ({}));
  server.setRequestHandler('resources/unsubscribe', () => ({}));
  server.setRequestHandler('prompts/list', () => ({
    prompts: [{ name: 'doc' }],
  }));
  server.setRequestHandler('prompts/get', () => ({
    messages: [
      {
        role: 'user',
        content: {
          type: 'resource',
          resource: { uri: 'test://docs/one', text: 'read me' },
        },
      },
    ],
  }));
  server.setRequestHandler('completion/complete', ({ params }) => ({
    completion: { values: [params.argument.value + '-one'] },
  }));
  server.setRequestHandler('tools/list', () => ({
    tools: ['change', 'ask'].map((name) => ({
      name,
      inputSchema: { type: 'object' },
    })),
  }));
  server.setRequestHandler('tools/call', async ({ params }, ctx) => {
    if (params.name === 'ask') {
      if (!ctx.mcpReq.inputResponses?.question)
        return inputRequired({
          inputRequests: {
            question: {
              method: 'elicitation/create',
              params: {
                mode: 'form',
                message: 'Pick a name',
                requestedSchema: {
                  type: 'object',
                  properties: { name: { type: 'string' } },
                },
              },
            },
          },
          requestState: 'demo',
        });
      return {
        content: [
          {
            type: 'text',
            text: ctx.mcpReq.inputResponses.question.content.name,
          },
        ],
      };
    }
    await server.sendResourceUpdated({ uri: 'test://docs/one' });
    return { content: [{ type: 'text', text: era }] };
  });
  return server;
});

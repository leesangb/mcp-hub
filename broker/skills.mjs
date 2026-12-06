import {
  SKILLS_EXTENSION_ID,
  SKILLS_LIST_METHOD,
  SKILLS_GET_METHOD,
  RESOURCES_DIRECTORY_READ_METHOD,
  ListSkillsRequestParamsSchema,
  ListSkillsResultSchema,
  GetSkillRequestParamsSchema,
  GetSkillResultSchema,
  ReadResourceDirectoryRequestParamsSchema,
  ReadResourceDirectoryResultSchema,
  skillsCapabilityOf,
} from '@modelcontextprotocol/core/ext/skills';
import { ProtocolError } from '@modelcontextprotocol/server';
import { resourceUri } from './names.mjs';

function present(source, skill) {
  return {
    ...skill,
    uri: resourceUri(source.name, skill.uri),
    resources: Array.isArray(skill.resources)
      ? skill.resources.map((r) => ({
          ...r,
          uri: resourceUri(source.name, r.uri),
        }))
      : skill.resources,
  };
}
export function installSkills(server, sources, owner, outbound) {
  const serving = () =>
    sources().filter((s) =>
      skillsCapabilityOf(s.client.getServerCapabilities()),
    );
  const initial = serving();
  if (!initial.length) return;
  const directoryRead = initial.every(
    (s) => skillsCapabilityOf(s.client.getServerCapabilities()).directoryRead,
  );
  server.registerCapabilities({
    extensions: { [SKILLS_EXTENSION_ID]: { directoryRead } },
  });
  server.setRequestHandler(
    SKILLS_LIST_METHOD,
    { params: ListSkillsRequestParamsSchema, result: ListSkillsResultSchema },
    async (params, ctx) => {
      const lists = await Promise.all(
        serving().map(async (source) => {
          const result = [],
            seen = new Set();
          let cursor;
          do {
            const page = await source.client.request(
              {
                method: SKILLS_LIST_METHOD,
                params: outbound({ ...params, cursor }, ctx, source),
              },
              ListSkillsResultSchema,
              { signal: ctx.mcpReq.signal },
            );
            result.push(...page.skills.map((s) => present(source, s)));
            cursor = page.nextCursor;
            if (seen.has(cursor))
              throw new ProtocolError(-32603, 'Repeated skill cursor');
            seen.add(cursor);
          } while (cursor);
          return result;
        }),
      );
      return { skills: lists.flat(), ttlMs: 0, cacheScope: 'private' };
    },
  );
  server.setRequestHandler(
    SKILLS_GET_METHOD,
    { params: GetSkillRequestParamsSchema, result: GetSkillResultSchema },
    async (params, ctx) => {
      const { source, original } = owner(params.uri);
      if (!serving().includes(source))
        throw new ProtocolError(-32602, 'Unknown skill');
      const result = await source.client.request(
        {
          method: SKILLS_GET_METHOD,
          params: outbound({ ...params, uri: original }, ctx, source),
        },
        GetSkillResultSchema,
        { signal: ctx.mcpReq.signal },
      );
      return {
        ...result,
        skill: present(source, result.skill),
        ttlMs: 0,
        cacheScope: 'private',
      };
    },
  );
  if (directoryRead)
    server.setRequestHandler(
      RESOURCES_DIRECTORY_READ_METHOD,
      {
        params: ReadResourceDirectoryRequestParamsSchema,
        result: ReadResourceDirectoryResultSchema,
      },
      async (params, ctx) => {
        const { source, original } = owner(params.uri);
        const result = await source.client.request(
          {
            method: RESOURCES_DIRECTORY_READ_METHOD,
            params: outbound({ ...params, uri: original }, ctx, source),
          },
          ReadResourceDirectoryResultSchema,
          { signal: ctx.mcpReq.signal },
        );
        return {
          ...result,
          resources: result.resources.map((r) => ({
            ...r,
            uri: resourceUri(source.name, r.uri),
          })),
          ttlMs: 0,
          cacheScope: 'private',
        };
      },
    );
}

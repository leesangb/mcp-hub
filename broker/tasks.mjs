import {
  createCipheriv,
  createDecipheriv,
  createHash,
  createHmac,
  randomBytes,
} from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { directory } from './config.mjs';
import {
  ProtocolError,
  SERVER_INFO_META_KEY,
} from '@modelcontextprotocol/server';
import {
  TASKS_EXTENSION_ID_V2,
  isCreateTaskResultV2,
} from '@modelcontextprotocol/ext-tasks/core/v2';
import { contentUris } from './names.mjs';

export const taskExtension = TASKS_EXTENSION_ID_V2;
let key;
function taskKey() {
  if (!key) {
    const path = join(directory, 'task-handle.key');
    try {
      writeFileSync(path, randomBytes(32), { flag: 'wx', mode: 0o600 });
    } catch (e) {
      if (e.code !== 'EEXIST') throw e;
    }
    key = readFileSync(path);
  }
  return key;
}
function fingerprint(source) {
  const { enabledTools, disabledTools, toolNames, ...endpoint } = source.entry;
  return createHash('sha256')
    .update(JSON.stringify([source.name, endpoint]))
    .digest('hex');
}
export function taskHandle(source, id) {
  const payload = JSON.stringify([fingerprint(source), id]);
  // The same task must have the same identifier in create, list and notifications.
  const iv = createHmac('sha256', taskKey())
      .update('task-nonce\0')
      .update(payload)
      .digest()
      .subarray(0, 12),
    cipher = createCipheriv('aes-256-gcm', taskKey(), iv);
  const bytes = Buffer.concat([cipher.update(payload), cipher.final()]);
  return Buffer.concat([iv, cipher.getAuthTag(), bytes]).toString('base64url');
}
export function taskOwner(sources, handle) {
  try {
    const data = Buffer.from(handle, 'base64url');
    const cipher = createDecipheriv(
      'aes-256-gcm',
      taskKey(),
      data.subarray(0, 12),
    );
    cipher.setAuthTag(data.subarray(12, 28));
    const [owner, id] = JSON.parse(
      Buffer.concat([cipher.update(data.subarray(28)), cipher.final()]),
    );
    const source = sources.find((s) => fingerprint(s) === owner);
    if (source) return { source, id };
  } catch {}
  throw new ProtocolError(-32602, 'Unknown task');
}
export function presentTask(source, result, publicId) {
  if (result.resultType === 'task' && !isCreateTaskResultV2(result))
    throw new ProtocolError(-32603, 'Invalid upstream task');
  const copy = { ...result };
  if (typeof copy.taskId === 'string')
    copy.taskId = publicId ?? taskHandle(source, copy.taskId);
  if (copy.result?.content)
    copy.result = {
      ...copy.result,
      content: copy.result.content.map((x) => contentUris(source.name, x)),
    };
  return copy;
}
export function stamped(result, identity) {
  return {
    ...result,
    _meta: { ...result._meta, [SERVER_INFO_META_KEY]: identity },
  };
}

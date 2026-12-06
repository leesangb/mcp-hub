import { createHash } from 'node:crypto';

function digest(value) {
  return createHash('sha256').update(value).digest('hex');
}

export function legacyAlias(server, name) {
  const label = (server + '__' + name)
    .replace(/[^a-zA-Z0-9_-]/g, '_')
    .slice(0, 49);
  return label + '_' + digest(JSON.stringify([server, name])).slice(0, 14);
}

export function alias(server, name) {
  const qualified = server + '__' + name;
  // A simple spelling has one unambiguous split. Reserve hash-shaped suffixes
  // so a new label can never shadow a cached name from the first release.
  if (
    /^[A-Za-z0-9-]+(?:_[A-Za-z0-9-]+)*$/.test(server) &&
    /^[A-Za-z0-9_-]+$/.test(name) &&
    qualified.length <= 64 &&
    !/_[a-f0-9]{14}$/.test(qualified)
  )
    return qualified;
  return legacyAlias(server, name);
}

// Keep the original path intact so template expansion and relative references still work.
export function resourceUri(source, original) {
  const scheme = original.startsWith('ui://') ? 'ui' : 'mcp-hub';
  return scheme + '://' + digest(source).slice(0, 24) + '/' + original;
}

export function decodeResource(sources, publicUri) {
  for (const source of sources) {
    const prefix =
      resourceUri(source.name, publicUri.startsWith('ui://') ? 'ui://' : '')
        .split('/')
        .slice(0, 3)
        .join('/') + '/';
    if (publicUri.startsWith(prefix))
      return { source, original: publicUri.slice(prefix.length) };
  }
}

export function presentTool(source, tool) {
  const meta = tool._meta ? { ...tool._meta } : undefined;
  if (meta?.ui?.resourceUri)
    meta.ui = {
      ...meta.ui,
      resourceUri: resourceUri(source, meta.ui.resourceUri),
    };
  if (meta?.['ui/resourceUri'])
    meta['ui/resourceUri'] = resourceUri(source, meta['ui/resourceUri']);
  return {
    ...tool,
    name: alias(source, tool.name),
    ...(meta && { _meta: meta }),
  };
}

export function contentUris(source, block) {
  if (block?.type === 'resource_link')
    return { ...block, uri: resourceUri(source, block.uri) };
  if (block?.type === 'resource')
    return {
      ...block,
      resource: {
        ...block.resource,
        uri: resourceUri(source, block.resource.uri),
      },
    };
  return block;
}

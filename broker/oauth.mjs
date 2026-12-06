import { createServer } from 'node:http';
import {
  createHash,
  randomBytes,
  generateKeyPairSync,
  createPrivateKey,
  createPublicKey,
} from 'node:crypto';
import { join } from 'node:path';
import { readFileSync, writeFileSync, mkdirSync } from 'node:fs';
import { execFile } from 'node:child_process';
import {
  DpopSession,
  ClientCredentialsProvider,
  PrivateKeyJwtProvider,
  CrossAppAccessProvider,
  discoverAndRequestJwtAuthGrant,
  requestJwtAuthorizationGrant,
} from '@modelcontextprotocol/client';
import { directory, writePrivate } from './config.mjs';

async function loadDpopSession(path) {
  let pem;
  try {
    pem = readFileSync(path);
  } catch (e) {
    if (e.code !== 'ENOENT') throw e;
    mkdirSync(join(directory, 'oauth'), { recursive: true, mode: 0o700 });
    const generated = generateKeyPairSync('ec', {
      namedCurve: 'prime256v1',
    }).privateKey.export({ format: 'pem', type: 'pkcs8' });
    try {
      writeFileSync(path, generated, { flag: 'wx', mode: 0o600 });
    } catch (err) {
      if (err.code !== 'EEXIST') throw err;
    }
    pem = readFileSync(path);
  }
  const key = createPrivateKey(pem),
    pub = createPublicKey(key);
  const { crv, kty, x, y } = pub.export({ format: 'jwk' }),
    publicJwk = { crv, kty, x, y };
  const algorithm = { name: 'ECDSA', namedCurve: 'P-256' };
  const privateKey = await crypto.subtle.importKey(
    'pkcs8',
    key.export({ format: 'der', type: 'pkcs8' }),
    algorithm,
    false,
    ['sign'],
  );
  const publicKey = await crypto.subtle.importKey(
    'jwk',
    publicJwk,
    algorithm,
    true,
    ['verify'],
  );
  const thumbprint = createHash('sha256')
    .update(JSON.stringify(publicJwk))
    .digest('base64url');
  return DpopSession.create({
    keyPair: { privateKey, publicKey, publicJwk, alg: 'ES256', thumbprint },
  });
}
export class OAuth {
  constructor(name, entry) {
    this.entry = entry;
    const identity = [name, entry.url, entry.clientId, entry.scopes];
    if (
      entry.redirectUri ||
      entry.clientMetadataUrl ||
      entry.expectedIssuer ||
      entry.clientSecretEnv ||
      entry.tokenEndpointAuthMethod
    )
      identity.push(
        entry.redirectUri,
        entry.clientMetadataUrl,
        entry.expectedIssuer,
        entry.clientSecretEnv,
        entry.tokenEndpointAuthMethod,
      );
    const key = createHash('sha256')
      .update(JSON.stringify(identity))
      .digest('hex');
    this.path = join(
      directory,
      'oauth',
      key + (entry.dpop ? '.dpop.json' : '.json'),
    );
    try {
      this.saved = JSON.parse(readFileSync(this.path, 'utf8'));
    } catch (e) {
      if (e.code !== 'ENOENT') throw e;
      this.saved = {};
    }
    this.nonce = randomBytes(32).toString('hex');
    if (entry.dpop) {
      this.dpop = () =>
        (this.proofSession ??= loadDpopSession(this.path + '.pem'));
    }
  }
  get redirectUrl() {
    return this.entry.redirectUri ?? 'http://127.0.0.1:33419/callback';
  }
  get clientMetadataUrl() {
    return this.entry.clientMetadataUrl;
  }
  discoveryState() {
    return this.discovery;
  }
  saveDiscoveryState(value) {
    this.discovery = value;
  }
  get clientMetadata() {
    return {
      client_name: 'MCP Hub',
      application_type: 'native',
      redirect_uris: [this.redirectUrl],
      grant_types: ['authorization_code', 'refresh_token'],
      response_types: ['code'],
      token_endpoint_auth_method:
        this.entry.tokenEndpointAuthMethod ??
        (this.entry.clientSecretEnv ? 'client_secret_basic' : 'none'),
      scope: this.entry.scopes?.join(' '),
    };
  }
  state() {
    return this.nonce;
  }
  clientInformation(ctx) {
    if (this.entry.clientId) {
      const secret =
        this.entry.clientSecretEnv && process.env[this.entry.clientSecretEnv];
      if (this.entry.clientSecretEnv && !secret)
        throw Error(
          'Missing environment variable ' + this.entry.clientSecretEnv,
        );
      return {
        client_id: this.entry.clientId,
        issuer: this.entry.expectedIssuer,
        ...(secret && {
          client_secret: secret,
          token_endpoint_auth_method:
            this.clientMetadata.token_endpoint_auth_method,
        }),
      };
    }
    return this.saved.client?.issuer &&
      (!ctx || ctx.issuer === this.saved.client.issuer)
      ? this.saved.client
      : undefined;
  }
  saveClientInformation(client, ctx) {
    this.saved.client = { ...client, issuer: ctx?.issuer ?? client.issuer };
    writePrivate(this.path, this.saved);
  }
  tokens(ctx) {
    return this.saved.tokens?.issuer &&
      (!ctx || ctx.issuer === this.saved.tokens.issuer)
      ? this.saved.tokens
      : undefined;
  }
  saveTokens(tokens, ctx) {
    this.saved.tokens = { ...tokens, issuer: ctx?.issuer ?? tokens.issuer };
    writePrivate(this.path, this.saved);
  }
  saveCodeVerifier(verifier) {
    this.verifier = verifier;
  }
  codeVerifier() {
    if (!this.verifier) throw Error('Sign in again');
    return this.verifier;
  }
  invalidateCredentials(scope) {
    if (scope === 'all' || scope === 'discovery') this.discovery = undefined;
    if (scope === 'all' || scope === 'tokens') delete this.saved.tokens;
    if (scope === 'all' || scope === 'client') delete this.saved.client;
    if (scope === 'all' || scope === 'verifier') delete this.verifier;
    writePrivate(this.path, this.saved);
  }

  async redirectToAuthorization(url) {
    if (!this.interactive) {
      this.challenge = url;
      throw Error('Sign in required');
    }
    if (
      url.protocol !== 'https:' &&
      !(
        url.protocol === 'http:' &&
        ['localhost', '127.0.0.1', '[::1]'].includes(url.hostname)
      )
    )
      throw Error('Invalid authorization URL');
    this.listener = createServer((req, res) => {
      const query = URL.parse(req.url, this.redirectUrl);
      if (
        req.method !== 'GET' ||
        query?.pathname !== new URL(this.redirectUrl).pathname ||
        query.searchParams.get('state') !== this.nonce
      ) {
        res.writeHead(400).end('Invalid callback');
        return;
      }
      const code = query.searchParams.get('code');
      res
        .writeHead(200, {
          'Content-Type': 'text/plain',
          'Cache-Control': 'no-store',
        })
        .end(code ? 'Return to MCP Hub.' : 'Authorization cancelled.');
      this.accept(query.searchParams);
    });
    await new Promise((resolve, reject) => {
      this.listener.once('error', reject);
      const callback = new URL(this.redirectUrl);
      this.listener.listen(Number(callback.port), callback.hostname, resolve);
    });
    this.callback = new Promise((resolve, reject) => {
      this.accept = resolve;
      this.fail = reject;
    });
    this.callback.catch(() => {});
    this.timer = setTimeout(
      () => this.fail(Error('Sign-in timed out')),
      180000,
    );
    execFile('/usr/bin/open', [url.href], (err) => {
      if (err) this.fail(Error('Could not open browser'));
    });
  }
  close() {
    this.interactive = false;
    clearTimeout(this.timer);
    if (this.listener?.listening) this.listener.close();
    this.listener?.closeAllConnections();
    this.fail?.(Error('Sign-in closed'));
  }
}

export function machineProvider(entry) {
  const secret = (key) => {
    const value = process.env[entry[key]];
    if (!value) throw Error('Missing environment variable ' + entry[key]);
    return value;
  };
  const options = {
    clientId: entry.clientId,
    expectedIssuer: entry.expectedIssuer,
    scope: entry.scopes?.join(' '),
  };
  if (entry.auth === 'workload') {
    const grant = 'urn:ietf:params:oauth:grant-type:jwt-bearer';
    let token, discovery, resource;
    return {
      clientMetadata: {
        redirect_uris: [],
        grant_types: [grant],
        token_endpoint_auth_method: 'none',
        scope: options.scope,
      },
      clientInformation: () => ({
        client_id: entry.clientId ?? '',
        issuer: entry.expectedIssuer,
      }),
      tokens: () => token,
      saveTokens: (t) => {
        token = t;
      },
      discoveryState: () => discovery,
      saveDiscoveryState: (d) => {
        discovery = d;
      },
      saveResourceUrl: (url) => {
        resource = url;
      },
      addClientAuthentication: (_headers, params) => {
        if (entry.clientId) params.set('client_id', entry.clientId);
      },
      prepareTokenRequest(scope) {
        const metadata = discovery?.authorizationServerMetadata;
        if (
          metadata?.issuer !== entry.expectedIssuer ||
          !resource ||
          !metadata.grant_types_supported?.includes(grant)
        )
          throw Error(
            'Workload grant unavailable for the configured issuer and resource',
          );
        const assertion = entry.assertionFile
          ? readFileSync(entry.assertionFile, 'utf8').trim()
          : secret('assertionEnv');
        if (!entry.clientId) {
          const typ = JSON.parse(
            Buffer.from(assertion.split('.')[0], 'base64url'),
          ).typ;
          if (
            typ !== 'oauth-wag+jwt' ||
            !metadata.authorization_grant_profiles_supported?.includes(
              'urn:ietf:params:oauth:grant-profile:wag',
            )
          )
            throw Error('Workload Authorization Grant profile required');
        }
        return new URLSearchParams({
          grant_type: grant,
          assertion,
          resource,
          ...(scope && { scope }),
        });
      },
    };
  }
  if (entry.auth === 'client_credentials') {
    if (entry.privateKeyEnv)
      return new PrivateKeyJwtProvider({
        ...options,
        privateKey: secret('privateKeyEnv'),
        algorithm: entry.algorithm ?? 'RS256',
      });
    return new ClientCredentialsProvider({
      ...options,
      clientSecret: secret('clientSecretEnv'),
    });
  }
  return new CrossAppAccessProvider({
    ...options,
    clientSecret: secret('clientSecretEnv'),
    assertion: async (ctx) => {
      const exchange = entry.idpTokenEndpoint
        ? requestJwtAuthorizationGrant
        : discoverAndRequestJwtAuthGrant;
      const result = await exchange({
        idpUrl: entry.idpUrl,
        tokenEndpoint: entry.idpTokenEndpoint,
        clientId: entry.idpClientId,
        clientSecret: entry.idpClientSecretEnv
          ? secret('idpClientSecretEnv')
          : undefined,
        idToken: secret('idTokenEnv'),
        audience: ctx.authorizationServerUrl,
        resource: ctx.resourceUrl,
        scope: ctx.scope,
        fetchFn: ctx.fetchFn,
      });
      return result.jwtAuthGrant;
    },
  });
}

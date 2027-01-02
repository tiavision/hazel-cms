// The smallest OpenID Connect provider that hazel accepts, for your own computer only: it signs in everybody who
// asks, as the same person, without a password. compose.yaml runs it. Never put it online.
import { createHash, generateKeyPairSync, randomUUID, sign } from 'node:crypto';
import { createServer } from 'node:http';

const ISSUER = 'http://localhost:8090';
const SITE = 'http://localhost:5173/';
const PERSON = { sub: 'you', name: 'You', email: 'you@example.com', email_verified: true };

const { privateKey, publicKey } = generateKeyPairSync('rsa', { modulusLength: 2048 });
const KEY = { ...publicKey.export({ format: 'jwk' }), kid: randomUUID(), alg: 'RS256', use: 'sig' };
const logins = new Map(); // the code handed out -> what the sign-in asked for

const encode = (value) => Buffer.from(JSON.stringify(value)).toString('base64url');

function idToken({ client, nonce }) {
  const now = Math.floor(Date.now() / 1000);
  const text = `${encode({ alg: 'RS256', typ: 'JWT', kid: KEY.kid })}.${encode({ ...PERSON, iss: ISSUER, aud: client, nonce, iat: now, exp: now + 3600 })}`;
  return `${text}.${sign('sha256', Buffer.from(text), privateKey).toString('base64url')}`;
}

async function answer(request) {
  const { pathname, searchParams: query } = new URL(request.url, ISSUER);
  switch (pathname) {
    case '/.well-known/openid-configuration':
      return {
        issuer: ISSUER,
        authorization_endpoint: `${ISSUER}/authorize`,
        token_endpoint: `${ISSUER}/token`,
        jwks_uri: `${ISSUER}/keys`,
        end_session_endpoint: `${ISSUER}/sign-out`,
        response_types_supported: ['code'],
        subject_types_supported: ['public'],
        id_token_signing_alg_values_supported: ['RS256'],
        code_challenge_methods_supported: ['S256'],
      };
    case '/keys':
      return { keys: [KEY] };
    case '/authorize': {
      // Only back to this site: anything else is not a sign-in that hazel started here.
      const back = query.get('redirect_uri') ?? '';
      if (!back.startsWith(SITE)) return null;
      const code = randomUUID();
      logins.set(code, { client: query.get('client_id'), nonce: query.get('nonce'), challenge: query.get('code_challenge') });
      return `${back}?${new URLSearchParams({ code, state: query.get('state') ?? '' })}`;
    }
    case '/token': {
      let body = '';
      for await (const chunk of request) body += chunk;
      const sent = new URLSearchParams(body);
      const login = logins.get(sent.get('code'));
      logins.delete(sent.get('code'));
      const challenge = createHash('sha256').update(sent.get('code_verifier') ?? '').digest('base64url');
      if (!login || login.challenge != challenge) return null;
      return { access_token: randomUUID(), token_type: 'Bearer', expires_in: 3600, id_token: idToken(login) };
    }
    case '/sign-out': {
      const back = query.get('post_logout_redirect_uri') ?? '';
      return back.startsWith(SITE) ? back : SITE;
    }
    default:
      return null;
  }
}

createServer(async (request, response) => {
  const result = await answer(request);
  if (typeof result == 'string') response.writeHead(302, { location: result }).end();
  else if (result) response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(result));
  else response.writeHead(400, { 'content-type': 'application/json' }).end('{"error":"invalid_request"}');
}).listen(8090);

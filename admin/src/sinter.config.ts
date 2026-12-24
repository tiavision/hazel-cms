import { configure, loginRedirect, onUnauthorized } from '@tiaforge-ui/sinter';
import { ADMIN, API, BASE } from './base';

const toLogin = loginRedirect({ to: `${ADMIN}/login`, returnUrl: { allow: [`${ADMIN}/`], param: 'next' } });

/** A host app's own sign-in (an embedding `Identity` names it in the 401), or null for the CMS's. */
async function hostLogin(response: Response): Promise<string | null> {
  const body: unknown = await response.clone().json().catch(() => null);
  const url = body && typeof body === 'object' && 'login_url' in body ? body.login_url : null;
  return typeof url === 'string' && url !== '' && !url.startsWith(`${BASE}/auth/`) ? url : null;
}

configure({
  // An event stream reconnects only while the session holds (a 401 goes to sign in).
  sessionProbe: `${API}/me`,
  request: [
    // A 401 anywhere but on the sign-in page itself goes to sign in, with the way back: to the host
    // app's page when it names one (with `next`), else to the admin's own.
    onUnauthorized(async (_request, response) => {
      if (location.pathname.startsWith(`${ADMIN}/login`)) return response;
      const host = await hostLogin(response);
      if (!host) return toLogin();
      const next = encodeURIComponent(location.pathname + location.search);
      location.assign(`${host}${host.includes('?') ? '&' : '?'}next=${next}`);
      return new Promise<Response>(() => {});
    }),
  ],
  onError: (error) => console.error(error.message),
});

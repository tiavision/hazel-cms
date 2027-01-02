# Sign-in, roles and API keys

The admin API answers only to a signed-in user (OIDC session cookie), an API key, or, when
embedded, the host's `Identity`. Anonymous requests get 401 with a `login_url`.

**OIDC login** (any OpenID Connect provider; tested against [Pocket ID](https://pocket-id.org)):

```toml
[cms]
public_url = "https://cms.example.com"          # required: the redirect URI is built from it

[cms.auth]
# First admins: "<issuer>|<subject>", or an email the provider marks as verified.
bootstrap_admins = ["https://id.example.com|9332ee67-fd8d-435d-880b-9aa03e08d807"]
# Optional: take the role from a claim on every login.
role_from_claim = { claim = "groups", map = { cms-admins = "admin", writers = "author" } }

[[cms.auth.providers]]
id = "pocketid"
name = "Pocket ID"
issuer = "https://id.example.com"
client_id = "…"
client_secret_env = "POCKET_ID_CLIENT_SECRET"   # or client_secret = "…"
scopes = ["openid", "email", "profile", "groups"]
```

In Pocket ID, add an OIDC client with the callback URL `{public_url}{base_path}/auth/callback`
and the logout callback URL `{public_url}{base_path}/admin/`, and keep PKCE on. Pocket ID marks
emails as unverified unless the user verified them, so prefer `issuer|subject` (the user's id
in Pocket ID) for `bootstrap_admins`.

<a id="on-your-own-computer"></a>
**On your own computer** no provider is needed:

```toml
[cms]
public_url = "http://localhost:8080"

[cms.auth]
local_sign_in = true
```

The sign-in page then has a button "This computer", which signs in whoever presses it as an admin, without a password. So it
is never for a server, and hazel-cms keeps it at home as far as it can:

- It does not start with this setting unless `public_url` is at `localhost`, `127.0.0.1` or `[::1]`.
- The button, and the sessions it starts, work only for requests sent to such an address (`Host`, `X-Forwarded-Host`,
  `Forwarded`), and not for connections from public addresses. Another website cannot press it for you.
- Without the setting, those sessions are worth nothing. Its "Local admin" stays in the list of users until you delete it.

It cannot notice a proxy or tunnel that hides the address people use, nor someone in your own network who pretends to ask for
`localhost`: keep `listen` at `127.0.0.1`, and in Docker publish the port as `127.0.0.1:8080:8080`.

| Route | |
|---|---|
| `GET /auth/providers` | The configured providers with their login URLs, and the sign-in for your own computer when it is on (`this-computer`). |
| `GET /auth/login?provider=<id>&return_to=/path` | Starts a login (authorization code with PKCE and a nonce). |
| `GET /auth/callback` | Verifies the ID token, signs the user in with an `HttpOnly` `SameSite=Lax` cookie. A person who cancels at the provider, or whose sign-in fails, comes back to the admin's sign-in page, which says so; a client that does not ask for HTML gets the error as JSON. |
| `POST /auth/logout` | Ends the session; returns `{ "redirect": "<provider end-session URL>" \| null }`. |

Sessions are stored in SQLite (idle timeout `session_idle_minutes`, default 12 hours; absolute
limit `session_max_hours`, default 7 days). Requests that change state with a session cookie
must send `X-CMS-Request: 1`, which a cross-site form cannot.

**Roles.** A new user has no role (403 `no_access`) until an admin gives one, a bootstrap rule
or `role_from_claim` applies. A role from the claim is checked at every sign-in and goes away when
the claim no longer gives one; a role an admin gave stays.

| Role | May |
|---|---|
| `admin` | Everything, including users, API keys and the audit log. |
| `editor` | Create, edit, publish and delete any entry, edit singletons. Optionally limited to some collections. |
| `author` | Create entries, edit their own, delete their own unpublished ones. No publishing, no singletons. Cannot change an entry while it is scheduled to be published, nor what other people's language versions share with theirs (shared fields, type, place in the tree). |
| `viewer` | Read what an author may read, drafts included, and [comment](editing.md#comments) on it, but change nothing: no uploads, no restoring, no preview links. |

A role can be limited to some collections (`collections` on the user, or on a host's principal). Such a
person sees nothing of the others, and only the [files](media.md) theirs use.

In [personal collections and shared spaces](spaces.md#personal-collections-and-shared-spaces) these roles are only the
way in: any role will do, and what someone may do there depends on the space.

**API keys** (`Authorization: Bearer hazel_…`, only a hash is stored) carry scopes:
`read:public`, `read:drafts`, `write:*` or `write:<collection>` (writes include publishing),
`draft:*` or `draft:<collection>`, `comment:*` or `comment:<collection>`, `write:media`, `draft:media`, and `manage:models` to create and change [content types](content-models.md#content-types-in-the-admin-api).
Keys never manage users, keys or the audit log. Create them in the admin under Admin, API keys, with the CLI, `Cms::create_api_key`,
or `POST /admin/api/api-keys`. Set `public_api_key_required = true` to make the public API need
a key with `read:public`.

A key with `draft:<collection>` is for an AI agent or a script whose work a person looks over. It reads the
collection with its drafts, creates entries and saves drafts, and that is all: it cannot publish, schedule, delete, use the trash
or import. With `draft:*` or `draft:media` it also uploads files, but does not change or delete any. Nor can it change what readers see in other ways: a draft that is scheduled to be published, and
the place of a page that is published, are refused (403 `scheduled`, `published`). With several scopes, a key may do
what any of them allows, so do not give it `write:` for the same collection.

A key with `comment:<collection>` is for an agent that reviews. It reads the collection with its drafts and [comments](editing.md#comments) on it, and changes
no content. Keys with `draft:` or `write:` comment, too.

**A key for one person.** A key belongs to nobody, and so it is in no [space](spaces.md#personal-collections-and-shared-spaces). One made with
`--user` acts for a person who has signed in before, such as for their AI agent:

```sh
hazel-cms api-key create --name agent --scope 'draft:*' --user ann@example.com
```

It reaches that person's personal space and the shared spaces they are in. It may do what its scopes and the person's role, in
the CMS and in the space, both allow, and loses at once what they lose. What it writes is theirs, and histories show both names:
"Ann (agent)". It does not manage spaces or their members, and does not edit live. It is made on the server only (or with
`Cms::create_personal_api_key`), not through the admin API, since an admin has no access to other people's spaces.
The key works until it is revoked or the person has no role any more: when someone leaves your company, taking away their login is not enough.

| Admin route | |
|---|---|
| `GET /admin/api/me` | Who is asking, with role, collections and scopes. |
| `GET /admin/api/users`, `PATCH, DELETE /admin/api/users/{id}` | Users; PATCH sets `role` and `collections`. The last admin cannot be removed. |
| `GET, POST /admin/api/api-keys`, `DELETE …/{id}` | API keys; POST returns the key once. |
| `GET /admin/api/audit?limit=&before=` | Logins, writes, publishes, role and key changes. |

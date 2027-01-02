// Runs the official MCP client (TypeScript SDK) against a hazel-cms server with MCP enabled.
//   node scripts/mcp-client/check.mjs http://127.0.0.1:8765 <api key>
// The server needs a published page at `guides` (contract-tests.sh seeds one).
import { Client } from '@modelcontextprotocol/sdk/client/index.js';
import { StreamableHTTPClientTransport } from '@modelcontextprotocol/sdk/client/streamableHttp.js';

const [base, key] = process.argv.slice(2);
const fail = (msg) => {
  console.error(`MCP client check failed: ${msg}`);
  process.exit(1);
};
const transport = new StreamableHTTPClientTransport(new URL(`${base}/mcp`), {
  requestInit: { headers: key ? { authorization: `Bearer ${key}` } : {} },
});
const client = new Client({ name: 'hazel-cms-check', version: '1.0.0' });
await client.connect(transport);
console.error(`connected: ${JSON.stringify(client.getServerVersion())}, protocol ${transport.protocolVersion}`);

const { tools } = await client.listTools();
const names = tools.map((t) => t.name);
for (const t of ['search', 'get_page', 'tree', 'list_children', 'backlinks', 'list_models', 'describe_model']) {
  if (!names.includes(t)) fail(`tools/list lacks ${t}: ${names}`);
}
const writing = tools.filter((t) => !t.annotations?.readOnlyHint).map((t) => t.name);
const expected = 'add_review,reply_comment,resolve_comment,create_page,update_page,upload_file';
if (writing.join() != expected) fail(`the tools that write should be ${expected}: ${writing}`);

const text = (r) => r.content.map((c) => c.text).join('\n');
const page = await client.callTool({ name: 'get_page', arguments: { path: 'guides' } });
if (page.isError || !text(page).startsWith('# Guides')) fail(`get_page: ${text(page)}`);
const tree = await client.callTool({ name: 'tree', arguments: { drafts: true } });
if (tree.isError || !text(tree).includes('guides')) fail(`tree: ${text(tree)}`);
const found = await client.callTool({ name: 'search', arguments: { query: 'guides' } });
if (found.isError || !text(found).includes('Guides')) fail(`search: ${text(found)}`);
const bad = await client.callTool({ name: 'get_page', arguments: { path: 'no/such/page' } });
if (!bad.isError) fail('a missing page should be a tool error');

// Writing: a draft that readers do not see.
const pages = { collection: 'pages' };
const made = await client.callTool({
  name: 'create_page',
  arguments: { ...pages, parent: 'guides', data: { title: 'By an agent', body: 'First draft.' } },
});
if (made.isError || made.structuredContent.path != 'guides/by-an-agent') fail(`create_page: ${text(made)}`);
const { id, rev } = made.structuredContent;
const edits = [{ old_text: 'First', new_text: 'Second' }];
const saved = await client.callTool({ name: 'update_page', arguments: { ...pages, id, rev, edits } });
if (saved.isError || saved.structuredContent.rev != rev + 1) fail(`update_page: ${text(saved)}`);
const stale = await client.callTool({ name: 'update_page', arguments: { ...pages, id, rev, edits } });
if (!stale.isError || !text(stale).startsWith('conflict')) fail(`a stale update_page: ${text(stale)}`);
const draft = await client.callTool({ name: 'get_page', arguments: { ...pages, id, drafts: true } });
if (!text(draft).includes('Second draft.')) fail(`get_page of the draft: ${text(draft)}`);
const unseen = await client.callTool({ name: 'get_page', arguments: { ...pages, id } });
if (!unseen.isError) fail('a draft should not be readable as published content');

// A review of it.
const to = { ...pages, id };
const review = await client.callTool({ name: 'add_review', arguments: { ...to, comments: [{ body: 'Third?', quote: 'Second' }] } });
if (review.isError) fail(`add_review: ${text(review)}`);
const thread = review.structuredContent.items[0].id;
const lost = await client.callTool({ name: 'add_review', arguments: { ...to, comments: [{ body: 'x' }, { body: 'y', quote: 'Tenth' }] } });
if (!lost.isError || !text(lost).includes('comment 2')) fail(`a review with a wrong quote: ${text(lost)}`);
const answered = await client.callTool({ name: 'reply_comment', arguments: { ...to, thread, body: 'No.' } });
if (answered.isError) fail(`reply_comment: ${text(answered)}`);
const listed = await client.callTool({ name: 'list_comments', arguments: to });
if (listed.structuredContent?.open != 1 || !text(listed).includes('> Second')) fail(`list_comments: ${text(listed)}`);
const resolved = await client.callTool({ name: 'resolve_comment', arguments: { ...to, thread } });
if (resolved.isError) fail(`resolve_comment: ${text(resolved)}`);

// A file, sent to the address the tool answers with. The server may have no public address of its own.
const upload = await client.callTool({ name: 'upload_file', arguments: { filename: 'dot.gif', alt: 'A dot' } });
if (upload.isError) fail(`upload_file: ${text(upload)}`);
const gif = Buffer.from('R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7', 'base64');
const sent = await fetch(new URL(upload.structuredContent.upload_url, base), { method: 'PUT', body: gif });
const file = await sent.json();
if (sent.status != 201 || !file.markdown?.startsWith('![A dot](')) fail(`the upload: ${sent.status} ${JSON.stringify(file)}`);

const { resources } = await client.listResources();
if (!resources.some((r) => r.uri === 'hazel-cms://pages/guides')) fail(`resources: ${JSON.stringify(resources)}`);
const read = await client.readResource({ uri: 'hazel-cms://pages/guides' });
if (!read.contents[0].text.includes('# Guides')) fail(`resources/read: ${JSON.stringify(read)}`);

await client.close();
console.error('MCP client check passed');

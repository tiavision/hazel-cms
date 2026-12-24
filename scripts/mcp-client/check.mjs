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
if (!tools.every((t) => t.annotations?.readOnlyHint)) fail('every tool should be read-only');

const text = (r) => r.content.map((c) => c.text).join('\n');
const page = await client.callTool({ name: 'get_page', arguments: { path: 'guides' } });
if (page.isError || !text(page).startsWith('# Guides')) fail(`get_page: ${text(page)}`);
const tree = await client.callTool({ name: 'tree', arguments: { drafts: true } });
if (tree.isError || !text(tree).includes('guides')) fail(`tree: ${text(tree)}`);
const found = await client.callTool({ name: 'search', arguments: { query: 'guides' } });
if (found.isError || !text(found).includes('Guides')) fail(`search: ${text(found)}`);
const bad = await client.callTool({ name: 'get_page', arguments: { path: 'no/such/page' } });
if (!bad.isError) fail('a missing page should be a tool error');

const { resources } = await client.listResources();
if (!resources.some((r) => r.uri === 'hazel-cms://pages/guides')) fail(`resources: ${JSON.stringify(resources)}`);
const read = await client.readResource({ uri: 'hazel-cms://pages/guides' });
if (!read.contents[0].text.includes('# Guides')) fail(`resources/read: ${JSON.stringify(read)}`);

await client.close();
console.error('MCP client check passed');

// Stands in for `agent-desktop mcp`: speaks the same protocol, touches nothing.
import { createInterface } from 'node:readline';

const text = (value) => ({ content: [{ type: 'text', text: JSON.stringify(value) }] });
const reply = (id, result) => process.stdout.write(`${JSON.stringify({ jsonrpc: '2.0', id, result })}\n`);
const tools = ['desktop_find', 'desktop_click', 'desktop_batch', 'desktop_session_start', 'desktop_sandbox_exec', 'desktop_skills_get'];
let staleLeft = 1;

createInterface({ input: process.stdin }).on('line', (line) => {
  const { id, method, params } = JSON.parse(line);
  if (id === undefined) return;
  if (method === 'initialize') return reply(id, { capabilities: {} });
  if (method === 'tools/list') return reply(id, { tools: tools.map((name) => ({ name, inputSchema: { type: 'object' } })) });
  const { name, arguments: args = {} } = params;
  if (args.hang) return;
  if (args.crash) process.exit(3);
  if (args.stale && staleLeft-- > 0) {
    return reply(id, { ...text({ ok: false, error: { code: 'STALE_REF', disposition: { delivery: 'not_delivered', retry: 'safe' } } }), isError: true });
  }
  reply(id, text({ ok: true, data: { name, args, argv: process.argv.slice(2), pid: process.pid } }));
});

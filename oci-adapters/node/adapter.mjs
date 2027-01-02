// Standard-library ctr-oci-function-contract v1 adapter; one invocation at a time.
import http from 'node:http';
import { constants } from 'node:os';
import { spawn } from 'node:child_process';
// PID 1 must handle signals even while the Function blocks its JS thread.
if ((process.pid === 1 || process.env.FALCONE_ADAPTER_SUPERVISE === '1') && !process.env.FALCONE_ADAPTER_CHILD) {
  const child = spawn(process.execPath, process.argv.slice(1), {stdio: 'inherit', env: {...process.env, FALCONE_ADAPTER_CHILD: '1'}});
  let stopping = false;
  process.on('SIGTERM', () => { stopping = true; child.kill('SIGTERM'); setTimeout(() => child.kill('SIGKILL'), 5000).unref(); });
  child.on('exit', (code, signal) => process.exit(code ?? (stopping ? 0 : 128 + (constants.signals[signal] ?? 1))));
  await new Promise(() => {});
}
import { AsyncLocalStorage } from 'node:async_hooks';
import { pathToFileURL } from 'node:url';
const port = process.env.PORT ?? '';
if (!/^[0-9]+$/.test(port) || +port < 1 || +port > 65535) throw Error('PORT required: decimal 1..65535');
const invocation = new AsyncLocalStorage();
function stringifyLog(v) { try { return JSON.stringify(v) ?? String(v); } catch { return String(v); } }
function appendLog(text) {
  const state = invocation.getStore();
  if (!state?.active || state.truncated) return;
  const bytes = Buffer.from(text);
  if (state.bytes + bytes.length >= 256000) {
    state.chunks.push(bytes.subarray(0, 256000 - state.bytes));
    const retained = Buffer.concat(state.chunks).subarray(0, 255989);
    state.chunks = [Buffer.from(new TextDecoder().decode(retained, {stream: true}) + '[TRUNCATED]')];
    state.truncated = true;
  } else state.chunks.push(bytes);
  state.bytes += bytes.length;
}
const write = (...values) => appendLog(values.map(v => typeof v === 'string' ? v : stringifyLog(v)).join(' ') + '\n');
for (const name of ['log', 'info', 'debug', 'warn', 'error', 'dir']) console[name] = write;
const startupStderr = process.stderr.write.bind(process.stderr);
for (const stream of [process.stdout, process.stderr]) {
  stream.write = (chunk, encoding, callback) => {
    appendLog(typeof chunk === 'string' ? Buffer.from(chunk, typeof encoding === 'string' ? encoding : 'utf8') : chunk);
    const done = typeof encoding === 'function' ? encoding : callback;
    if (done) queueMicrotask(done);
    return true;
  };
}
const length = v => Buffer.byteLength(JSON.stringify(v));
function valid(r) {
  const keys = (o, expected) => o && typeof o === 'object' && !Array.isArray(o) && Object.keys(o).sort().join() === expected;
  if (!keys(r, 'context,params') || !keys(r.context, 'deadline,handle,invocationId')) return false;
  const c = r.context;
  if (!Object.values(c).every(v => typeof v === 'string') || ![...c.handle].length || [...c.handle].length > 4096 || ![...c.invocationId].length || [...c.invocationId].length > 256) return false;
  const d = c.deadline;
  if (!/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d{1,9})?Z$/.test(d)) return false;
  const [year, month, day, hour, minute, second] = d.slice(0,19).split(/[-T:]/).map(Number);
  const leap = year % 4 === 0 && (year % 100 !== 0 || year % 400 === 0);
  const days = [31, leap ? 29 : 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
  return year >= 1 && month >= 1 && month <= 12 && day >= 1 && day <= days[month-1]
    && hour <= 23 && minute <= 59 && second <= 60;
}
function errorMessage(e) {
  try { return e && typeof e === 'object' && 'message' in e ? `${e.name ?? 'Error'}: ${e.message}` : String(e); }
  catch { return 'Error'; }
}
function asynchronousError(error) {
  const state = invocation.getStore();
  if (state?.active) state.fail(error);
  // Errors from completed invocations are discarded, just like their logs.
}
process.on('uncaughtException', asynchronousError);
process.on('unhandledRejection', asynchronousError);
let serial = Promise.resolve(), module;
async function invoke(raw) {
  let r;
  try { r = JSON.parse(new TextDecoder('utf-8', {fatal:true}).decode(raw)); if (!valid(r)) return [400, null]; if (length(r.params) > 6000000) return [413, null]; }
  catch { return [400, null]; }
  const state = {chunks: [], bytes: 0, truncated: false, active: true};
  return invocation.run(state, async () => {
  let status = 'success', result;
  const failure = new Promise((_, reject) => { state.fail = reject; });
  try {
    result = await Promise.race([failure, (async () => {
    const source = module ??= await import(pathToFileURL(process.argv[2]).href);
    const name = process.argv[3] ?? 'main';
    const entry = source[name] ?? (name === 'main' ? source.default : undefined);
    const p = r.params;
    result = await entry(p && typeof p === 'object' && !Array.isArray(p) ? Object.fromEntries(Object.entries(p).filter(([k]) => !k.startsWith('__ow_'))) : p);
    // Let unhandled rejections from a synchronous entry surface before replying.
    await new Promise(resolve => setImmediate(resolve));
    return result;
    })()]);
    if (JSON.stringify(result) === undefined || length(result) > 6000000) throw Error('invalid result');
  } catch (e) {
    status = 'error'; result = 'handler failed';
    const diagnostic = [...errorMessage(e)].slice(0, 2000).join('') + '\n';
    const logs = Buffer.concat(state.chunks).toString('utf8');
    const output = state.truncated ? logs.slice(0, -11) : logs;
    const separator = output && !output.endsWith('\n') ? '\n' : '';
    const truncated = state.truncated || Buffer.byteLength(output + separator + diagnostic) > 256000;
    const suffix = truncated ? '[TRUNCATED]' : '';
    const budget = truncated ? 256000 - Buffer.byteLength(diagnostic + suffix) - (output ? 1 : 0) : Buffer.byteLength(output);
    const retained = new TextDecoder().decode(Buffer.from(output).subarray(0, budget), {stream: true});
    state.chunks = [Buffer.from(retained + (retained && !retained.endsWith('\n') ? '\n' : '') + diagnostic + suffix)];
  } finally { state.active = false; }
  return [200, {status, result, logs: Buffer.concat(state.chunks).toString('utf8')}];
  });
}
const server = http.createServer((req, res) => {
  const reply = (code, body) => { const raw = Buffer.from(JSON.stringify(body)); res.writeHead(code, {'Content-Type':'application/json', 'Content-Length': raw.length, 'Connection':'close'}); res.end(raw); };
  if (req.method === 'GET' && req.url === '/healthz') return reply(200, {});
  if (req.method !== 'POST' || req.url !== '/invoke') return reply(404, null);
  if (req.headers['transfer-encoding'] || !/^\d+$/.test(req.headers['content-length'] ?? '') || !/^application\/json(?:\s*;.*)?$/i.test(req.headers['content-type'] ?? '')) return reply(400, null);
  if (+req.headers['content-length'] > 8000000) return reply(413, null);
  const chunks = []; let size = 0;
  req.setTimeout(2000, () => req.destroy());
  req.on('error', () => {});
  req.on('data', chunk => { size += chunk.length; if (size > 8000000) req.destroy(); else chunks.push(chunk); });
  req.on('end', () => {
    req.setTimeout(0);
    if (!req.complete || size !== +req.headers['content-length']) return reply(400, null);
    serial = serial.then(async () => { const [code, body] = await invoke(Buffer.concat(chunks)); reply(code, body); }).catch(() => { if (!res.headersSent) reply(400, null); });
  });
});
// The PID 1 supervisor forwards SIGTERM to this ordinary child process.
server.on('error', error => {
  startupStderr(`adapter listen failed: ${error.message}\n`, () => process.exit(1));
});
server.listen(+port, '127.0.0.1');

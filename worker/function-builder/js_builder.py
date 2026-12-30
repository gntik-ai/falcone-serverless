"""JavaScript and TypeScript source builds for the beta function builder (issue #524).

Beta, non-production. Nothing here type-checks, resolves a package or runs user code on the
host: user source is only parsed by the pinned esbuild and later initialized by the pinned
componentize-js engine, both without network, with the same confinement as the Python build.
"""
import json
import os
from pathlib import Path
import re
import shutil
import sys
import tempfile

ROOT = Path(__file__).resolve().parent
TOOLS = ROOT / 'js'
LANGUAGES = {'javascript': 'source.js', 'typescript': 'source.ts'}
NAME = re.compile(r'[A-Za-z_$][A-Za-z0-9_$]*')
COMMON = ['--format=esm', '--target=esnext', '--log-level=error', '--color=false', '--log-limit=1',
          '--legal-comments=none',
          # Imports are kept exactly as written, so an unresolvable import is reported, never dropped.
          '--tsconfig-raw={"compilerOptions":{"verbatimModuleSyntax":true}}']

# The existing adapter wrapper is the single source. Each rewrite is anchored and must match
# exactly once, so a change to wrapper.mjs that moves an anchor fails the build, never a silent copy.
CONSOLE = '''const __falcone_cut = (text, limit) => {
  const bytes = new TextEncoder().encode(text);
  if (bytes.length <= limit) return text;
  let end = limit;
  while (end > 0 && (bytes[end] & 0xC0) === 0x80) end -= 1;
  return new TextDecoder().decode(bytes.slice(0, end));
};
const __falcone_console = (() => {
  const encoder = new TextEncoder();
  // Closed until the first invocation: output while the module initializes (at build time) is
  // discarded, because the host interface cannot be called there.
  let live = false, lines = 0, size = 0, omitted = false;
  const text = value => {
    if (typeof value === 'string') return value;
    try {
      const encoded = JSON.stringify(value);
      if (encoded !== undefined) return encoded;
    } catch {}
    return String(value);
  };
  const write = level => (...values) => {
    if (!live || omitted) return;
    let message = values.map(text).join(' ');
    // At most 200 lines and 16 KiB per invocation, like the Python wrapper.
    if (lines < 200 && size + encoder.encode(message).length <= 16384) {
      lines += 1;
      size += encoder.encode(message).length;
      log(level, message, []);
      return;
    }
    omitted = true;
    if (lines < 200) {
      message = __falcone_cut(message, 16384 - size);
      if (message) log(level, message, []);
    }
    log('info', 'Further log output omitted', []);
  };
  return Object.freeze({
    log: write('info'), info: write('info'), debug: write('debug'), warn: write('warn'), error: write('error'),
    reset() { live = true; lines = 0; size = 0; omitted = false; }
  });
})();
// Time is read from the worker on each use and only during a call. While the component is built
// and initialised in advance every reading is zero, so no time is kept in it.
let __falcone_time_live = false;
const __falcone_millis = kind => __falcone_time_live ? Number(__falcone_clock(kind)) : 0;
(() => {
  const NativeDate = Date;
  const utc = () => __falcone_millis('utc');
  const steady = () => __falcone_millis('steady');
  // The engine's own Date does not reach the worker's clock: the forms that read the current
  // time are given it, and every other form is the engine's.
  const FalconeDate = new Proxy(NativeDate, {
    construct: (target, args, newTarget) => Reflect.construct(target, args.length ? args : [utc()], newTarget),
    apply: () => new NativeDate(utc()).toString()
  });
  const hidden = value => ({ value, writable: true, configurable: true, enumerable: false });
  Object.defineProperty(NativeDate, 'now', hidden(utc));
  Object.defineProperty(NativeDate.prototype, 'constructor', hidden(FalconeDate));
  Object.defineProperty(globalThis, 'Date', hidden(FalconeDate));
  if (typeof globalThis.performance !== 'object') Object.defineProperty(globalThis, 'performance', hidden({}));
  Object.defineProperty(globalThis.performance, 'now', hidden(steady));
  Object.defineProperty(globalThis.performance, 'timeOrigin', { get: () => utc() - steady(), configurable: true });
})();
const __falcone_reset_logs = () => { __falcone_time_live = true; __falcone_console.reset(); };
// The user module's console is the global one, replaced by an immutable log-only object.
Object.defineProperty(globalThis, 'console', {
  value: Object.freeze({
    log: __falcone_console.log, info: __falcone_console.info, debug: __falcone_console.debug,
    warn: __falcone_console.warn, error: __falcone_console.error
  }),
  writable: false, configurable: false, enumerable: false
});
const __falcone_describe = error => {
  let text;
  try {
    text = (error instanceof Error || (error && typeof error === 'object' && 'message' in error))
      ? String(error.name || 'Error') + ': ' + String(error.message) : String(error);
  } catch {
    text = 'Error';
  }
  return __falcone_cut(text, 2048);
};
'''
# The console module is imported first, so it is installed before any user code is evaluated.
ENTRY = '''import { __falcone_reset_logs, __falcone_describe } from "./falcone-console.mjs";
import * as __falcone_user from "./user.mjs";
const __falcone_entry = __falcone_user[%s];
'''
CALL = '''if (typeof __falcone_entry !== 'function') throw new TypeError('entry point is not a function');
      const value = await __falcone_entry(params);'''
PARAMS = '''const params = input !== null && typeof input === 'object' && !Array.isArray(input)
        ? Object.fromEntries(Object.entries(input).filter(([key]) => !key.startsWith('__ow_'))) : input;
      '''


CLOCK_IMPORT = "import { now as __falcone_clock } from 'falcone:host/clock@0.2.0';\n"
HTTP_IMPORT = "import { request as __falcone_request } from 'falcone:host/http@0.2.0';\n"
HTTP_MEMBER = """  http(method, url, {headers = [], body = new Uint8Array()} = {}) {
    try {
      const pairs = Array.isArray(headers) ? headers : Object.entries(headers);
      const response = __falcone_request(url, method, pairs.map(([name, value]) => ({name, value})),
        typeof body === 'string' ? new TextEncoder().encode(body) : body);
      return {status: response.status, headers: response.headers.map(h => [h.name, h.value]), body: response.body};
    } catch (error) {
      const tag = error?.payload?.tag ?? error?.tag;
      throw new Error(({denied: 'HTTP_DENIED', timeout: 'HTTP_TIMEOUT', 'limit-exceeded': 'HTTP_LIMIT'})[tag] ?? 'HTTP_FAILED');
    }
  }"""
SECRET_IMPORT = "import { get as __falcone_get } from 'falcone:host/secrets@0.2.0';\n"
# One host read per name and invocation: every invocation runs in a fresh instance.
SECRET_MEMBER = """  secret: (values => name => {
    if (!values.has(name)) {
      try {
        values.set(name, __falcone_get(name));
      } catch (error) {
        const tag = error?.payload?.tag ?? error?.tag;
        throw new Error(tag === 'denied' ? 'SECRET_DENIED' : 'SECRET_FAILED');
      }
    }
    return values.get(name);
  })(new Map())"""


def falcone_helper(use_http, use_secret):
    """The imports and the immutable global `falcone` with the helpers the source uses."""
    used = [(HTTP_IMPORT, HTTP_MEMBER)] * use_http + [(SECRET_IMPORT, SECRET_MEMBER)] * use_secret
    if not used:
        return ''
    return (''.join(line for line, _ in used) + "Object.defineProperty(globalThis, 'falcone', {value: Object.freeze({\n"
            + ',\n'.join(member for _, member in used) + "\n}), writable: false, configurable: false});\n")


HTTP_HELPER = falcone_helper(True, False)


def once(pattern, replacement, text, flags=0):
    text, count = re.subn(pattern, lambda _: replacement, text, flags=flags)
    if count != 1:
        raise RuntimeError('wrapper anchor changed')
    return text


LOG_IMPORT = r"import \{ log \} from 'falcone:host/logging@[0-9.]+';\n"


def settings_script(environment):
    """`process` with the plain settings in `process.env` and nothing else of Node's object.

    A JavaScript or TypeScript build without settings passes {} and gets an empty `process.env`, so
    an unset name is `undefined`, never a ReferenceError. Java passes None and gets no `process`.
    The values are data: JSON inside a JSON string literal, ASCII only, read by JSON.parse.
    """
    if environment is None:
        return ''
    literal = json.dumps(json.dumps(environment, sort_keys=True))
    return ('Object.defineProperty(globalThis, \'process\', {\n'
            '  value: Object.freeze({ env: Object.freeze(JSON.parse(%s)) }),\n'
            '  writable: false, configurable: false, enumerable: false\n'
            '});\n') % literal


def console_module(template, environment=None):
    """The log-only console, a module of its own with the adapter wrapper's logging import.

    It is evaluated before the user module, so plain settings are installed here too.
    """
    found = re.findall(LOG_IMPORT, template)
    if len(found) != 1:
        raise RuntimeError('wrapper anchor changed')
    return found[0] + CLOCK_IMPORT + CONSOLE + settings_script(environment) + 'export { __falcone_reset_logs, __falcone_describe };\n'


def derive_wrapper(template, entry_export):
    """Builder profile of the adapter wrapper: raw params in, name and message out, full console."""
    text = once(LOG_IMPORT, '', template)
    text = once(r"import \{ invocationKey.*\n", '', text)
    text = once(r"import \{ openObject.*\n", '', text)
    text = once(r"const storage = .*\n", '', text)
    text = once(r"const console = Object\.freeze\(\{.*?\n\}\);\n", '', text, re.S)
    text = once(r"export const handler = \{", ENTRY % json.dumps(entry_export) + '\nexport const handler = {', text)
    text = once(r"async handle\(bytes\) \{\n", 'async handle(bytes) {\n    __falcone_reset_logs();\n', text)
    text = once(r"      // Tenant/workspace are supplied.*?const value = await main\(input\.params, context\);",
                '      ' + PARAMS + CALL, text, re.S)
    text = once(r"\} catch \{\n      // A throw, rejected Promise.*?legacy handler failed' \};",
                "} catch (error) {\n      // Builder profile: name and message of the user's exception, at most 2 KiB.\n"
                "      throw { tag: 'failed', val: __falcone_describe(error) };", text, re.S)
    return text


def check_encoding(host, language, source):
    try:
        source.decode('utf-8')
    except UnicodeDecodeError as error:
        label = 'TypeScript' if language == 'typescript' else 'JavaScript'
        raise host.Rejected('SYNTAX_ERROR', 'Invalid ' + label + ' syntax',
                            source.count(b'\n', 0, error.start) + 1) from None


def node_command():
    """Node.js, alone among the tools, is given the directory of the library the base lacks."""
    return ['/usr/bin/env', 'LD_LIBRARY_PATH=' + str(TOOLS / 'lib'), str(TOOLS / 'node/bin/node')]


def analyze(host, language, source, entrypoint, work, deadline):
    """Parse, strip types and statically check one user module; return the export to call."""
    Rejected = host.Rejected
    suffix = LANGUAGES[language]
    label = 'TypeScript' if language == 'typescript' else 'JavaScript'
    check_encoding(host, language, source)
    esbuild = str(TOOLS / 'esbuild')

    def syntax(diagnostic):
        found = re.search(r'(?m)^\s*source\.(?:js|ts):(\d+):\d+:', diagnostic)
        raise Rejected('SYNTAX_ERROR', 'Invalid ' + label + ' syntax', int(found[1]) if found else 1)

    (work / suffix).write_bytes(source)
    # 1. Parse; for TypeScript this removes types only (no type checking).
    host.run([esbuild, suffix, '--outfile=user.mjs'] + COMMON, deadline, work, diagnose=syntax)
    # 2. Syntax-tree checks of the user module: unsupported APIs, imports, exports.
    found = json.loads(host.run(node_command() + [str(ROOT / 'check_source.mjs'),
                                 str(TOOLS / 'js-tools/node_modules/acorn/dist/acorn.mjs'), 'user.mjs', entrypoint],
                                deadline, work, capture=True))
    if 'denied' in found:
        name = 'new Function' if found['denied'] == 'Function' else found['denied']
        raise Rejected('WASM-UNSUPPORTED-API', name + ' is not supported in a Function')
    if 'import' in found:
        raise Rejected('IMPORT_NOT_AVAILABLE', 'Module not available: ' + found['import'])
    if found['export'] is None:
        raise Rejected('ENTRYPOINT_NOT_FOUND', 'Entrypoint is not defined')
    for helper in ('http', 'secret'):
        if found.get(helper + 'Helper'):
            (work / (helper + '-helper')).write_text('1')
    return found['export']


def bundle(host, work, export, deadline, allowance, environment=None):
    """Steps after a user module exists as work/user.mjs; shared with the Java profile.

    Returns the checked component, the generated wrapper text and the component's imports.
    """
    Rejected = host.Rejected
    esbuild = str(TOOLS / 'esbuild')
    # 3. Generated wrapper + user module -> one self-contained module.
    template = (ROOT / 'wrapper.mjs').read_text()
    use_http = (work / 'http-helper').exists()
    use_secret = (work / 'secret-helper').exists()
    console = console_module(template, environment) + falcone_helper(use_http, use_secret)
    world = host.source_world(work, use_http, use_secret)
    generated = derive_wrapper(template, export)
    (work / 'falcone-console.mjs').write_text(console)
    (work / 'entry.mjs').write_text(generated)
    host.run([esbuild, 'entry.mjs', '--bundle', '--platform=neutral', '--external:falcone:host/*',
              '--outfile=bundle.mjs'] + COMMON, deadline, work)
    # 4. Componentize against the fixed world; no WASI import may remain.
    tools = TOOLS / 'js-tools/node_modules'
    host.run(node_command() + [str(tools / '@bytecodealliance/jco/dist/jco.js'), 'componentize', 'bundle.mjs',
              '--wit', str(world), '--world-name', 'function', '--disable', 'all',
              '--wizer-bin', str(TOOLS / 'wizer'), '-o', 'raw.wasm'], deadline, work)
    # componentize-js is asked for no WASI feature (--disable all), so the raw component normally
    # imports none. Should any WASI import remain, wasi-virt encapsulates all of it (its default,
    # the pinned revision has no --deny-all flag), and the exact import check below still decides.
    raw_wit = host.run(['wasm-tools', 'component', 'wit', 'raw.wasm'], deadline, work, capture=True)
    if re.search(r'(?m)^  import wasi:', raw_wit):
        host.run([str(TOOLS / 'wasi-virt'), 'raw.wasm', '-o', 'component.wasm'], deadline, work)
    else:
        shutil.copyfile(work / 'raw.wasm', work / 'component.wasm')
    # Size is checked here, not by regular(): an oversized component is a user result.
    with host.regular(work, 'component.wasm', sys.maxsize) as component_file:
        if os.fstat(component_file.fileno()).st_size > host.MAX_COMPONENT:
            raise Rejected('COMPONENT_TOO_LARGE', 'Component exceeds 18 MiB')
        component = component_file.read(host.MAX_COMPONENT + 1)
    if len(component) > host.MAX_COMPONENT:
        raise Rejected('COMPONENT_TOO_LARGE', 'Component exceeds 18 MiB')
    wit = host.run(['wasm-tools', 'component', 'wit', 'component.wasm'], deadline, work, capture=True)
    from component_metadata import inspect_wit
    allowance = host.expected_imports(allowance, use_http, use_secret)
    inspection = inspect_wit(wit, allowance)
    if not inspection['compatible'] or sorted(inspection['imports']) != sorted(allowance['imports']):
        raise Rejected('UNSUPPORTED_IMPORTS', 'Component imports or exports are not allowed')
    return component, console + generated, inspection['imports']


def build(host, args, out, deadline):
    Rejected, digest = host.Rejected, host.digest
    suffix = LANGUAGES[args.language]
    try:
        request = json.loads(host.read(args.input, 'request.json', host.MAX_REQUEST))
        source = host.read(args.input, suffix, host.MAX_SOURCE)
        if (not isinstance(request, dict) or type(request.get('version')) is not int or request.get('version') != 1
                or request.get('language') != args.language):
            raise ValueError()
    except (ValueError, OSError, RecursionError):
        raise Rejected('BUILD_FAILED', 'Invalid build input') from None
    if request.get('sourceDigest') != digest(source):
        raise Rejected('SOURCE_DIGEST_MISMATCH', 'Source digest does not match request')
    entrypoint = request.get('entrypoint', 'main')
    if not isinstance(entrypoint, str) or not NAME.fullmatch(entrypoint):
        raise Rejected('ENTRYPOINT_NOT_FOUND', 'Invalid entrypoint')
    environment, settings_evidence = host.settings(request)
    check_encoding(host, args.language, source)
    profile = json.loads((ROOT / 'owner-javascript.json').read_text())
    allowance = profile['evidence']['javascriptBuildAllowance']
    with tempfile.TemporaryDirectory(prefix='build-', dir='/work') as directory:
        work = Path(directory)
        export = analyze(host, args.language, source, entrypoint, work, deadline)
        use_http = (work / 'http-helper').exists()
        use_secret = (work / 'secret-helper').exists()
        component, wrapper, imports = bundle(host, work, export, deadline, allowance, environment)
    artifact_digest = digest(component)
    build_record = dict(profile=profile['id'], language=args.language, engine=allowance['engine'],
                        compiler=allowance['compiler'], wasmtimeVersion=profile['wasmtimeVersion'], entryPoint=allowance['entryPoint'],
                        typeChecked=False,
                        wrapper=dict(originalEntryPoint=entrypoint, digest=digest(wrapper.encode())),
                        wasmTools='1.240.0')
    if environment:
        build_record['environment'] = settings_evidence
    manifest = dict(manifestVersion='1', artifactDigest=artifact_digest,
                    languageProfile=dict(name='javascript', version=profile['toolchainVersion']),
                    engineVersion=profile['wasmtimeVersion'], wasiVersion=profile['wasiVersion'],
                    interfaceVersion='0.2.0', imports=imports,
                    budgets=dict(fuel=100_000_000, memoryBytes=256 * 1024 * 1024, timeoutMs=30_000, maxHostCalls=host.max_host_calls(use_http, use_secret)),
                    grants=[], effectiveConfiguration={},
                    provenance=dict(ref='urn:falcone:build-result:build',
                                    digest=digest(json.dumps(build_record, sort_keys=True,
                                                             separators=(',', ':')).encode())),
                    sbom=dict(ref='urn:falcone:compiler:javascript-versions.toml',
                              digest=digest((ROOT / 'javascript-versions.toml').read_bytes())))
    (out / 'component.wasm').write_bytes(component)
    return dict(version=1, status='succeeded', artifactDigest=artifact_digest, componentSize=len(component),
                sourceDigest=digest(source), build=build_record, manifest=manifest)

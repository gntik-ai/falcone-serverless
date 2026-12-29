// Trusted static check of one user module (issue #524). The module is parsed by the pinned acorn
// as data; it is never imported or evaluated.
// usage: node check_source.mjs ACORN_MJS MODULE ENTRYPOINT  -> one JSON line:
//   {"denied": name} | {"import": name} | {"export": name|null}
import { readFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

const [acorn, file, entrypoint] = process.argv.slice(2);
const { parse } = await import(pathToFileURL(acorn).href);

const WATCHED = new Set(['eval', 'require', 'Function', 'globalThis', 'self', 'falcone']);
const GLOBALS = new Set(['globalThis', 'self']);
const UNSUPPORTED = new Set(['eval', 'require', 'Function']);

const isFunction = node => node.type === 'FunctionDeclaration' || node.type === 'FunctionExpression'
  || node.type === 'ArrowFunctionExpression';

// The text of a property or module name that is fixed in the source, or null when computed.
function fixed(node, computed = true) {
  if (!computed && node.type === 'Identifier') return node.name;
  if (node.type === 'Literal' && typeof node.value === 'string') return node.value;
  if (node.type === 'TemplateLiteral' && node.expressions.length === 0) return node.quasis[0].value.cooked;
  return null;
}

function bound(pattern, names) {
  const pending = [pattern];
  while (pending.length) {
    const node = pending.pop();
    if (!node) continue;
    if (node.type === 'Identifier') names.add(node.name);
    else if (node.type === 'ObjectPattern') pending.push(...node.properties.map(p => p.value ?? p.argument));
    else if (node.type === 'ArrayPattern') pending.push(...node.elements);
    else if (node.type === 'AssignmentPattern') pending.push(node.left);
    else if (node.type === 'RestElement') pending.push(node.argument);
  }
  return names;
}

// Identifiers that only name something and never read a binding.
function isName(node, parent) {
  if (!parent) return false;
  if (parent.type === 'MemberExpression') return parent.property === node && !parent.computed;
  if (['Property', 'MethodDefinition', 'PropertyDefinition'].includes(parent.type)) {
    return parent.key === node && !parent.computed;
  }
  if (parent.type === 'ExportSpecifier') return parent.local !== node;
  return ['LabeledStatement', 'BreakStatement', 'ContinueStatement', 'MetaProperty', 'ExportAllDeclaration']
    .includes(parent.type);
}

function analyze(program) {
  const references = [], imports = [], patterns = [];
  // An explicit stack: a long expression chain must not overflow the checker.
  const root = { names: new Set(), outer: null, hoist: null };
  root.hoist = root;
  const pending = [[program, null, root]];
  while (pending.length) {
    const [node, link, outer] = pending.pop();
    const parent = link && link.node;
    let scope = outer;
    const open = hoisting => {
      scope = { names: new Set(), outer: scope, hoist: null };
      scope.hoist = hoisting ? scope : scope.outer.hoist;
    };
    if (node.type === 'FunctionDeclaration' || node.type === 'ClassDeclaration') {
      if (node.id) outer.names.add(node.id.name);
    }
    if (isFunction(node)) {
      open(true);
      if (node.id && node.type === 'FunctionExpression') scope.names.add(node.id.name);
      for (const param of node.params) bound(param, scope.names);
    } else if (node.type === 'ClassExpression') {
      open(false);
      if (node.id) scope.names.add(node.id.name);
    } else if (node.type === 'StaticBlock') {
      open(true);
    } else if (['BlockStatement', 'ForStatement', 'ForInStatement', 'ForOfStatement', 'SwitchStatement',
      'CatchClause'].includes(node.type)) {
      open(false);
      if (node.type === 'CatchClause' && node.param) bound(node.param, scope.names);
    } else if (node.type === 'VariableDeclaration') {
      const names = node.kind === 'var' ? scope.hoist.names : scope.names;
      for (const declaration of node.declarations) bound(declaration.id, names);
    } else if (node.type === 'VariableDeclarator') {
      if (node.id.type === 'ObjectPattern' && node.init && GLOBALS.has(node.init.name)) patterns.push([node, scope]);
    } else if (node.type === 'ImportDeclaration' || node.type === 'ExportAllDeclaration'
      || (node.type === 'ExportNamedDeclaration' && node.source)) {
      imports.push([node.start, String(node.source.value)]);
    } else if (node.type === 'ImportExpression') {
      imports.push([node.start, fixed(node.source) ?? 'computed import()']);
    } else if (node.type === 'Identifier' && WATCHED.has(node.name) && !isName(node, parent)) {
      references.push([node, link, scope]);
    }
    const here = { node, up: link };
    for (const value of Object.values(node)) {
      for (const child of Array.isArray(value) ? value : [value]) {
        if (child && typeof child.type === 'string') pending.push([child, here, scope]);
      }
    }
  }
  return { references, imports, patterns };
}

const free = (name, scope) => {
  for (; scope; scope = scope.outer) if (scope.names.has(name)) return false;
  return true;
};

// Is this expression what a call, new or tagged template invokes (also through (0, x), ?. and
// x.call / x.apply / x.bind)?
function called(node, link) {
  while (link) {
    const parent = link.node;
    if (parent.type === 'CallExpression' || parent.type === 'NewExpression') return parent.callee === node;
    if (parent.type === 'TaggedTemplateExpression') return parent.tag === node;
    const passes = parent.type === 'ChainExpression'
      || (parent.type === 'SequenceExpression' && parent.expressions.at(-1) === node)
      || (parent.type === 'MemberExpression' && parent.object === node
        && ['call', 'apply', 'bind'].includes(fixed(parent.property, parent.computed)));
    if (!passes) return false;
    node = parent;
    link = link.up;
  }
  return false;
}

function denied({ references, patterns }) {
  const found = [];
  for (const [node, link, scope] of references) {
    if (!free(node.name, scope)) continue;
    const parent = link.node;
    if (node.name === 'falcone') continue;
    // typeof only asks whether a name exists.
    if (parent.type === 'UnaryExpression' && parent.operator === 'typeof') continue;
    if (GLOBALS.has(node.name)) {
      if (parent.type !== 'MemberExpression' || parent.object !== node) continue;
      const name = fixed(parent.property, parent.computed);
      if (UNSUPPORTED.has(name) && (name !== 'Function' || called(parent, link.up))) {
        found.push([node.start, name]);
      }
    } else if (node.name !== 'Function' || called(node, link)) {
      found.push([node.start, node.name]);
    }
  }
  for (const [node, scope] of patterns) {
    if (!free(node.init.name, scope)) continue;
    for (const property of node.id.properties) {
      const name = property.key && fixed(property.key, property.computed);
      if (UNSUPPORTED.has(name)) found.push([property.start, name]);
    }
  }
  return found.sort((a, b) => a[0] - b[0])[0]?.[1];
}

function exported(program) {
  const names = new Set();
  for (const node of program.body) {
    if (node.type === 'ExportDefaultDeclaration') names.add('default');
    if (node.type !== 'ExportNamedDeclaration') continue;
    const declaration = node.declaration;
    if (declaration?.type === 'VariableDeclaration') {
      for (const item of declaration.declarations) bound(item.id, names);
    } else if (declaration?.id) {
      names.add(declaration.id.name);
    }
    for (const item of node.specifiers) names.add(item.exported.name ?? item.exported.value);
  }
  return names;
}

// Which helpers of the global `falcone` the module uses. A use that does not name its helper
// keeps the HTTP helper, and takes the secret helper too when the module mentions `secret`.
function helpers(program, { references }) {
  const used = new Set();
  for (const [node, link, scope] of references) {
    if (!free(node.name, scope)) continue;
    let value = node, up = link;
    if (GLOBALS.has(node.name)) {
      const parent = up.node;
      if (parent.type !== 'MemberExpression' || parent.object !== node
        || fixed(parent.property, parent.computed) !== 'falcone') continue;
      value = parent;
      up = up.up;
    } else if (node.name !== 'falcone') {
      continue;
    }
    const parent = up?.node;
    let names = [null];
    if (parent?.type === 'MemberExpression' && parent.object === value) {
      names = [fixed(parent.property, parent.computed)];
    } else if (parent?.type === 'VariableDeclarator' && parent.init === value && parent.id.type === 'ObjectPattern') {
      names = parent.id.properties.map(property => property.key ? fixed(property.key, property.computed) : null);
    }
    for (const name of names) used.add(name === 'http' || name === 'secret' ? name : 'other');
  }
  if (used.has('other')) {
    used.add('http');
    const pending = [program];
    while (pending.length) {
      const node = pending.pop();
      if ((node.type === 'Identifier' && node.name === 'secret') || (node.type === 'Literal' && node.value === 'secret')) {
        used.add('secret');
        break;
      }
      for (const value of Object.values(node)) {
        for (const child of Array.isArray(value) ? value : [value]) {
          if (child && typeof child.type === 'string') pending.push(child);
        }
      }
    }
  }
  return { httpHelper: used.has('http'), secretHelper: used.has('secret') };
}

function check() {
  // A module acorn refuses (esbuild has already parsed it) exits nonzero: BUILD_FAILED.
  const program = parse(readFileSync(file, 'utf8'), { ecmaVersion: 'latest', sourceType: 'module' });
  const found = analyze(program);
  const name = denied(found);
  if (name) return { denied: name };
  if (found.imports.length) {
    return { import: found.imports.sort((a, b) => a[0] - b[0])[0][1].slice(0, 160) };
  }
  const names = exported(program);
  return {
    ...helpers(program, found),
    export: names.has(entrypoint) ? entrypoint : entrypoint === 'main' && names.has('default') ? 'default' : null
  };
}

process.stdout.write(JSON.stringify(check()) + '\n');

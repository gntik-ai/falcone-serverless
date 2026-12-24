// Console methods saved while the module initializes must reach the invocation's log lines.
const { log, info, warn, error, debug } = console;
const whole = globalThis.console;
console.log('at import time: discarded');

export function main() {
  log('log');
  info('info');
  warn('warn');
  error('error');
  debug('debug');
  whole.log('global');
  return 1;
}

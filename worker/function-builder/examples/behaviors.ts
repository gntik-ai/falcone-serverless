// Regression component for the worker engine test: one TypeScript default export whose behavior
// is chosen by params.mode, so the engine compiles the (large) component once.
export default function (params: { mode?: string }): unknown {
  switch (params.mode) {
    case 'error':
      console.log('before error');
      throw new RangeError('bad input');
    case 'long-error':
      throw new Error('é'.repeat(3000));
    case 'object-error':
      throw { name: 'Custom', message: 'thrown object' };
    case 'text-error':
      throw 'plain text';
    case 'no-result':
      return undefined;
    case 'log-lines':
      for (let i = 0; i < 250; i++) console.log('y');
      return 1;
    case 'log-bytes':
      console.log('é'.repeat(10000));
      return 2;
    default:
      return params;
  }
}

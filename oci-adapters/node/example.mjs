export async function main(input) {
  if ('items' in input) {
    const items = input.items;
    return {count: items.length, total: items.reduce((sum, i) => sum + i.price * i.quantity, 0), names: items.map(i => i.name.toUpperCase()).sort()};
  }
  if ('text' in input) {
    const found = /(\d{4})-(\d{2})-(\d{2})/.exec(input.text);
    return {orders: [...input.text.matchAll(/order (\d+)/g)].map(m => m[1]), date: found ? {year: found[1], month: found[2], day: found[3]} : null};
  }
  if ('message' in input) {
    const {createHash} = await import('node:crypto');
    return {sha256: createHash('sha256').update(input.message).digest('hex')};
  }
  return input;
}

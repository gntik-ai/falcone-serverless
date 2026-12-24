// Beta example: the same JSON transformation as the JavaScript profile's json-transform workload,
// written as the builder expects it: one ES module with main(params).
export function main(params) {
  const items = Array.isArray(params.items) ? params.items : [];
  console.log('items', items.length);
  const total = items.reduce((sum, item) => sum + item.price * item.quantity, 0);
  const names = items.map((item) => item.name.toUpperCase()).sort();
  return { count: items.length, total, names };
}

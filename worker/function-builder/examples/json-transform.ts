// Beta example (TypeScript): types are removed by esbuild and are not checked.
interface Item {
  name: string;
  price: number;
  quantity: number;
}

export default function main(params: { items?: Item[] }): { count: number; total: number; names: string[] } {
  const items = Array.isArray(params.items) ? params.items : [];
  console.log('items', items.length);
  const total = items.reduce((sum, item) => sum + item.price * item.quantity, 0);
  const names = items.map((item) => item.name.toUpperCase()).sort();
  return { count: items.length, total, names };
}

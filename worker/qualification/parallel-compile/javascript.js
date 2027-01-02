export function main(input) { const items = input.items; return {count: items.length, names: items.map(x => x.name), total: items.reduce((sum, x) => sum + x.qty, 0)}; }

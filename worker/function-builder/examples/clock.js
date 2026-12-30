// Clock probe: every customary "now" call, as milliseconds since 1970 (UTC).
const EARLY = Date.now(); // Read while the component is built: no time may be kept.

export function main(params) {
  const d = new Date();
  const local = Date.UTC(d.getFullYear(), d.getMonth(), d.getDate(), d.getHours(), d.getMinutes(),
    d.getSeconds(), d.getMilliseconds());
  const dates = [Date.now(), d.getTime(), Date.parse(Date()), local, +new globalThis.Date()];
  const start = performance.now();
  console.log('tick'); // The test's host takes 30 ms to accept this line.
  const steady = [0];
  for (let i = 0; i < 20; i++) steady.push(performance.now() - start);
  return { dates, steady, early: EARLY };
}

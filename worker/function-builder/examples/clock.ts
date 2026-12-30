// Clock probe: every customary "now" call, as milliseconds since 1970 (UTC).
const EARLY: number = Date.now(); // Read while the component is built: no time may be kept.

export default function main(params: object): { dates: number[]; steady: number[]; early: number } {
  const d: Date = new Date();
  const local: number = Date.UTC(d.getFullYear(), d.getMonth(), d.getDate(), d.getHours(), d.getMinutes(),
    d.getSeconds(), d.getMilliseconds());
  const dates: number[] = [Date.now(), d.getTime(), Date.parse(Date()), local, new Date().valueOf()];
  const start: number = performance.now();
  console.log('tick'); // The test's host takes 30 ms to accept this line.
  const steady: number[] = [0];
  for (let i = 0; i < 20; i++) steady.push(performance.now() - start);
  return { dates, steady, early: EARLY };
}

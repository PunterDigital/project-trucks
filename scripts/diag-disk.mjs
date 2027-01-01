// Temporary (#8937): small flushed writes on two folders, as SQLite does on every commit.
import { closeSync, fsyncSync, mkdirSync, openSync, writeSync } from "node:fs";
import path from "node:path";
const [, , seconds, ...dirs] = process.argv;
const end = Date.now() + Number(seconds) * 1000;
const times = new Map(dirs.map((d) => [d, []]));
const block = Buffer.alloc(4096, 1);
while (Date.now() < end) {
  for (const d of dirs) {
    mkdirSync(d, { recursive: true });
    const t = performance.now();
    const fd = openSync(path.join(d, "probe.bin"), "w");
    writeSync(fd, block);
    fsyncSync(fd);
    closeSync(fd);
    times.get(d).push(performance.now() - t);
  }
  await new Promise((r) => setTimeout(r, 50));
}
for (const [d, list] of times) {
  list.sort((a, b) => a - b);
  const at = (q) => list[Math.floor((list.length - 1) * q)].toFixed(1);
  console.log(`DISK ${d} n=${list.length} p50=${at(0.5)} p95=${at(0.95)} p99=${at(0.99)} max=${at(1)} ms over1s=${list.filter((x) => x > 1000).length}`);
}

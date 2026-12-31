// Lists the crates that are new in src-tauri/Cargo.lock compared with a commit, with their release dates on
// crates.io, and fails when one is younger than the waiting time in pnpm-workspace.yaml. Cargo has no
// waiting time of its own, so run this after every `cargo update` (CLAUDE.md, "Dependency updates").
//
// Usage: node scripts/crate-ages.mjs [base commit, default origin/main] [--allow name@version ...]
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

const DAY = 24 * 60 * 60 * 1000;
const read = (path) => readFileSync(new URL(path, import.meta.url), "utf8");

/** The "name@version" of every crates.io package in a Cargo.lock. */
export function crates(lock) {
  return lock
    .replaceAll("\r\n", "\n")
    .split("\n[[package]]\n")
    .slice(1)
    .filter((entry) => entry.includes('source = "registry+https://github.com/rust-lang/crates.io-index"'))
    .map((entry) => `${entry.match(/^name = "(.+)"$/m)[1]}@${entry.match(/^version = "(.+)"$/m)[1]}`);
}

/** Where crates.io keeps the versions of a crate: https://doc.rust-lang.org/cargo/reference/registry-index.html */
export function indexPath(name) {
  const n = name.toLowerCase();
  if (n.length <= 2) return `${n.length}/${n}`;
  if (n.length === 3) return `3/${n[0]}/${n}`;
  return `${n.slice(0, 2)}/${n.slice(2, 4)}/${n}`;
}

/** When a version came out, from its crate's index file. Throws when the index doesn't say. */
export function published(index, version) {
  const entry = index
    .split("\n")
    .filter(Boolean)
    .map((line) => JSON.parse(line))
    .find((e) => e.vers === version);
  const time = Date.parse(entry?.pubtime);
  if (Number.isNaN(time)) throw new Error(`crates.io gives no release date for version ${version}`);
  return time;
}

/** The waiting time in days, from pnpm-workspace.yaml, so npm and Cargo can't drift apart. */
export function waitingDays(workspace) {
  return Number(workspace.match(/^minimumReleaseAge: (\d+)\s*$/m)[1]) / (24 * 60);
}

async function main() {
  const args = process.argv.slice(2);
  const split = args.indexOf("--allow");
  const allowed = split < 0 ? [] : args.slice(split + 1);
  const base = (split < 0 ? args : args.slice(0, split))[0] ?? "origin/main";

  const before = new Set(crates(execFileSync("git", ["show", `${base}:src-tauri/Cargo.lock`], { encoding: "utf8" })));
  const added = crates(read("../src-tauri/Cargo.lock")).filter((crate) => !before.has(crate));
  const wait = waitingDays(read("../pnpm-workspace.yaml"));

  let tooNew = 0;
  for (const crate of added) {
    const [name, version] = crate.split("@");
    const response = await fetch(`https://index.crates.io/${indexPath(name)}`);
    if (!response.ok) throw new Error(`crates.io answered ${response.status} for ${name}`);
    const time = published(await response.text(), version);
    const days = (Date.now() - time) / DAY;
    const young = days < wait;
    if (young && !allowed.includes(crate)) tooNew++;
    const note = !young ? "" : allowed.includes(crate) ? "  younger, allowed" : "  TOO NEW";
    console.log(`${crate}  ${new Date(time).toISOString().slice(0, 10)}  ${Math.floor(days)} days${note}`);
  }
  console.log(`${added.length} new, ${tooNew} younger than ${wait} days`);
  if (tooNew) process.exitCode = 1;
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) await main();

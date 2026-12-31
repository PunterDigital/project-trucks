// Rules for the workflows in .github/workflows. Run with: node --test scripts/workflows.test.mjs
import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { test } from "node:test";
import { waitingDays } from "./crate-ages.mjs";

const dir = new URL("../.github/workflows/", import.meta.url);
const workflows = readdirSync(dir)
  .filter((name) => /\.ya?ml$/.test(name))
  .map((name) => ({ name, text: readFileSync(new URL(name, dir), "utf8").replaceAll("\r\n", "\n") }));
const release = workflows.find((w) => w.name === "release.yml").text;

/** The text of each job, by its id. */
function jobs(text) {
  const parts = text.slice(text.indexOf("\njobs:\n") + 7).split(/^ {2}([\w-]+):\n/m);
  return Object.fromEntries(parts.slice(1).flatMap((id, i, all) => (i % 2 ? [] : [[id, all[i + 1]]])));
}

/** The text of each step that uses `action`. */
function steps(text, action) {
  return text.split(/^ {6}- /m).filter((step) => step.includes(`uses: ${action}@`));
}

test("every action is pinned to a full commit, with its version in a comment", () => {
  let count = 0;
  for (const { name, text } of workflows) {
    for (const line of text.split("\n").filter((l) => /^\s*(- )?["']?uses["']?\s*:/.test(l))) {
      assert.match(line, /uses: [\w./-]+@[0-9a-f]{40} # v\d/, `${name}: ${line.trim()}`);
      count++;
    }
  }
  assert.ok(count > 0);
});

test("no checkout leaves its token behind", () => {
  for (const { name, text } of workflows) {
    const checkouts = steps(text, "actions/checkout");
    assert.ok(checkouts.length > 0, name);
    for (const step of checkouts) assert.match(step, /^ {10}persist-credentials: false$/m, name);
  }
});

test("the Rust toolchain is named, because a pinned action no longer says which one", () => {
  for (const { name, text } of workflows) {
    const rust = steps(text, "dtolnay/rust-toolchain");
    assert.ok(rust.length > 0, name);
    for (const step of rust) assert.match(step, /^ {10}toolchain: stable$/m, name);
  }
});

test("pnpm is one exact version, named in package.json only", () => {
  const { packageManager } = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8"));
  assert.match(packageManager, /^pnpm@\d+\.\d+\.\d+$/);
  for (const { name, text } of workflows) {
    const setups = steps(text, "pnpm/action-setup");
    assert.ok(setups.length > 0, name);
    for (const step of setups) assert.doesNotMatch(step, /version:/, name);
  }
});

test("npm, Cargo and the actions all wait equally long before taking a new version", () => {
  const workspace = readFileSync(new URL("../pnpm-workspace.yaml", import.meta.url), "utf8");
  const dependabot = readFileSync(new URL("../dependabot.yml", dir), "utf8").replaceAll("\r\n", "\n");
  const days = waitingDays(workspace);
  assert.ok(days >= 7);
  assert.match(workspace, /^blockExoticSubdeps: true\s*$/m);
  const entries = dependabot.split(/^ {2}- package-ecosystem: /m).slice(1);
  assert.equal(entries.length, 3);
  for (const entry of entries) {
    assert.equal(Number(entry.match(/^ {4}cooldown:\n {6}default-days: (\d+)$/m)?.[1]), days, entry.split("\n")[0]);
  }
});

test("only the publish job can write, and it runs no packages", () => {
  assert.match(release, /^permissions:\n {2}contents: read\n\n/m);
  for (const [id, text] of Object.entries(jobs(release))) {
    if (id !== "publish") assert.doesNotMatch(text, /contents: write|write-all/, id);
  }
  const { publish } = jobs(release);
  assert.match(publish, /contents: write/);
  assert.doesNotMatch(publish, /\b(pnpm|npm|npx|cargo)\b/);
});

test("every Rust build takes exactly the versions in Cargo.lock", () => {
  for (const { name, text } of workflows) {
    const builds = text.split("\n").filter((l) => /cargo (clippy|test|build)|pnpm tauri build/.test(l) && l.includes("run: "));
    assert.ok(builds.length > 0, name);
    for (const line of builds) {
      assert.match(line, line.includes("tauri build") ? / -- --locked$/ : /cargo \w+ --locked\b/, `${name}: ${line.trim()}`);
    }
  }
});

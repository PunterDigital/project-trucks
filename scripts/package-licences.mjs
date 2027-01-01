// Writes the licence notices of every package that is built into the app (#8936). Runs with each build
// (`beforeBuildCommand` in tauri.conf.json), so the file always fits the lockfiles:
//
//   node scripts/package-licences.mjs
//
// Crates: what `cargo tree --locked` links into the Windows app. Macros and build scripts only run while
// building, so they aren't in it. npm: the packages in `dependencies` with everything they need, plus
// BUILT_IN. It fails on a licence that isn't in APPROVED and on a package without its licence text.

import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readdirSync, readFileSync, realpathSync, statSync, writeFileSync } from "node:fs";
import { basename, dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const repo = fileURLToPath(new URL("../", import.meta.url));
export const OUTPUT = join(repo, "src-tauri/target/package-licences/PACKAGE-LICENCES.txt");

/**
 * The licences we accept, in the order we pick from a choice, each with words its text must have.
 * They ask for a notice at most. A new one is Shay's decision.
 */
export const APPROVED = {
  MIT: /permission is hereby granted, free of charge/i,
  "MIT-0": /permission is hereby granted, free of charge/i,
  ISC: /permission to use, copy, modify, and(\/or)? distribute this software/i,
  "0BSD": /permission to use, copy, modify, and(\/or)? distribute this software/i,
  "BSD-2-Clause": /redistribution and use in source and binary forms/i,
  "BSD-3-Clause": /redistribution and use in source and binary forms/i,
  Zlib: /provided 'as-is', without any express or implied warranty/i,
  "Apache-2.0": /apache license\s+version 2\.0/i,
  "Unicode-3.0": /unicode license v3/i,
  "OFL-1.1": /sil open font license/i,
  // Asks for nothing at all.
  "CC0-1.0": /cc0 1\.0 universal/i,
};

/** Parts with a licence that asks for more than a notice, each by name. The file says where their source is. */
export const ONLY_FOR = {
  // In the installers only, unchanged (#8970).
  NSIS: { "CPL-1.0": /common public license version 1\.0/i },
  "WiX Toolset 3": { "MS-RL": /microsoft reciprocal license/i },
  "option-ext": { "MPL-2.0": /mozilla public license,? version 2\.0/i },
};

/** Packages that don't carry their own licence text, with the one from their repository. */
const TEXTS = {
  "alloc-stdlib": { file: "rust-alloc-no-stdlib.txt", from: "https://github.com/dropbox/rust-alloc-no-stdlib" },
  "webview2-com": { file: "webview2-rs.txt", from: "https://github.com/wravery/webview2-rs" },
  "webview2-com-sys": { file: "webview2-rs.txt", from: "https://github.com/wravery/webview2-rs" },
  siphasher: { file: "siphasher.txt", from: "https://github.com/jedisct1/rust-siphash" },
  "react-remove-scroll-bar": { file: "react-remove-scroll-bar.txt", from: "https://github.com/theKashey/react-remove-scroll-bar" },
};

/** Not in the lists of packages, but in the app or its installers all the same. */
const OTHER_PARTS = [
  { name: "Rust standard library", version: "", licence: "MIT OR Apache-2.0", source: "https://github.com/rust-lang/rust", text: "rust.txt" },
  // webview2-com-sys links Microsoft's WebView2LoaderStatic.lib.
  { name: "Microsoft WebView2 loader", version: "", licence: "BSD-3-Clause", source: "https://www.nuget.org/packages/Microsoft.Web.WebView2", text: "webview2-loader.txt" },
  // The setup .exe is NSIS's own installer program with its plug-ins, unpacked by its LZMA part (CPL-1.0).
  { name: "NSIS", version: "", licence: "Zlib AND CPL-1.0", source: "https://github.com/NSIS-Dev/nsis", text: "nsis.txt" },
  { name: "nsis_tauri_utils", version: "", licence: "MIT OR Apache-2.0", source: "https://github.com/tauri-apps/nsis-tauri-utils", text: "nsis-tauri-utils.txt" },
  { name: "nsis-plugin", version: "", licence: "MIT OR Apache-2.0", source: "https://crates.io/crates/nsis-plugin", text: "nsis-plugin.txt" },
  // The .msi holds its windows, pictures and WixUIWixca.
  { name: "WiX Toolset 3", version: "", licence: "MS-RL", source: "https://github.com/wixtoolset/wix3", text: "wix.txt" },
];

/** Build tools that leave some of their own code or styles in the app. */
const BUILT_IN = ["tailwindcss", "shadcn", "vite"];

/** The ways to satisfy an SPDX expression: a list of choices, each a list of licences. */
export function choices(expression) {
  const tokens = expression.replace(/\s*\/\s*/g, " OR ").match(/[()]|[^\s()]+/g) ?? [];
  let at = 0;
  const one = () => {
    const token = tokens[at++];
    if (token === "(") {
      const inner = any();
      if (tokens[at++] !== ")") throw new Error(`Can't read the licence "${expression}"`);
      return inner;
    }
    if (!token || /^(and|or|with|\))$/i.test(token)) throw new Error(`Can't read the licence "${expression}"`);
    // "Apache-2.0 WITH LLVM-exception" is a licence of its own here.
    if (/^with$/i.test(tokens[at] ?? "")) return [[`${token} WITH ${tokens[(at += 2) - 1]}`]];
    return [[token]];
  };
  const all = () => {
    let left = one();
    while (/^and$/i.test(tokens[at] ?? "")) {
      at++;
      const right = one();
      left = left.flatMap((a) => right.map((b) => [...new Set([...a, ...b])]));
    }
    return left;
  };
  const any = () => {
    const found = all();
    while (/^or$/i.test(tokens[at] ?? "")) {
      at++;
      found.push(...all());
    }
    return found;
  };
  const found = any();
  if (at !== tokens.length) throw new Error(`Can't read the licence "${expression}"`);
  return found;
}

/**
 * Picks the licence we use a package under and the texts that go with it. `files` is a list of
 * `{ name, text }`. Throws when none is approved, or when its text is missing.
 */
export function pick({ name, licence, files }) {
  if (!licence) throw new Error(`${name} names no licence`);
  const words = { ...APPROVED, ...ONLY_FOR[name] };
  const order = Object.keys(words);
  const rank = (ids) => Math.max(...ids.map((id) => order.indexOf(id)));
  const allowed = choices(licence)
    .filter((ids) => ids.every((id) => Object.hasOwn(words, id)))
    .sort((a, b) => rank(a) - rank(b));
  if (allowed.length === 0) throw new Error(`${name} has the licence "${licence}", which isn't on the approved list`);
  for (const ids of allowed) {
    const found = ids.map((id) => files.filter((file) => words[id].test(file.text)));
    if (found.some((texts) => texts.length === 0)) continue;
    // Notices and copyright lists always go along.
    const extra = files.filter((file) => /^(notice|copyright|authors)/i.test(file.name));
    return { licence: ids.join(" AND "), texts: [...new Set([...found.flat(), ...extra].map((file) => tidy(file.text)))] };
  }
  throw new Error(`${name} (${licence}) has no licence text. Add it from its repository to scripts/licence-texts`);
}

const tidy = (text) =>
  text
    .replace(/^\uFEFF/, "")
    .replace(/\r\n?/g, "\n")
    .replace(/[ \t]+$/gm, "")
    .replace(/^\n+|\n+$/g, "");

/** The licence files in a package's folder, one level of a LICENSES folder included. */
function licenceFiles(dir, named) {
  const wanted = /^(licen[sc]e|copying|notice|copyright|ofl|authors)/i;
  const paths = readdirSync(dir)
    .filter((name) => wanted.test(name))
    .map((name) => join(dir, name));
  if (named) paths.push(join(dir, named));
  return [...new Set(paths)]
    .flatMap((path) => (statSync(path).isDirectory() ? readdirSync(path).map((name) => join(path, name)) : [path]))
    .filter((path) => statSync(path).isFile())
    .map((path) => ({ name: basename(path), text: readFileSync(path, "utf8") }));
}

const ownText = (file) => ({ name: "LICENSE", text: readFileSync(join(repo, "scripts/licence-texts", file), "utf8") });

function crates() {
  const cargo = (...args) =>
    execFileSync("cargo", args, { cwd: join(repo, "src-tauri"), encoding: "utf8", maxBuffer: 1 << 30, stdio: ["ignore", "pipe", "inherit"] });
  const target = "x86_64-pc-windows-msvc";
  const shipped = new Set(
    cargo("tree", "--locked", "-e", "normal,no-proc-macro", "--target", target, "--prefix", "none", "-f", "{p}")
      .split("\n")
      .filter(Boolean)
      .map((line) => line.split(" ").slice(0, 2).join(" ")),
  );
  const { packages } = JSON.parse(cargo("metadata", "--locked", "--format-version", "1", "--filter-platform", target));
  const found = packages.filter((p) => shipped.has(`${p.name} v${p.version}`));
  if (found.length !== shipped.size) throw new Error(`cargo tree lists ${shipped.size} crates, cargo metadata has ${found.length} of them`);
  return found
    .filter((p) => p.name !== "projecttrucks")
    .map((p) => ({
      name: p.name,
      version: p.version,
      licence: p.license,
      source: `https://crates.io/crates/${p.name}/${p.version}`,
      files: licenceFiles(dirname(p.manifest_path), p.license_file),
    }));
}

function npmPackages() {
  const seen = new Map();
  const find = (from, name) => {
    for (let dir = from; ; dir = dirname(dir)) {
      const path = join(dir, "node_modules", name);
      if (existsSync(path)) return realpathSync(path);
      if (dirname(dir) === dir) return null;
    }
  };
  const add = (from, name, needed, deep) => {
    const dir = find(from, name);
    if (!dir) {
      if (needed) throw new Error(`${name} isn't installed. Run pnpm install`);
      return;
    }
    if (seen.has(dir)) return;
    const p = JSON.parse(readFileSync(join(dir, "package.json"), "utf8"));
    let files = licenceFiles(dir);
    // Vite's file goes on with the licences of the tools it builds with, which aren't in the app.
    if (p.name === "vite") files = files.map((f) => ({ ...f, text: f.text.split("# Licenses of bundled dependencies")[0] }));
    seen.set(dir, { name: p.name, version: p.version, licence: p.license, source: `https://www.npmjs.com/package/${p.name}/v/${p.version}`, files });
    if (!deep) return;
    for (const child of Object.keys(p.dependencies ?? {})) add(dir, child, !p.optionalDependencies?.[child], true);
    for (const child of Object.keys(p.optionalDependencies ?? {})) add(dir, child, false, true);
    for (const child of Object.keys(p.peerDependencies ?? {})) {
      // Types have no code in the app.
      if (!child.startsWith("@types/")) add(dir, child, !p.peerDependenciesMeta?.[child]?.optional, true);
    }
  };
  const root = JSON.parse(readFileSync(join(repo, "package.json"), "utf8"));
  for (const name of Object.keys(root.dependencies)) add(repo, name, true, true);
  for (const name of BUILT_IN) add(repo, name, true, false);
  add(find(repo, "vite"), "rolldown", true, false);
  return [...seen.values()];
}

/** The whole file: every package with its licence and source, under each licence text once. */
export function write(packages) {
  const problems = [];
  const byText = new Map();
  for (const p of packages) {
    try {
      const { licence, texts } = pick(p);
      const text = texts.join("\n\n- - -\n\n");
      if (!byText.has(text)) byText.set(text, []);
      byText.get(text).push(`${p.name}${p.version && ` ${p.version}`} (${licence})\n  ${p.source}`);
    } catch (error) {
      problems.push(error.message);
    }
  }
  if (problems.length > 0) throw new Error(problems.join("\n"));
  const line = "=".repeat(80);
  const parts = [...byText]
    .map(([text, names]) => ({ text, names: [...new Set(names)].sort() }))
    .sort((a, b) => (a.names[0] < b.names[0] ? -1 : 1))
    .map(({ text, names }) => `${line}\n\n${names.join("\n")}\n\n${"-".repeat(80)}\n\n${text}\n`);
  return `ProjectTrucks and its installers are built with the parts below, made by others. Each is listed with
its licence, where its source code is, and the licence text that belongs to it.
The licence of ProjectTrucks itself is in LICENSE.txt.

${parts.join("\n")}`;
}

if (process.argv[1] && realpathSync(process.argv[1]) === realpathSync(fileURLToPath(import.meta.url))) {
  try {
    const packages = [
      ...crates().map(withText),
      ...npmPackages().map(withText),
      ...OTHER_PARTS.map(({ text, ...part }) => ({ ...part, files: [ownText(text)] })),
    ];
    const text = write(packages);
    mkdirSync(dirname(OUTPUT), { recursive: true });
    writeFileSync(OUTPUT, text);
    console.log(`The licences of ${packages.length} packages are in ${OUTPUT} (${Math.round(text.length / 1024)} KB)`);
  } catch (error) {
    for (const message of error.message.split("\n")) console.error(process.env.CI ? `::error::${message}` : message);
    process.exit(1);
  }
}

function withText(p) {
  const own = TEXTS[p.name];
  return own ? { ...p, files: [...p.files, ownText(own.file)] } : p;
}

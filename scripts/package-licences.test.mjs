import assert from "node:assert/strict";
import { test } from "node:test";

import { choices, pick, write } from "./package-licences.mjs";

const mit = { name: "LICENSE-MIT", text: "Permission is hereby granted, free of charge, to any person" };
const apache = { name: "LICENSE-APACHE", text: "Apache License\n   Version 2.0, January 2004" };

test("reads licence expressions", () => {
  assert.deepEqual(choices("MIT"), [["MIT"]]);
  assert.deepEqual(choices("MIT/Apache-2.0"), [["MIT"], ["Apache-2.0"]]);
  assert.deepEqual(choices("(MIT OR Apache-2.0) AND Unicode-3.0"), [
    ["MIT", "Unicode-3.0"],
    ["Apache-2.0", "Unicode-3.0"],
  ]);
  assert.deepEqual(choices("Apache-2.0 WITH LLVM-exception OR MIT"), [["Apache-2.0 WITH LLVM-exception"], ["MIT"]]);
  for (const bad of ["", "MIT OR", "(MIT", "MIT Apache-2.0", "AND MIT"]) assert.throws(() => choices(bad), /Can't read/, bad);
});

test("takes the choice whose text is there", () => {
  assert.deepEqual(pick({ name: "a", licence: "Apache-2.0 OR MIT", files: [mit, apache] }), { licence: "MIT", texts: [mit.text] });
  assert.equal(pick({ name: "a", licence: "Apache-2.0 OR MIT", files: [apache] }).licence, "Apache-2.0");
  assert.equal(pick({ name: "a", licence: "GPL-3.0 OR MIT", files: [mit] }).licence, "MIT");
});

test("a notice goes along", () => {
  const notice = { name: "NOTICE", text: "Made by A" };
  assert.deepEqual(pick({ name: "a", licence: "Apache-2.0", files: [apache, notice] }).texts, [apache.text, notice.text]);
});

test("refuses what nobody approved", () => {
  for (const licence of ["GPL-3.0", "LGPL-2.1", "MPL-2.0", "MIT AND GPL-3.0", "SEE LICENSE IN LICENSE", "toString"]) {
    assert.throws(() => pick({ name: "a", licence, files: [mit, apache] }), /approved list|Can't read/, licence);
  }
  assert.throws(() => pick({ name: "a", licence: undefined, files: [mit] }), /names no licence/);
});

test("refuses a package without its licence text", () => {
  assert.throws(() => pick({ name: "a", licence: "MIT", files: [] }), /no licence text/);
  assert.throws(() => pick({ name: "a", licence: "MIT", files: [apache] }), /no licence text/);
  assert.throws(() => pick({ name: "a", licence: "MIT AND Apache-2.0", files: [mit] }), /no licence text/);
});

test("names every problem, and lists packages with the same text together", () => {
  const p = (name, licence = "MIT") => ({ name, version: "1.0.0", licence, source: `https://x/${name}`, files: [mit] });
  assert.throws(() => write([p("a", "GPL-3.0"), p("b"), p("c", "MPL-2.0")]), /a has.*\nc has/);
  const text = write([p("b"), p("a")]);
  assert.ok(text.indexOf("a 1.0.0 (MIT)") < text.indexOf("b 1.0.0 (MIT)"));
  assert.equal(text.split(mit.text).length, 2);
});

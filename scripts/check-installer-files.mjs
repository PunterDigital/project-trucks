// Fails unless the setup .exe and the .msi both contain the licences (ours and the packages') and the telemetry plugin,
// byte for byte (#8918). Unpacks them with 7-Zip, which GitHub's Windows machines have; nothing is installed.
//
//   node scripts/check-installer-files.mjs [<folder with the nsis and msi folders>]
//
// Files are compared by content, not by name, because an .msi stores them under made-up names.

import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtempSync, readdirSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const repo = fileURLToPath(new URL("../", import.meta.url));
const bundle = process.argv[2] ?? join(repo, "src-tauri/target/release/bundle");
const wanted = ["LICENSE", "src-tauri/target/package-licences/PACKAGE-LICENCES.txt", "assets/telemetry-plugin/scs-telemetry/win_x64/scs-telemetry.dll"];

const sha256 = (path) => createHash("sha256").update(readFileSync(path)).digest("hex");
const filesIn = (dir) =>
  readdirSync(dir, { recursive: true, withFileTypes: true })
    .filter((entry) => entry.isFile())
    .map((entry) => join(entry.parentPath, entry.name));

/** The checksums of everything in an installer, with the cabinets inside an .msi unpacked too. */
function contents(installer) {
  const dir = mkdtempSync(join(tmpdir(), "installer-"));
  try {
    const unpack = (archive, to) => execFileSync("7z", ["x", "-y", `-o${to}`, archive], { stdio: ["ignore", "ignore", "inherit"] });
    unpack(installer, join(dir, "files"));
    filesIn(dir)
      .filter((file) => file.toLowerCase().endsWith(".cab"))
      .forEach((cab, i) => unpack(cab, join(dir, `cab${i}`)));
    return new Set(filesIn(dir).map(sha256));
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

let failed = false;
for (const [folder, extension] of [["nsis", ".exe"], ["msi", ".msi"]]) {
  const installers = readdirSync(join(bundle, folder)).filter((name) => name.endsWith(extension));
  if (installers.length === 0) throw new Error(`No ${extension} in ${join(bundle, folder)}`);
  for (const name of installers) {
    const found = contents(join(bundle, folder, name));
    for (const file of wanted) {
      const there = found.has(sha256(join(repo, file)));
      console.log(`${name}: ${file} ${there ? "is in it" : "is MISSING"}`);
      if (!there) {
        console.error(`::error::${name} doesn't contain ${file}`);
        failed = true;
      }
    }
  }
}
if (failed) process.exit(1);

// Puts the Windows code signature (Authenticode, Azure Artifact Signing) on our own files while
// `tauri bundle` packages them, so the installed app and uninstaller are signed too, not only the installers.
//
//   node scripts/sign-windows.mjs config        prints the Tauri config that calls this script per file
//   node scripts/sign-windows.mjs sign <file>   signs and verifies one file (called by Tauri)
//   node scripts/sign-windows.mjs check         fails unless the app, uninstaller, .exe and .msi were signed
//
// Runs in the Release workflow only. This is what Windows checks; our own update signature
// (sign-update.mjs) is made afterwards, because signing changes the file's hash.

import { execFileSync } from "node:child_process";
import { appendFileSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const TIMESTAMP_URL = "http://timestamp.acs.microsoft.com";

/**
 * What kind of file of ours this is, or null for a file we must leave alone. Tauri also offers other
 * people's files: the WiX and NSIS plugins, and the telemetry plugin. That last one may never change,
 * because the app compares its hash with the copy in the game folder: a signature is different on
 * every release, so every release would ask players to update a plugin that is the same.
 */
export function kindOf(path) {
  const name = path.split(/[\\/]/).pop().toLowerCase();
  if (name === "projecttrucks.exe") return "app";
  if (/^projecttrucks_.+-setup\.exe$/.test(name)) return "setup";
  if (/^projecttrucks_.+\.msi$/.test(name)) return "msi";
  // makensis hands over the uninstaller under a temporary name.
  if (/^nst[0-9a-f]+\.tmp$/.test(name)) return "uninstaller";
  return null;
}

/** The kinds a release needs that are not in the log. */
export function missingKinds(log) {
  const signed = new Set(log.split(/\r?\n/).filter(Boolean));
  return ["app", "uninstaller", "setup", "msi"].filter((kind) => !signed.has(kind));
}

/** Tauri config with an absolute path: makensis calls the command from another folder. */
export function tauriConfig(script) {
  return { bundle: { windows: { signCommand: { cmd: "node", args: [script, "sign", "%1"] } } } };
}

function need(name) {
  const value = process.env[name];
  if (!value) throw new Error(`${name} is not set`);
  return value;
}

function sign(path) {
  const kind = kindOf(path);
  if (!kind) {
    console.log(`Not ours, left as it is: ${path}`);
    return;
  }
  const signtool = need("SIGNTOOL");
  const run = (args) => execFileSync(signtool, args, { stdio: "inherit" });
  run([
    "sign", "/v", "/fd", "SHA256", "/tr", TIMESTAMP_URL, "/td", "SHA256", "/d", "ProjectTrucks",
    "/dlib", need("SIGN_DLIB"), "/dmdf", need("SIGN_METADATA"), path,
  ]);
  run(["verify", "/pa", "/tw", path]);
  appendFileSync(need("SIGN_LOG"), `${kind}\n`);
}

function main([command, file]) {
  if (command === "config") {
    console.log(JSON.stringify(tauriConfig(fileURLToPath(import.meta.url))));
  } else if (command === "sign" && file) {
    sign(file);
  } else if (command === "check") {
    const missing = missingKinds(readFileSync(need("SIGN_LOG"), "utf8"));
    if (missing.length) throw new Error(`Not signed: ${missing.join(", ")}`);
    console.log("The app, uninstaller and both installers are signed.");
  } else {
    throw new Error("Usage: sign-windows.mjs config | sign <file> | check");
  }
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  try {
    main(process.argv.slice(2));
  } catch (error) {
    console.error(`::error::${error.message}`);
    process.exit(1);
  }
}

import assert from "node:assert/strict";
import { test } from "node:test";

import { kindOf, missingKinds, tauriConfig } from "./sign-windows.mjs";

test("signs our own files", () => {
  assert.equal(kindOf("D:\\a\\src-tauri\\target\\release\\projecttrucks.exe"), "app");
  assert.equal(kindOf("D:\\a\\bundle/nsis/ProjectTrucks_0.14.0_x64-setup.exe"), "setup");
  assert.equal(kindOf("D:\\a\\bundle/msi/ProjectTrucks_0.14.0_x64_en-US.msi"), "msi");
  assert.equal(kindOf("C:\\Users\\me\\AppData\\Local\\Temp\\nst492A.tmp"), "uninstaller");
});

test("leaves other people's files alone, the telemetry plugin above all", () => {
  for (const path of [
    "D:\\a\\assets\\telemetry-plugin\\scs-telemetry\\win_x64\\scs-telemetry.dll",
    "D:\\a\\wix\\x64\\wix\\WixUtilExtension.dll",
    "D:\\a\\nsis\\x64\\Plugins\\x86-unicode\\nsis_tauri_utils.dll",
    "D:\\a\\nsis\\x64\\Plugins\\x86-unicode\\System.dll",
  ]) {
    assert.equal(kindOf(path), null, path);
  }
});

test("names what a release is missing", () => {
  assert.deepEqual(missingKinds("app\nmsi\napp\nuninstaller\nsetup\n"), []);
  assert.deepEqual(missingKinds("app\r\nmsi\r\n"), ["uninstaller", "setup"]);
  assert.deepEqual(missingKinds(""), ["app", "uninstaller", "setup", "msi"]);
});

test("Tauri fills in the file for %1", () => {
  const { cmd, args } = tauriConfig("C:\\repo\\scripts\\sign-windows.mjs").bundle.windows.signCommand;
  assert.equal(cmd, "node");
  assert.deepEqual(args, ["C:\\repo\\scripts\\sign-windows.mjs", "sign", "%1"]);
});

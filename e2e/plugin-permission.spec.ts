import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import type { Page } from "@playwright/test";

import { expect, resolveExe, test } from "./fixtures";

test.skip(process.platform !== "win32", "WebView2 (Windows) is the only webview with CDP");

// Installing the plugin where Windows refuses it (#7616, src-tauri/src/elevation.rs). A deny rule
// on a fake game folder stands in for Program Files. Test profiles never show Windows' question:
// PROJECTTRUCKS_E2E_PERMISSION=yes runs the helper process without it, anything else is a "No".

const EVERYONE = "*S-1-1-0";

function protectedGame() {
  const game = mkdtempSync(path.join(tmpdir(), "projecttrucks-protected-ets2-"));
  const bin = path.join(game, "bin", "win_x64");
  mkdirSync(bin, { recursive: true });
  writeFileSync(path.join(bin, "eurotrucks2.exe"), "exe");
  // AD: nobody may make a folder in here, so "plugins" can't be created.
  execFileSync("icacls", [bin, "/deny", `${EVERYONE}:(AD)`]);
  const allow = () => execFileSync("icacls", [bin, "/remove:d", EVERYONE]);
  return {
    game,
    dll: path.join(bin, "plugins", "scs-telemetry.dll"),
    allow,
    remove: () => {
      allow();
      rmSync(game, { recursive: true, force: true });
    },
  };
}

async function openWithFolder(page: Page, game: string) {
  await page.getByRole("link", { name: "Settings", exact: true }).click();
  await page.getByLabel("ETS2 install folder").fill(game);
  await page.getByLabel("ETS2 install folder").blur();
  await expect(page.getByTestId("plugin-badge")).toHaveText("Not installed");
}

test("a No to Windows is said as such, and the file can be copied by hand", async ({ page }) => {
  const folder = protectedGame();
  try {
    await openWithFolder(page, folder.game);
    await page.getByRole("button", { name: "Install plugin" }).click();
    const problem = page.getByTestId("plugin-problem");
    await expect(problem.getByRole("alert")).toContainText("Windows doesn't let ProjectTrucks");
    await expect(problem).not.toContainText("administrator");
    await expect(page.getByTestId("plugin-by-hand")).toHaveCount(0);

    await problem.getByRole("button", { name: "Install with permission" }).click();
    await expect(problem.getByRole("alert")).toHaveText(
      "Windows didn't get your permission, so the plugin wasn't installed.",
    );
    expect(existsSync(folder.dll)).toBe(false);
    await expect(problem.getByRole("button", { name: "Show the plugin file" })).toBeVisible();
    await expect(problem.getByRole("button", { name: "Open the game folder" })).toBeVisible();

    // Copied by hand: "Check again" sees it.
    folder.allow();
    mkdirSync(path.dirname(folder.dll));
    const assets = path.join(import.meta.dirname, "..", "assets", "telemetry-plugin");
    writeFileSync(
      folder.dll,
      readFileSync(path.join(assets, "scs-telemetry", "win_x64", "scs-telemetry.dll")),
    );
    await problem.getByRole("button", { name: "Check again" }).click();
    await expect(page.getByTestId("plugin-badge")).toHaveText("Installed");
    await expect(problem).toHaveCount(0);
  } finally {
    folder.remove();
  }
});

test.describe("with a Yes to Windows", () => {
  test.use({ appEnv: { PROJECTTRUCKS_E2E_PERMISSION: "yes" } });

  test("the helper installs the plugin and the app goes on", async ({ page }) => {
    const folder = protectedGame();
    try {
      await openWithFolder(page, folder.game);
      await page.getByRole("button", { name: "Install plugin" }).click();
      const ask = page.getByRole("button", { name: "Install with permission" });
      await expect(ask).toBeVisible();
      // What the permission does for the helper: it may write here.
      folder.allow();
      await ask.click();
      await expect(page.getByTestId("plugin-badge")).toHaveText("Installed");
      await expect(page.getByTestId("plugin-problem")).toHaveCount(0);
      expect(existsSync(folder.dll)).toBe(true);
    } finally {
      folder.remove();
    }
  });
});

test("the exe loads its DLLs from System32 only", () => {
  // DependentLoadFlags in the PE load configuration, set by build.rs. Without it a DLL dropped
  // next to the exe would run with the helper's administrator rights.
  const exe = readFileSync(resolveExe());
  const pe = exe.readUInt32LE(0x3c);
  const sections = exe.readUInt16LE(pe + 6);
  const optional = pe + 24;
  const table = optional + exe.readUInt16LE(pe + 20);
  expect(exe.readUInt16LE(optional)).toBe(0x20b); // 64-bit
  const loadConfig = exe.readUInt32LE(optional + 112 + 10 * 8);
  let offset = -1;
  for (let i = 0; i < sections; i++) {
    const s = table + i * 40;
    const start = exe.readUInt32LE(s + 12);
    if (loadConfig >= start && loadConfig < start + exe.readUInt32LE(s + 16)) {
      offset = loadConfig - start + exe.readUInt32LE(s + 20);
    }
  }
  expect(offset).toBeGreaterThan(0);
  expect(exe.readUInt16LE(offset + 0x4e)).toBe(0x800);
});

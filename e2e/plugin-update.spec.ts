import { createHash } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import type { Page } from "@playwright/test";

import { expect, launchApp, test } from "./fixtures";

test.skip(process.platform !== "win32", "WebView2 (Windows) is the only webview with CDP");

// A plugin that came with an earlier release is updated without a question (#9285). Test profiles
// only do that for the file named by PROJECTTRUCKS_E2E_OLD_PLUGIN_SHA, never for a real one.

const OLD = "the plugin of an earlier release";
const env = {
  PROJECTTRUCKS_E2E_OLD_PLUGIN_SHA: createHash("sha256").update(OLD).digest("hex"),
};
const bundled = readFileSync(
  path.join(
    import.meta.dirname,
    "../assets/telemetry-plugin/scs-telemetry/win_x64/scs-telemetry.dll",
  ),
);

function fakeGame(plugin: string) {
  const game = mkdtempSync(path.join(tmpdir(), "projecttrucks-update-ets2-"));
  const bin = path.join(game, "bin", "win_x64");
  mkdirSync(path.join(bin, "plugins"), { recursive: true });
  writeFileSync(path.join(bin, "eurotrucks2.exe"), "exe");
  const dll = path.join(bin, "plugins", "scs-telemetry.dll");
  writeFileSync(dll, plugin);
  return { game, dll, remove: () => rmSync(game, { recursive: true, force: true }) };
}

async function setFolder(page: Page, game: string) {
  await page.getByRole("link", { name: "Settings", exact: true }).click();
  await page.getByLabel("ETS2 install folder").fill(game);
  await page.getByLabel("ETS2 install folder").blur();
}

test("an old plugin of ours is replaced without a click, also when the app starts", async ({
  dataDir,
}, testInfo) => {
  const fake = fakeGame(OLD);
  const options = { dataDir, port: 9300 + testInfo.workerIndex, env };
  try {
    const first = await launchApp(options);
    try {
      await setFolder(first.page, fake.game);
      await expect(first.page.getByText("The game plugin was updated.")).toBeVisible();
      expect(readFileSync(fake.dll).equals(bundled)).toBe(true);
      expect(existsSync(`${fake.dll}.bak`)).toBe(false);
      await first.page.getByRole("link", { name: "Dashboard", exact: true }).click();
      await expect(first.page.getByTestId("plugin-prompt")).toHaveCount(0);
      expect(first.errors).toEqual([]);
    } finally {
      await first.close();
    }

    writeFileSync(fake.dll, OLD);
    const second = await launchApp(options);
    try {
      await expect.poll(() => readFileSync(fake.dll).equals(bundled)).toBe(true);
      await expect(second.page.getByTestId("plugin-prompt")).toHaveCount(0);
    } finally {
      await second.close();
    }
  } finally {
    fake.remove();
  }
});

test.describe("while ETS2 runs", () => {
  test.use({ appEnv: { ...env, PROJECTTRUCKS_E2E_GAME_RUNNING: "1" } });

  test("the old plugin stays, and the app doesn't ask either", async ({ page }) => {
    const fake = fakeGame(OLD);
    try {
      await setFolder(page, fake.game);
      await expect(page.getByTestId("plugin-badge")).toHaveText("Outdated");
      await page.getByRole("link", { name: "Dashboard", exact: true }).click();
      await page.waitForTimeout(1_000);
      await expect(page.getByTestId("plugin-prompt")).toHaveCount(0);
      expect(readFileSync(fake.dll, "utf8")).toBe(OLD);
    } finally {
      fake.remove();
    }
  });
});

test.describe("another app's plugin", () => {
  test.use({ appEnv: env });

  test("is never replaced without a question", async ({ page }) => {
    const fake = fakeGame("some other plugin");
    try {
      await setFolder(page, fake.game);
      await expect(page.getByTestId("plugin-badge")).toHaveText("Outdated");
      await page.getByRole("link", { name: "Dashboard", exact: true }).click();
      await expect(page.getByTestId("plugin-prompt")).toContainText("Update live telemetry?");
      expect(readFileSync(fake.dll, "utf8")).toBe("some other plugin");
    } finally {
      fake.remove();
    }
  });
});

import { execFileSync, spawn } from "node:child_process";
import { createHash, generateKeyPairSync, sign } from "node:crypto";
import { appendFileSync, existsSync, readdirSync, readFileSync } from "node:fs";
import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import path from "node:path";
import type { Page } from "@playwright/test";

import { expect, launchApp, resolveExe, test as base, type RunningApp } from "./fixtures";

base.skip(process.platform !== "win32", "WebView2 (Windows) is the only webview with CDP");

// One-click updates (#3354, src-tauri/src/updater.rs). The app only checks a feed in a test
// profile when PROJECTTRUCKS_UPDATE_FEED points at one, so each test serves a fake GitHub
// "latest release" document from Node. Running a real installer is not covered here (it would
// close the app and replace the install); see the PR's manual check.

interface FakeRelease {
  tag: string;
  /** Bytes served as the `_x64-setup.exe`; `null` = the release has no installer asset. */
  installer: Buffer | null;
  /** Overrides the digest the feed publishes (to test a checksum mismatch). */
  digest?: string;
  /** `false` = no `.sig` file; "other key" = signed, but not with the app's key (#7590). */
  signed?: false | "other key";
}

interface GhAsset {
  name: string;
  size: number;
  digest: string | null;
  browser_download_url: string;
}

class FakeFeed {
  release: FakeRelease = { tag: "v99.0.0", installer: Buffer.from("fake installer") };
  feedRequests = 0;
  downloads = 0;
  private server: Server | null = null;
  private readonly key = generateKeyPairSync("ed25519");

  /** What the app needs to use this feed: its address and the key it signs with. */
  get env() {
    return {
      PROJECTTRUCKS_UPDATE_FEED: this.url,
      PROJECTTRUCKS_UPDATE_KEY: this.key.publicKey
        .export({ type: "spki", format: "der" })
        .toString("base64"),
    };
  }

  /** The `.sig` file, made as scripts/sign-update.mjs does. */
  private signature(installer: Buffer) {
    const version = this.release.tag.replace(/^v/, "");
    const sha256 = createHash("sha256").update(installer).digest("hex");
    const message = `project-trucks release file\nname=${this.assetName}\nversion=${version}\nsha256=${sha256}\n`;
    const { privateKey } = this.release.signed === "other key" ? generateKeyPairSync("ed25519") : this.key;
    return sign(null, Buffer.from(message), privateKey).toString("base64");
  }

  get url() {
    return `${this.base}/repos/PunterDigital/project-trucks/releases/latest`;
  }

  private get base() {
    const { port } = this.server!.address() as AddressInfo;
    return `http://127.0.0.1:${port}`;
  }

  get assetName() {
    return `ProjectTrucks_${this.release.tag.replace(/^v/, "")}_x64-setup.exe`;
  }

  async start() {
    this.server = createServer((req, res) => {
      const { release } = this;
      if (req.url?.endsWith("/releases/latest")) {
        this.feedRequests++;
        const assets: GhAsset[] = [
          {
            name: `ProjectTrucks_${release.tag.replace(/^v/, "")}_x64_en-US.msi`,
            size: 3,
            digest: null,
            browser_download_url: `${this.base}/download/app.msi`,
          },
        ];
        if (release.installer) {
          assets.push({
            name: this.assetName,
            size: release.installer.length,
            digest:
              release.digest ??
              `sha256:${createHash("sha256").update(release.installer).digest("hex")}`,
            browser_download_url: `${this.base}/download/${this.assetName}`,
          });
        }
        res.writeHead(200, { "content-type": "application/json" });
        res.end(
          JSON.stringify({
            tag_name: release.tag,
            html_url: `https://github.com/PunterDigital/project-trucks/releases/tag/${release.tag}`,
            draft: false,
            prerelease: false,
            assets,
          }),
        );
      } else if (req.url === `/download/${this.assetName}` && release.installer) {
        this.downloads++;
        res.writeHead(200, { "content-type": "application/octet-stream" });
        res.end(release.installer);
      } else if (
        req.url === `/download/${this.assetName}.sig` &&
        release.installer &&
        release.signed !== false
      ) {
        res.end(this.signature(release.installer));
      } else {
        res.writeHead(404).end();
      }
    });
    await new Promise<void>((resolve) => this.server!.listen(0, "127.0.0.1", resolve));
  }

  async stop() {
    await new Promise<void>((resolve) => this.server?.close(() => resolve()));
  }
}

const test = base.extend<{ feed: FakeFeed; feedRelease: FakeRelease | null }>({
  feedRelease: [null, { option: true }],
  feed: async ({ feedRelease }, use) => {
    const feed = new FakeFeed();
    if (feedRelease) feed.release = feedRelease;
    await feed.start();
    await use(feed);
    await feed.stop();
  },
  appEnv: async ({ feed }, use) => {
    await use(feed.env);
  },
});

async function openSettings(page: Page) {
  await page.getByRole("link", { name: "Settings", exact: true }).click();
  await expect(page.getByRole("heading", { name: "Updates" })).toBeVisible();
}

test.describe("a newer release", () => {
  test("the launch check shows the banner; Later hides it", async ({ page, feed }) => {
    const banner = page.getByTestId("update-banner");
    await expect(banner).toContainText("ProjectTrucks v99.0.0 is available. You have v0.");
    await expect(banner.getByRole("button", { name: "Update to v99.0.0" })).toBeVisible();
    expect(feed.feedRequests).toBe(1);

    await openSettings(page);
    await expect(page.getByLabel("Check for updates")).toBeChecked();
    // Off by default (#4683): nothing downloads by itself.
    await expect(page.getByLabel("Install updates automatically")).not.toBeChecked();
    await expect(page.getByTestId("update-summary")).toHaveText("v99.0.0 is available.");

    // The page doesn't move when the banner comes or goes (#8970).
    const heading = page.getByRole("heading", { name: "Settings", exact: true });
    const withBanner = await heading.boundingBox();
    expect(withBanner).not.toBeNull();
    await banner.getByRole("button", { name: "Later" }).click();
    await expect(banner).toHaveCount(0);
    expect(await heading.boundingBox()).toEqual(withBanner);
    // Nothing was downloaded without a click.
    expect(feed.downloads).toBe(0);
  });

  test.describe("with a bad checksum", () => {
    test.use({
      feedRelease: {
        tag: "v99.0.0",
        installer: Buffer.from("tampered installer"),
        digest: `sha256:${"0".repeat(64)}`,
      },
    });

    test("the download is refused and nothing is run", async ({ page, feed, dataDir }) => {
      const banner = page.getByTestId("update-banner");
      await banner.getByRole("button", { name: "Update to v99.0.0" }).click();
      await expect(banner.getByTestId("update-error")).toHaveText(
        "The download didn't match the release's checksum. Try again.",
      );
      await expect(banner.getByRole("button", { name: "Try again" })).toBeVisible();
      expect(feed.downloads).toBe(1);
      // Only the partial file is left in the test profile's update folder; the app is still up.
      const dir = path.join(dataDir, "data", "update");
      expect(readdirSync(dir)).toEqual([`${feed.assetName}.part`]);
      await expect(page.getByRole("heading", { name: "ProjectTrucks" })).toBeVisible();
    });
  });

  for (const signed of [false, "other key"] as const) {
    test.describe(signed ? "signed with another key" : "without a signature", () => {
      test.use({
        feedRelease: { tag: "v99.0.0", installer: Buffer.from("swapped installer"), signed },
      });

      test("the download is refused and nothing is run (#7590)", async ({ page, feed, dataDir }) => {
        const banner = page.getByTestId("update-banner");
        await banner.getByRole("button", { name: "Update to v99.0.0" }).click();
        await expect(banner.getByTestId("update-error")).toHaveText(
          "The update isn't signed by Punter Digital, so it wasn't installed.",
        );
        expect(feed.downloads).toBe(1);
        const dir = path.join(dataDir, "data", "update");
        expect(readdirSync(dir)).toEqual([`${feed.assetName}.part`]);
        await expect(page.getByRole("heading", { name: "ProjectTrucks" })).toBeVisible();
      });
    });
  }

  test.describe("without an installer asset", () => {
    test.use({ feedRelease: { tag: "v99.0.0", installer: null } });

    test("the banner falls back to the release page", async ({ page }) => {
      const banner = page.getByTestId("update-banner");
      await expect(banner).toContainText("ProjectTrucks v99.0.0 is available.");
      // Not clicked: it would open the real browser.
      await expect(banner.getByRole("button", { name: "Update available" })).toBeVisible();
      await expect(banner.getByRole("button", { name: /^Update to/ })).toHaveCount(0);
    });
  });
});

test.describe("up to date", () => {
  test.use({ feedRelease: { tag: "v0.0.1", installer: Buffer.from("old") } });

  test("no banner; Check now finds a release published later", async ({ page, feed }) => {
    await openSettings(page);
    const summary = page.getByTestId("update-summary");
    await expect(summary).toHaveText("You have the latest version.");
    await expect(page.getByTestId("update-banner")).toHaveCount(0);

    feed.release = { tag: "v99.1.0", installer: Buffer.from("new installer") };
    await page.getByRole("button", { name: "Check now" }).click();
    await expect(summary).toHaveText("v99.1.0 is available.");
    await expect(
      page.getByTestId("update-banner").getByRole("button", { name: "Update to v99.1.0" }),
    ).toBeVisible();
    expect(feed.feedRequests).toBe(2);
  });
});

test("turning checks off is saved, and the next launch doesn't check", async ({
  dataDir,
  feed,
}, testInfo) => {
  const port = 9300 + testInfo.workerIndex;
  const env = feed.env;

  const first = await launchApp({ dataDir, port, env });
  try {
    await expect(first.page.getByTestId("update-banner")).toBeVisible();
    await openSettings(first.page);
    await first.page.getByLabel("Check for updates").click();
    await expect(first.page.getByLabel("Check for updates")).not.toBeChecked();
    expect(first.errors).toEqual([]);
  } finally {
    await first.close();
  }
  expect(feed.feedRequests).toBe(1);

  const second = await launchApp({ dataDir, port, env });
  try {
    await openSettings(second.page);
    await expect(second.page.getByLabel("Check for updates")).not.toBeChecked();
    await expect(second.page.getByTestId("update-summary")).toHaveText("Not checked yet.");
    await expect(second.page.getByTestId("update-banner")).toHaveCount(0);
    expect(feed.feedRequests).toBe(1);

    // Turning it back on checks straight away.
    await second.page.getByLabel("Check for updates").click();
    await expect(second.page.getByTestId("update-banner")).toBeVisible();
    expect(feed.feedRequests).toBe(2);
    expect(second.errors).toEqual([]);
  } finally {
    await second.close();
  }
});

base("a test profile without a feed never checks", async ({ page, dataDir }) => {
  await page.getByRole("link", { name: "Settings", exact: true }).click();
  await expect(page.getByTestId("update-summary")).toHaveText(
    "Update checks are off in test profiles.",
  );
  await expect(page.getByRole("button", { name: "Check now" })).toBeDisabled();
  await expect(page.getByTestId("update-banner")).toHaveCount(0);
  expect(existsSync(path.join(dataDir, "data", "update"))).toBe(false);
});

// "Install updates automatically" (#4683). PROJECTTRUCKS_UPDATE_DRY_RUN makes the app write each
// installer launch to <data dir>/installer-launches.log instead of running it, and
// PROJECTTRUCKS_E2E_GAME_RUNNING stands in for a running ETS2 (test profiles never look at the
// real process list).

function launches(dataDir: string): string[] {
  const log = path.join(dataDir, "data", "installer-launches.log");
  if (!existsSync(log)) return [];
  return readFileSync(log, "utf8").split("\n").filter(Boolean);
}

/** Closes the app like its close button does (WM_CLOSE, no /F), so its exit hook runs. */
async function closeGracefully(app: RunningApp) {
  execFileSync("taskkill", ["/PID", String(app.process.pid)]);
  const code = await Promise.race([
    app.exited,
    new Promise<"timeout">((r) => setTimeout(() => r("timeout"), 20_000)),
  ]);
  expect(code).toBe(0);
}

/** Turns the setting on and waits for the background download to finish. */
async function turnOnAutoInstall(page: Page) {
  await openSettings(page);
  const toggle = page.getByLabel("Install updates automatically");
  await toggle.click();
  await expect(toggle).toBeChecked();
  await expect(page.getByTestId("update-summary")).toHaveText(
    "v99.0.0 is downloaded. It installs when you close ProjectTrucks.",
  );
}

test.describe("install updates automatically", () => {
  test("downloads in the background and installs when the app closes", async ({
    dataDir,
    feed,
  }, testInfo) => {
    const port = 9300 + testInfo.workerIndex;
    const env = { ...feed.env, PROJECTTRUCKS_UPDATE_DRY_RUN: "1" };
    const app = await launchApp({ dataDir, port, env });
    try {
      const { page } = app;
      await expect(page.getByTestId("update-banner")).toBeVisible();
      expect(feed.downloads).toBe(0);
      await turnOnAutoInstall(page);
      const banner = page.getByTestId("update-banner");
      await expect(banner).toContainText(
        "ProjectTrucks v99.0.0 is downloaded. It installs when you close the app.",
      );
      await expect(banner.getByRole("button", { name: "Install now" })).toBeVisible();
      expect(feed.downloads).toBe(1);
      expect(readdirSync(path.join(dataDir, "data", "update")).sort()).toEqual(
        [feed.assetName, "pending.json"].sort(),
      );
      // Nothing is installed while the app is open.
      expect(launches(dataDir)).toEqual([]);
      expect(app.errors).toEqual([]);
      await closeGracefully(app);
    } finally {
      await app.close();
    }
    // Closing installs it and reopens the app on the new version (/R, #4855).
    expect(launches(dataDir)).toEqual([`${feed.assetName} /P /R /UPDATE`]);
  });

  test("waits while ETS2 runs, then installs on the next launch before the window opens", async ({
    dataDir,
    feed,
  }, testInfo) => {
    const port = 9300 + testInfo.workerIndex;
    const env = { ...feed.env, PROJECTTRUCKS_UPDATE_DRY_RUN: "1" };
    const first = await launchApp({
      dataDir,
      port,
      env: { ...env, PROJECTTRUCKS_E2E_GAME_RUNNING: "1" },
    });
    try {
      await turnOnAutoInstall(first.page);
      expect(first.errors).toEqual([]);
      await closeGracefully(first);
    } finally {
      await first.close();
    }
    // ETS2 was running: nothing installed on close.
    expect(launches(dataDir)).toEqual([]);
    expect(feed.feedRequests).toBe(1);

    // Next launch, game closed: the app asks the feed once whether the release still publishes
    // that installer and digest (#5614), then the installer starts (relaunching the app
    // afterwards) and the app exits before it opens its window.
    const second = spawn(resolveExe(), [], {
      env: {
        ...process.env,
        ...env,
        PROJECTTRUCKS_DATA_DIR: path.join(dataDir, "data"),
        PROJECTTRUCKS_E2E_CDP_PORT: String(port),
      },
      stdio: "inherit",
    });
    const code = await Promise.race([
      new Promise<number | null>((r) => second.once("exit", (c) => r(c))),
      new Promise<"timeout">((r) => setTimeout(() => r("timeout"), 30_000)),
    ]);
    if (code === "timeout") second.kill();
    expect(code).toBe(0);
    expect(launches(dataDir)).toEqual([`${feed.assetName} /P /R /UPDATE`]);
    expect(feed.feedRequests).toBe(2);
    expect(feed.downloads).toBe(1);
  });

  test("a download the feed no longer vouches for is not installed at launch (#5614)", async ({
    dataDir,
    feed,
  }, testInfo) => {
    const port = 9300 + testInfo.workerIndex;
    const env = { ...feed.env, PROJECTTRUCKS_UPDATE_DRY_RUN: "1" };
    const first = await launchApp({
      dataDir,
      port,
      env: { ...env, PROJECTTRUCKS_E2E_GAME_RUNNING: "1" },
    });
    try {
      await turnOnAutoInstall(first.page);
      await closeGracefully(first);
    } finally {
      await first.close();
    }
    expect(launches(dataDir)).toEqual([]);

    // The release's published digest changed since the download (pending.json and the file on
    // disk still agree with each other): the launch doesn't install, the app opens as usual.
    feed.release = { ...feed.release, digest: `sha256:${"1".repeat(64)}` };
    const second = await launchApp({ dataDir, port, env });
    try {
      await expect(second.page.getByRole("link", { name: "Settings", exact: true })).toBeVisible();
      expect(feed.feedRequests).toBeGreaterThanOrEqual(2);
      expect(launches(dataDir)).toEqual([]);
      // And it says why (#7611).
      const notice = second.page.getByTestId("update-notice");
      await expect(notice).toContainText(
        "The update to v99.0.0 wasn't installed: the release no longer offers the downloaded file.",
      );
      await notice.getByRole("button", { name: "OK" }).click();
      await expect(notice).toHaveCount(0);
    } finally {
      await second.close();
    }
    expect(launches(dataDir)).toEqual([]);
  });

  test("a download changed on disk is refused on close; the next launch says so (#7611)", async ({
    dataDir,
    feed,
  }, testInfo) => {
    const port = 9300 + testInfo.workerIndex;
    const env = { ...feed.env, PROJECTTRUCKS_UPDATE_DRY_RUN: "1" };
    const first = await launchApp({ dataDir, port, env });
    try {
      await turnOnAutoInstall(first.page);
      appendFileSync(path.join(dataDir, "data", "update", feed.assetName), "tampered");
      await closeGracefully(first);
    } finally {
      await first.close();
    }
    expect(launches(dataDir)).toEqual([]);

    const second = await launchApp({ dataDir, port, env });
    try {
      await expect(second.page.getByTestId("update-notice")).toContainText(
        "The update to v99.0.0 wasn't installed: the downloaded file was changed or removed on this PC",
      );
      const log = readFileSync(path.join(dataDir, "data", "logs", "projecttrucks.log"), "utf8");
      expect(log).toContain("refused the update on exit");
    } finally {
      await second.close();
    }
    // Told once: nothing is left to tell on the launch after that.
    expect(existsSync(path.join(dataDir, "data", "update-refused.json"))).toBe(false);
  });

  test("nothing installs while the app runs as administrator (#7616)", async ({
    dataDir,
    feed,
  }, testInfo) => {
    const port = 9300 + testInfo.workerIndex;
    const env = {
      ...feed.env,
      PROJECTTRUCKS_UPDATE_DRY_RUN: "1",
      PROJECTTRUCKS_E2E_ELEVATED: "1",
    };
    const app = await launchApp({ dataDir, port, env });
    try {
      const banner = app.page.getByTestId("update-banner");
      await banner.getByRole("button", { name: "Update to v99.0.0" }).click();
      await expect(banner.getByTestId("update-error")).toContainText(
        "ProjectTrucks is running as administrator, so it doesn't install updates.",
      );
      expect(feed.downloads).toBe(0);

      // A background download stays ready, and closing doesn't install it either.
      await turnOnAutoInstall(app.page);
      await banner.getByRole("button", { name: /Install now|Try again/ }).click();
      await expect(banner.getByTestId("update-error")).toContainText("running as administrator");
      await expect(app.page.getByTestId("update-summary")).toContainText("is downloaded");
      await closeGracefully(app);
    } finally {
      await app.close();
    }
    expect(launches(dataDir)).toEqual([]);
    expect(existsSync(path.join(dataDir, "data", "update", feed.assetName))).toBe(true);
  });
});

import path from "node:path";
import { DatabaseSync } from "node:sqlite";

import { expect, test } from "./fixtures";

test.skip(process.platform !== "win32", "WebView2 (Windows) is the only webview with CDP");

// A delivery that finishes while the database can't be written (#7619). The test holds SQLite's
// write lock from Node during the replayed delivery: the app must say that it isn't saved yet,
// keep it, and write it once (with nobody clicking anything) when the lock is gone.

const job = {
  income: 9000,
  deadline: null,
  sourceCity: "Calais",
  destinationCity: "Lyon",
  sourceCompany: "Tradeaux",
  destinationCompany: "Kaarfor",
  cargoId: "wine",
  cargoName: "Wine",
  cargoMassKg: 18000,
};

const samples: { t: number; snapshot: unknown }[] = [];
const push = (odometerKm: number, speedKmh: number, hauling: boolean) => {
  const t = samples.length * 60;
  samples.push({
    t,
    snapshot: {
      tick: 0,
      paused: false,
      gameTime: new Date(Date.UTC(2026, 0, 2, 8, 0, 0) + t * 1000).toISOString().slice(0, 19),
      pluginRevision: 12,
      gameVersion: [1, 58],
      truck: {
        make: "Volvo",
        makeId: "volvo",
        model: "FH4",
        speedKmh,
        odometerKm,
        engineEnabled: true,
        trailerAttached: hauling,
        position: [odometerKm * 1000, 0, 0],
        fuelLitres: 300,
        fuelCapacityLitres: 600,
        wearChassis: 0,
        wearTrailer: 0,
      },
      job: hauling ? job : null,
    },
  });
};
push(1000, 0, false);
// About 10 s of driving, so the lock is held well before the delivery.
for (let i = 1; i <= 25; i++) push(1000 + i * 1.2, 72, true);
push(1030, 20, false); // delivered: the job is gone

test.use({ replay: { samples } });

test("a delivery that can't be saved is kept, and saved when the database works again", async ({
  page,
  dataDir,
}) => {
  test.setTimeout(120_000);
  await page.getByRole("link", { name: "Settings", exact: true }).click();
  await page.getByLabel("Record drives and deliveries from ETS2 automatically").click();
  await expect(page.getByTestId("auto-capture-pill")).toHaveAttribute("data-capture", "on");
  await page.getByRole("link", { name: "Dashboard", exact: true }).click();
  await expect(page.getByTestId("job-in-progress")).toBeVisible({ timeout: 15_000 });

  const banner = page.getByTestId("unsaved-banner");
  await expect(banner).toHaveCount(0);
  const db = new DatabaseSync(path.join(dataDir, "data", "projecttrucks.db"));
  try {
    db.exec("PRAGMA busy_timeout = 5000");
    // The app saves the running job again one tick after it starts, once it has a fuel reading.
    // Locked after that, nothing changes until the delivery.
    const saved = db.prepare("SELECT value FROM settings WHERE key = 'telemetry_active_job'");
    await expect
      .poll(() => {
        const row = saved.get() as { value: string } | undefined;
        return row ? (JSON.parse(row.value) as { wear: { tracked: boolean } }).wear.tracked : false;
      })
      .toBe(true);
    db.exec("BEGIN IMMEDIATE");
    await expect(banner).toContainText("Your finished delivery isn't saved yet.", {
      timeout: 45_000,
    });
    await page.getByRole("link", { name: "Jobs", exact: true }).click();
    const empty = page.getByTestId("empty-state");
    await expect(empty).toBeVisible();
    // The warning is at the top of the window and nothing lies over it, other banners included.
    const top = (await banner.boundingBox())!;
    expect(top.y).toBe(0);
    await expect(page.getByTestId("plugin-prompt")).toBeVisible();
    await banner.getByRole("alert").click({ trial: true });
    // It pushes nothing down (#8970): the page starts where the header ends.
    const header = (await page.locator("header").boundingBox())!;
    expect((await page.locator("main").boundingBox())!.y).toBe(header.y + header.height);
    // A page that opens later asks for the warning itself.
    await page.reload();
    await expect(banner).toBeVisible();
    db.exec("COMMIT");

    await expect(banner).toHaveCount(0, { timeout: 30_000 });
    await expect(page.getByRole("row").filter({ hasText: "Lyon" })).toHaveCount(1);
    const { n } = db.prepare("SELECT COUNT(*) AS n FROM jobs").get() as { n: number };
    expect(n).toBe(1);
  } finally {
    db.close();
  }
});

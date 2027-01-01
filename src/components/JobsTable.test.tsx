import { renderToStaticMarkup } from "react-dom/server";
import { expect, test, vi } from "vitest";

import type { Job } from "@/types";

import { JobsTable } from "./JobsTable";

vi.mock("@/lib/hub", async (original) => ({
  ...(await original<typeof import("@/lib/hub")>()),
  useJobHubStates: () => new Map(),
}));

function job(overrides: Partial<Job>): Job {
  return {
    id: "1",
    sessionId: null,
    truckMake: "Scania",
    truckModel: "S 730",
    sourceCity: "Helsinki",
    sourceCompany: "Tradeaux",
    destCity: "Venezia",
    destCompany: "Kaarfor",
    cargoId: "apples",
    cargoName: "Apples",
    cargoMassKg: 18000,
    declaredIncome: 5000,
    distanceKm: 100,
    durationSec: 3600,
    gameDurationMin: null,
    avgSpeedKmh: 60,
    fuelUsedL: null,
    damageDelta: null,
    startedAt: "2026-12-31T10:00:00Z",
    completedAt: "2026-12-31T11:00:00Z",
    status: "DELIVERED",
    source: "TELEMETRY",
    flagged: false,
    flagReason: null,
    notes: null,
    gameRevenue: null,
    earnedXp: null,
    cargoDamage: null,
    gameDistanceKm: null,
    autoPark: null,
    autoLoad: null,
    cancelPenalty: null,
    ...overrides,
  };
}

// #8781: the list showed the offered income while the totals and the Hub used what the game paid.
test("a job's income is what the game paid, else what was offered", () => {
  const html = renderToStaticMarkup(
    <JobsTable
      jobs={[
        job({ id: "1", declaredIncome: 114_978, gameRevenue: 92_927 }),
        job({ id: "2", declaredIncome: 11_322, gameRevenue: 10_651 }),
        job({ id: "3", declaredIncome: 4_250, gameRevenue: null }),
        job({ id: "4", declaredIncome: 7_000, gameRevenue: 0 }),
      ]}
      onOpen={() => {}}
    />,
  );
  expect(html.match(/[\d,]+ €/g)).toEqual(["92,927 €", "10,651 €", "4,250 €", "0 €"]);
});

// #8911: nothing is paid for a cancelled job, and the totals leave it out.
test("a cancelled job has a dash for its income", () => {
  const html = renderToStaticMarkup(
    <JobsTable
      jobs={[
        job({ id: "1", declaredIncome: 9_999, status: "CANCELLED", cancelPenalty: 1_200 }),
        job({ id: "2", declaredIncome: 4_250, status: "LATE" }),
      ]}
      onOpen={() => {}}
    />,
  );
  expect(html.match(/[\d,]+ €|—/g)).toEqual(["—", "4,250 €"]);
});

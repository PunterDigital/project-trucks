// @vitest-environment jsdom
// The answer to a button and the `hub:status` event travel separately, so an answer that was made
// before the sync finished can arrive after the newer event (#8962).
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { MemoryRouter } from "react-router-dom";
import { afterEach, beforeEach, expect, test, vi } from "vitest";

import type { HubStatus } from "@/types";

import { HubSettings } from "./HubSettings";

const h = vi.hoisted(() => ({
  event: undefined as unknown as (e: { payload: unknown }) => void,
  answer: undefined as unknown as (status: unknown) => void,
  first: {} as unknown,
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: (_name: string, cb: (e: { payload: unknown }) => void) => {
    h.event = cb;
    return Promise.resolve(() => {});
  },
}));

vi.mock("@/lib/api", () => ({
  api: {
    getHubStatus: () => Promise.resolve(h.first),
    hubSyncHistory: () => new Promise((resolve) => (h.answer = resolve)),
  },
}));

declare global {
  var IS_REACT_ACT_ENVIRONMENT: boolean | undefined;
}

const status = (revision: number, counts: Partial<HubStatus>): HubStatus => ({
  revision,
  hubUrl: "https://hub",
  linked: true,
  account: { name: "Erin", username: "erin", profileUrl: "https://hub/drivers/erin" },
  linking: null,
  pending: 0,
  failed: 0,
  synced: 0,
  history: 0,
  lastSyncAt: null,
  lastError: null,
  waiting: null,
  ...counts,
});

let container: HTMLDivElement;
let root: Root;

beforeEach(() => {
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});

afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
});

test("an older answer never replaces a newer status", async () => {
  h.first = status(1, { synced: 1, history: 1 });
  await act(async () => {
    root.render(
      <MemoryRouter>
        <HubSettings />
      </MemoryRouter>,
    );
  });
  const summary = () =>
    container.querySelector('[data-testid="hub-sync-summary"]')?.textContent ?? "";
  expect(summary()).toContain("1 job on the Hub");

  const button = [...container.querySelectorAll("button")].find((b) =>
    b.textContent?.startsWith("Sync history"),
  );
  await act(async () => button!.click());

  // The job is queued (2), and synced (3) before the button's own answer is in.
  await act(async () => h.event({ payload: status(3, { synced: 2 }) }));
  expect(summary()).toContain("2 jobs on the Hub");
  await act(async () => h.answer(status(2, { synced: 1, pending: 1 })));
  expect(summary()).toContain("2 jobs on the Hub");
  expect(summary()).not.toContain("waiting to sync");

  // A newer one still shows.
  await act(async () => h.event({ payload: status(4, { synced: 3 }) }));
  expect(summary()).toContain("3 jobs on the Hub");
});

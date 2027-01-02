// @vitest-environment jsdom
// Updating a plugin of an earlier release without a question (#9285).
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { MemoryRouter } from "react-router-dom";
import { afterEach, beforeEach, expect, test, vi } from "vitest";

import { loadSettings } from "@/lib/settings";
import type { PluginAutoUpdate, PluginState } from "@/types";

import { GAME_CLOSED_CHECK_MS, PluginPrompt } from "./PluginPrompt";

const h = vi.hoisted(() => ({
  state: "outdated" as string,
  dismissed: null as string | null,
  /** What the app answers, one after the other; an update also changes the state. */
  answers: [] as (string | Error)[],
  asked: 0,
  toastSuccess: vi.fn(),
}));

vi.mock("sonner", () => ({ toast: { error: () => {}, success: h.toastSuccess } }));
vi.mock("@/lib/theme", () => ({ applyTheme: () => {} }));
vi.mock("@/lib/api", () => ({
  api: {
    getSettings: () =>
      Promise.resolve({ ets2InstallPath: "C:\\ets2", pluginPromptDismissed: h.dismissed }),
    telemetryPluginStatus: () =>
      Promise.resolve({ state: h.state, pluginPath: "x", bundledSha: "new" }),
    autoUpdateTelemetryPlugin: () => {
      h.asked++;
      const answer = h.answers.shift();
      if (answer === undefined || answer instanceof Error) return Promise.reject(answer);
      if (answer === "updated") h.state = "installed";
      return Promise.resolve(answer);
    },
  },
}));

declare global {
  var IS_REACT_ACT_ENVIRONMENT: boolean | undefined;
}

let container: HTMLDivElement;
let root: Root;

const bar = () => container.querySelector('[data-testid="plugin-prompt"]');

const open = async (
  state: PluginState,
  answers: (PluginAutoUpdate | Error)[],
  dismissed: string | null = null,
) => {
  Object.assign(h, { state, answers: [...answers], dismissed });
  await act(async () => {
    await loadSettings();
    root.render(
      <MemoryRouter>
        <PluginPrompt />
      </MemoryRouter>,
    );
  });
};

beforeEach(() => {
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  vi.useFakeTimers();
  h.asked = 0;
  h.toastSuccess.mockClear();
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});

afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  vi.useRealTimers();
});

test("an old plugin of ours is updated and said so, also after Not now to an older one", async () => {
  await open("outdated", ["updated"], "older");
  expect(h.toastSuccess).toHaveBeenCalledExactlyOnceWith("The game plugin was updated.");
  expect(bar()).toBeNull();
});

test("while the game runs nothing is asked, and it tries again until the game is closed", async () => {
  await open("outdated", ["gameRunning", "gameRunning", "updated"]);
  expect(h.asked).toBe(1);
  expect(bar()).toBeNull();

  await act(() => vi.advanceTimersByTimeAsync(GAME_CLOSED_CHECK_MS));
  expect(h.asked).toBe(2);
  expect(h.toastSuccess).not.toHaveBeenCalled();

  await act(() => vi.advanceTimersByTimeAsync(GAME_CLOSED_CHECK_MS));
  expect(h.toastSuccess).toHaveBeenCalledOnce();

  await act(() => vi.advanceTimersByTimeAsync(GAME_CLOSED_CHECK_MS * 3));
  expect(h.asked).toBe(3);
});

test("the bar asks when the app may not or could not replace the file", async () => {
  await open("outdated", ["ask"]);
  expect(bar()?.textContent).toContain("Update live telemetry?");
  expect(h.toastSuccess).not.toHaveBeenCalled();
});

test("the bar asks when the update itself breaks", async () => {
  await open("outdated", [new Error("no answer")]);
  expect(bar()?.textContent).toContain("Update live telemetry?");
});

test("a missing plugin is only offered", async () => {
  await open("notInstalled", []);
  expect(h.asked).toBe(0);
  expect(bar()?.textContent).toContain("Set up live telemetry?");
});

test("Not now to this very plugin stays a no", async () => {
  await open("outdated", ["updated"], "new");
  expect(h.asked).toBe(0);
  expect(bar()).toBeNull();
});

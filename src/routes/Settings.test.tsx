// @vitest-environment jsdom
// The ETS2 folder field while its save is still running (#8975).
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { MemoryRouter } from "react-router-dom";
import { afterEach, beforeEach, expect, test, vi } from "vitest";

import { loadSettings } from "@/lib/settings";
import type { Settings as AppSettings, SettingsPatch } from "@/types";

import { Settings } from "./Settings";

interface Save {
  patch: SettingsPatch;
  /** Answer like the app does: the change is stored and the whole row comes back. */
  ok: () => void;
  fail: (reason: string) => void;
}

const h = vi.hoisted(() => ({
  saved: {} as unknown,
  saves: [] as unknown[],
  found: null as string | null,
  toastError: vi.fn(),
}));
const saves = h.saves as Save[];

vi.mock("@tauri-apps/api/event", () => ({ listen: () => Promise.resolve(() => {}) }));
vi.mock("@/components/HubSettings", () => ({ HubSettings: () => null }));
vi.mock("@/lib/theme", () => ({ applyTheme: () => {} }));
vi.mock("sonner", () => ({
  toast: { error: h.toastError, info: () => {}, success: () => {} },
}));
vi.mock("@/lib/api", () => ({
  api: new Proxy(
    {
      getSettings: () => Promise.resolve(h.saved),
      detectEts2: () => Promise.resolve(h.found),
      updateSettings: (patch: object) =>
        new Promise((resolve, reject) =>
          h.saves.push({
            patch,
            ok: () => resolve((h.saved = { ...(h.saved as object), ...patch })),
            fail: reject,
          }),
        ),
    } as Record<string, unknown>,
    // Everything else the page asks for on its way up never answers.
    { get: (known, name: string) => known[name] ?? (() => new Promise(() => {})) },
  ),
}));

declare global {
  var IS_REACT_ACT_ENVIRONMENT: boolean | undefined;
}

let container: HTMLDivElement;
let root: Root;

const field = () =>
  container.querySelector<HTMLInputElement>('input[aria-label="ETS2 install folder"]')!;

/** What typing does to a field React controls. */
const type = (text: string) =>
  act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field(), text);
    field().dispatchEvent(new Event("input", { bubbles: true }));
  });
const leave = () =>
  act(async () => {
    field().dispatchEvent(new FocusEvent("focusout", { bubbles: true }));
  });
const answer = (reply: () => void) => act(async () => reply());

beforeEach(async () => {
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  h.saved = {
    autoCapture: false,
    ets2InstallPath: "C:\\old",
    units: "km",
    theme: "system",
    checkUpdates: false,
    autoInstallUpdates: false,
    pluginPromptDismissed: null,
  } as unknown as AppSettings;
  saves.length = 0;
  h.found = null;
  h.toastError.mockClear();
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
  await act(async () => {
    await loadSettings();
    root.render(
      <MemoryRouter>
        <Settings />
      </MemoryRouter>,
    );
  });
  expect(field().value).toBe("C:\\old");
});

afterEach(async () => {
  // Saves go out one at a time: one left without an answer would hold up the next test.
  for (let i = 0; i < saves.length; i++) await answer(saves[i].ok);
  await act(async () => root.unmount());
  container.remove();
});

test("the folder that was typed stays in the field while it is being saved", async () => {
  await type("C:\\new");
  await leave();
  expect(saves.map((s) => s.patch)).toEqual([{ ets2InstallPath: "C:\\new" }]);
  expect(field().value).toBe("C:\\new");
  await answer(saves[0].ok);
  expect(field().value).toBe("C:\\new");
});

test("a save that finishes leaves what was typed since alone", async () => {
  await type("C:\\one");
  await leave();
  await type("C:\\two");
  await answer(saves[0].ok);
  expect(field().value).toBe("C:\\two");
  await leave();
  await answer(saves[1].ok);
  expect(field().value).toBe("C:\\two");
  expect(h.saved).toMatchObject({ ets2InstallPath: "C:\\two" });
});

test("going back to the old folder while the new one is being saved is saved too", async () => {
  await type("C:\\new");
  await leave();
  await type("C:\\old");
  await leave();
  await answer(saves[0].ok);
  expect(field().value).toBe("C:\\old");
  await answer(saves[1].ok);
  expect(field().value).toBe("C:\\old");
  expect(h.saved).toMatchObject({ ets2InstallPath: "C:\\old" });
});

test("leaving the field twice saves once", async () => {
  await type("C:\\new");
  await leave();
  await leave();
  await answer(saves[0].ok);
  expect(saves).toHaveLength(1);
});

test("after a failed save the message shows and the field has the folder that is saved", async () => {
  await type("\\\\server\\ets2");
  await leave();
  await answer(() => saves[0].fail("not on a drive"));
  expect(h.toastError).toHaveBeenCalledWith("Could not save settings: not on a drive");
  expect(field().value).toBe("C:\\old");
});

test("a folder found by Detect shows while it is being saved", async () => {
  h.found = "D:\\Steam\\ETS2";
  const detect = [...container.querySelectorAll("button")].find((b) => b.textContent === "Detect");
  await act(async () => detect!.click());
  expect(field().value).toBe("D:\\Steam\\ETS2");
  await answer(saves[0].ok);
  expect(field().value).toBe("D:\\Steam\\ETS2");
});

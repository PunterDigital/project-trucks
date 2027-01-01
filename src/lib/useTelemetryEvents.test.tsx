// @vitest-environment jsdom
import { act, useEffect } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";

import { useCaptureRefresh } from "./useTelemetryEvents";

const bridge = vi.hoisted(() => ({
  handlers: new Map<string, Set<() => void>>(),
  /** Registrations the app side hasn't confirmed yet. */
  waiting: [] as (() => void)[],
}));

// Like Tauri: an event only reaches a listener whose registration has gone through.
vi.mock("@tauri-apps/api/event", () => ({
  listen: (name: string, handler: () => void) =>
    new Promise<() => void>((resolve) => {
      bridge.waiting.push(() => {
        const handlers = bridge.handlers.get(name) ?? new Set();
        bridge.handlers.set(name, handlers.add(handler));
        resolve(() => handlers.delete(handler));
      });
    }),
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let saved = 0;
const save = () => {
  saved += 1;
  bridge.handlers.get("job:created")?.forEach((handler) => handler());
};
const registered = () => bridge.waiting.splice(0).forEach((confirm) => confirm());

it("a page never misses a job that is written while it opens (#8937)", async () => {
  let shown = -1;
  function Page() {
    const captured = useCaptureRefresh();
    useEffect(() => {
      shown = saved;
    }, [captured]);
    return null;
  }
  const open = async () => {
    const root = createRoot(document.createElement("div"));
    await act(async () => root.render(<Page />));
    return root;
  };

  // The app's first page: it has loaded, the listener isn't there yet.
  const first = await open();
  expect(shown).toBe(0);
  await act(async () => save());
  await act(async () => registered());
  expect(shown).toBe(1);

  // While it is open.
  await act(async () => save());
  expect(shown).toBe(2);

  // A later page, before anything it registers itself has gone through.
  await act(async () => first.unmount());
  const second = await open();
  await act(async () => save());
  expect(shown).toBe(3);
  await act(async () => second.unmount());
});

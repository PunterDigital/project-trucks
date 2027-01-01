// Events the Rust telemetry task emits (src-tauri/src/telemetry/runner.rs).

import { useEffect, useState, useSyncExternalStore } from "react";
import { listen } from "@tauri-apps/api/event";

import { api } from "@/lib/api";
import type { CurrentJob } from "@/types";

/** Telemetry connection / driving status, as sent in `telemetry:status`. */
export type TelemetryStatus =
  | "not_connected"
  | "parked"
  | "free_roam"
  | "delivery";

// One count for the whole app, listened to from the first page on. A listener per page would leave
// a gap: the page asks for its rows at once, but is only listening a moment later, and a job
// written in between stayed off the list until the next event (#8937).
let captureCount = 0;
let captureStarted = false;
const captureListeners = new Set<() => void>();

function captured() {
  captureCount += 1;
  captureListeners.forEach((l) => l());
}

function startCapture() {
  if (captureStarted) return;
  captureStarted = true;
  Promise.all(["session:created", "job:created"].map((name) => listen(name, captured)))
    // The first page may have loaded before this: let it look once more.
    .then(captured)
    .catch(() => {
      // No event bridge (plain browser): nothing to refresh from.
    });
}

function subscribeCapture(listener: () => void) {
  startCapture();
  captureListeners.add(listener);
  return () => {
    captureListeners.delete(listener);
  };
}

/**
 * A counter that goes up whenever auto-capture writes a session or a job.
 * Put it in a data-loading effect's dependencies to refetch when rows appear.
 */
export function useCaptureRefresh(): number {
  return useSyncExternalStore(subscribeCapture, () => captureCount);
}

/** Latest `telemetry:status` (asks for the current one on mount). */
export function useTelemetryStatus(): TelemetryStatus {
  const [status, setStatus] = useState<TelemetryStatus>("not_connected");

  useEffect(() => {
    let cancelled = false;
    let off: (() => void) | undefined;
    listen<TelemetryStatus>("telemetry:status", (e) => setStatus(e.payload))
      .then((fn) => {
        if (cancelled) fn();
        else off = fn;
      })
      .catch(() => {});
    api
      .getTelemetryStatus()
      .then((s) => {
        if (!cancelled) setStatus(s);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
      off?.();
    };
  }, []);

  return status;
}

/** Latest `telemetry:job` (the job in progress, or null); asks for the current one on mount. */
export function useCurrentJob(): CurrentJob | null {
  const [job, setJob] = useState<CurrentJob | null>(null);

  useEffect(() => {
    let cancelled = false;
    let off: (() => void) | undefined;
    // An event that arrives before the first answer wins over that (older) answer.
    let heard = false;
    listen<CurrentJob | null>("telemetry:job", (e) => {
      heard = true;
      setJob(e.payload);
    })
      .then((fn) => {
        if (cancelled) fn();
        else off = fn;
      })
      .catch(() => {});
    api
      .getCurrentJob()
      .then((j) => {
        if (!cancelled && !heard) setJob(j);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
      off?.();
    };
  }, []);

  return job;
}

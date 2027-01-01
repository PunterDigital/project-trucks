import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { TriangleAlert } from "lucide-react";
import { toast } from "sonner";

import { api } from "@/lib/api";
import type { Unsaved } from "@/types";

/** The warning for what is waiting, or null when everything is saved. */
export function unsavedMessage({ deliveries, other }: Unsaved): string | null {
  if (deliveries === 0 && other === 0) return null;
  const what =
    deliveries === 0
      ? "Your last drive isn't saved yet."
      : deliveries === 1
        ? "Your finished delivery isn't saved yet."
        : `${deliveries} finished deliveries aren't saved yet.`;
  return (
    `${what} ProjectTrucks can't write to its database and keeps trying. ` +
    "Keep the app open, and check that the drive isn't full."
  );
}

/**
 * Shown while auto-capture can't write to the database (#7619). It can't be dismissed: closing
 * the app now loses the delivery. It goes away by itself once everything is saved. It lies over the
 * header, where it stands out whatever else shows, and doesn't push the page down (#8970).
 */
export function UnsavedBanner() {
  const [unsaved, setUnsaved] = useState<Unsaved | null>(null);

  useEffect(() => {
    let cancelled = false;
    const unlisten: Array<() => void> = [];
    const keep = (off: () => void) => {
      if (cancelled) off();
      else unlisten.push(off);
    };
    // An event that arrives before the first answer wins over that (older) answer.
    let heard = false;
    listen<Unsaved>("telemetry:unsaved", (e) => {
      heard = true;
      setUnsaved(e.payload);
    })
      .then(keep)
      .catch(() => {});
    listen<number>("telemetry:refused", (e) => {
      toast.error(
        e.payload === 1
          ? "A finished delivery could not be saved. You can add it by hand under Jobs."
          : `${e.payload} finished deliveries could not be saved. You can add them by hand under Jobs.`,
        { duration: Infinity },
      );
    })
      .then(keep)
      .catch(() => {});
    api
      .getUnsaved()
      .then((u) => {
        if (!cancelled && !heard) setUnsaved(u);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
      unlisten.forEach((off) => off());
    };
  }, []);

  const message = unsaved && unsavedMessage(unsaved);
  if (!message) return null;
  return (
    <section
      className="absolute inset-x-0 top-0 z-20 flex min-h-full items-center gap-2 bg-red-700 px-4 py-2 text-white"
      aria-label="Not saved yet"
      data-testid="unsaved-banner"
    >
      <TriangleAlert className="size-4 shrink-0" aria-hidden />
      <p className="text-sm font-medium" role="alert">
        {message}
      </p>
    </section>
  );
}

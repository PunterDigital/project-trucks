import { toast } from "sonner";

import { Button } from "@/components/ui/button";
import { api } from "@/lib/api";
import type { PluginInstallError } from "@/types";

/** What a failed plugin install threw: the app's own answer, or anything else as plain text. */
export function toPluginInstallError(e: unknown): PluginInstallError {
  if (typeof e === "object" && e !== null && "kind" in e && "message" in e) {
    return e as PluginInstallError;
  }
  return { kind: "other", message: String(e) };
}

/**
 * Why the plugin wasn't installed, and the way on that fits (#7616): Windows refused → ask it
 * for permission for this one copy; that didn't work either → how to copy the file by hand.
 */
export function PluginInstallProblem({
  problem,
  busy,
  onInstallWithPermission,
  onCheckAgain,
}: {
  problem: PluginInstallError;
  busy: boolean;
  onInstallWithPermission: () => void;
  onCheckAgain: () => void;
}) {
  const byHand = problem.kind === "declined" || problem.kind === "failed";
  const canAsk = problem.kind === "denied" || byHand;

  const open = async (target: "plugin" | "game") => {
    try {
      await api.openPluginFolder(target);
    } catch (e) {
      toast.error(`Could not open the folder: ${String(e)}`);
    }
  };

  return (
    <div className="space-y-3 text-sm" data-testid="plugin-problem">
      <p className="text-destructive" role="alert" data-testid="plugin-error">
        {problem.message}
      </p>
      {problem.kind === "denied" && (
        <p className="text-muted-foreground">
          The game is in a folder that needs your permission. Windows asks once, for this one file.
        </p>
      )}
      {canAsk && (
        <Button type="button" onClick={onInstallWithPermission} disabled={busy}>
          {byHand ? "Ask again" : "Install with permission"}
        </Button>
      )}
      {byHand && (
        <div className="space-y-2" data-testid="plugin-by-hand">
          <p>You can also copy the file yourself:</p>
          <ol className="list-decimal space-y-1 pl-5 text-muted-foreground">
            <li>Close ETS2.</li>
            <li>Show the plugin file and copy scs-telemetry.dll.</li>
            <li>
              Open the game folder and paste it into bin\win_x64\plugins. Make the plugins folder if
              it isn't there.
            </li>
          </ol>
          <div className="flex flex-wrap gap-2">
            <Button type="button" variant="outline" onClick={() => open("plugin")}>
              Show the plugin file
            </Button>
            <Button type="button" variant="outline" onClick={() => open("game")}>
              Open the game folder
            </Button>
            <Button type="button" variant="outline" onClick={onCheckAgain}>
              Check again
            </Button>
          </div>
        </div>
      )}
    </div>
  );
}

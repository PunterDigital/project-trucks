import { useEffect, useRef, useState } from "react";
import { toast } from "sonner";

import { HubSettings } from "@/components/HubSettings";
import { PluginInstallProblem, toPluginInstallError } from "@/components/PluginInstallProblem";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { SettingsSkeleton } from "@/components/Skeletons";
import { api } from "@/lib/api";
import { updateSettings, useSettings } from "@/lib/settings";
import { publishUpdateStatus, updateSummary, useUpdateStatus } from "@/lib/updates";
import { useTelemetryStatus, type TelemetryStatus } from "@/lib/useTelemetryEvents";
import type {
  PluginInstallError,
  PluginState,
  PluginStatus,
  SettingsPatch,
  Theme,
} from "@/types";

const STATUS_LABEL: Record<TelemetryStatus, string> = {
  not_connected: "Not connected",
  parked: "Connected, parked",
  free_roam: "Connected, free roam",
  delivery: "Connected, on a delivery",
};

const PLUGIN_LABEL: Record<PluginState, string> = {
  noFolder: "Set the ETS2 folder first",
  badFolder: "Not an ETS2 folder",
  notInstalled: "Not installed",
  outdated: "Outdated",
  installed: "Installed",
};

const THEME_LABEL: Record<Theme, string> = {
  light: "Light",
  dark: "Dark",
  system: "System",
};

/** What the plugin check found for one folder; `error` when the check itself failed. */
interface PluginCheck {
  folder: string | null;
  status: PluginStatus | null;
  error: string | null;
}

export function Settings() {
  const settings = useSettings();
  const status = useTelemetryStatus();
  const update = useUpdateStatus();
  const [checking, setChecking] = useState(false);
  // The path field is edited freely and saved on blur or Enter; `null` = showing the saved value.
  const [draftPath, setDraftPath] = useState<string | null>(null);
  // The path being saved, if any: what the saved value is about to become.
  const savingPath = useRef<{ value: string } | null>(null);

  const folder = settings?.ets2InstallPath ?? null;
  const [check, setCheck] = useState<PluginCheck | null>(null);
  // Bumped after an install so the status is read again for the folder saved by then.
  const [recheck, setRecheck] = useState(0);
  // The saved folder as of the last commit. An install can be clicked in a render whose folder
  // is already out of date (a save still in flight), so its result is tagged with this, not with
  // the click's closure: otherwise the badge waits on "Checking…" for a folder that's gone.
  const folderRef = useRef(folder);
  const [installing, setInstalling] = useState(false);
  // Why the last install failed, for the folder it was tried on.
  const [problem, setProblem] = useState<{
    folder: string | null;
    error: PluginInstallError;
  } | null>(null);
  // Which data action is running, so its button is disabled while the file is written.
  const [busy, setBusy] = useState<"export" | "backup" | null>(null);

  useEffect(() => {
    folderRef.current = folder;
  }, [folder]);

  useEffect(() => {
    let cancelled = false;
    api
      .telemetryPluginStatus()
      .then((status) => !cancelled && setCheck({ folder, status, error: null }))
      .catch((e) => !cancelled && setCheck({ folder, status: null, error: String(e) }));
    return () => {
      cancelled = true;
    };
  }, [folder, recheck]);

  if (!settings) return <SettingsSkeleton />;

  // A result for a folder that is no longer the saved one is stale: show "Checking…" instead.
  const current = check && check.folder === folder ? check : null;
  const pluginState = current?.status?.state;
  const canInstall =
    !installing &&
    (pluginState === "notInstalled" || pluginState === "outdated");

  const installProblem =
    problem && problem.folder === folder && pluginState !== "installed" ? problem.error : null;

  const installPlugin = async (withPermission: boolean) => {
    setInstalling(true);
    try {
      const status = await (withPermission
        ? api.installTelemetryPluginWithPermission()
        : api.installTelemetryPlugin());
      setProblem(null);
      setCheck({ folder: folderRef.current, status, error: null });
      // A status read that started before the install finished would show the old state.
      setRecheck((n) => n + 1);
      toast.success("Telemetry plugin installed. Restart ETS2 if it is running.");
    } catch (e) {
      setProblem({ folder: folderRef.current, error: toPluginInstallError(e) });
    } finally {
      setInstalling(false);
    }
  };

  const save = async (patch: SettingsPatch) => {
    try {
      await updateSettings(patch);
    } catch (e) {
      toast.error(`Could not save settings: ${String(e)}`);
    }
  };

  // The field keeps showing `text` until its save is done. Showing the saved path in between made
  // the field change by itself a moment later, also under someone already typing again (#8975).
  const savePath = async (text: string) => {
    const value = text.trim();
    if (value !== (savingPath.current?.value ?? settings.ets2InstallPath ?? "")) {
      const saving = { value };
      savingPath.current = saving;
      await save({ ets2InstallPath: value });
      // A newer save looks after the field from here on.
      if (savingPath.current !== saving) return;
      savingPath.current = null;
    } else if (savingPath.current) {
      return;
    }
    // Typed since: leave it alone.
    setDraftPath((draft) => (draft === text ? null : draft));
  };

  const saveDraft = async () => {
    if (draftPath !== null) await savePath(draftPath);
  };

  const checkNow = async () => {
    setChecking(true);
    try {
      publishUpdateStatus(await api.checkForUpdates());
    } catch (e) {
      toast.error(`Could not check for updates: ${String(e)}`);
    } finally {
      setChecking(false);
    }
  };

  const toggleAutoInstall = (on: boolean) => save({ autoInstallUpdates: on });

  const toggleUpdates = async (on: boolean) => {
    await save({ checkUpdates: on });
    if (on && update?.state === "idle") await checkNow();
  };

  const showLicences = async (open: () => Promise<void>) => {
    try {
      await open();
    } catch (e) {
      toast.error(`Could not open the licences: ${String(e)}`);
    }
  };

  const exportCsv = async () => {
    setBusy("export");
    try {
      const done = await api.exportJobsCsv();
      if (!done) return;
      const { count, path } = done;
      toast.success(`Exported ${count} ${count === 1 ? "job" : "jobs"} to ${path}`);
    } catch (e) {
      toast.error(`Export failed: ${String(e)}`);
    } finally {
      setBusy(null);
    }
  };

  const backup = async () => {
    setBusy("backup");
    try {
      const path = await api.backupDatabase();
      if (!path) return;
      toast.success(`Backup saved to ${path}`);
    } catch (e) {
      toast.error(`Backup failed: ${String(e)}`);
    } finally {
      setBusy(null);
    }
  };

  const detect = async () => {
    try {
      const found = await api.detectEts2();
      if (!found) {
        toast.info("Could not find ETS2 in your Steam libraries. Enter the folder by hand.");
        return;
      }
      setDraftPath(found);
      await savePath(found);
    } catch (e) {
      toast.error(`Detecting ETS2 failed: ${String(e)}`);
    }
  };

  return (
    <div className="max-w-2xl space-y-8">
      <h2 className="text-2xl font-semibold tracking-tight">Settings</h2>

      <section className="space-y-3" aria-labelledby="auto-capture-heading">
        <h3 id="auto-capture-heading" className="text-lg font-medium">
          Auto-capture
        </h3>
        <div className="flex items-center gap-3">
          <Checkbox
            id="auto-capture"
            checked={settings.autoCapture}
            onCheckedChange={(checked) => save({ autoCapture: checked === true })}
          />
          <Label htmlFor="auto-capture">Record drives and deliveries from ETS2 automatically</Label>
        </div>
        <p className="text-sm text-muted-foreground">
          Needs the telemetry plugin in the game. Turning it off ends any drive being recorded.
        </p>
        <div className="flex items-center gap-2 text-sm">
          <span className="text-muted-foreground">Telemetry:</span>
          <Badge variant="outline" data-testid="telemetry-badge">
            {STATUS_LABEL[status]}
          </Badge>
        </div>
      </section>

      <HubSettings />

      <section className="space-y-3" aria-labelledby="path-heading">
        <h3 id="path-heading" className="text-lg font-medium">
          ETS2 folder
        </h3>
        <div className="flex gap-2">
          <Input
            aria-label="ETS2 install folder"
            placeholder="Not set"
            value={draftPath ?? settings.ets2InstallPath ?? ""}
            onChange={(e) => setDraftPath(e.target.value)}
            onBlur={saveDraft}
            onKeyDown={(e) => {
              if (e.key === "Enter") void saveDraft();
            }}
          />
          <Button type="button" variant="outline" onClick={detect}>
            Detect
          </Button>
        </div>
        <p className="text-sm text-muted-foreground">
          Found through Steam by default. The telemetry plugin goes into this folder.
        </p>
      </section>

      <section className="space-y-3" aria-labelledby="plugin-heading">
        <h3 id="plugin-heading" className="text-lg font-medium">
          Telemetry plugin
        </h3>
        <div className="flex items-center gap-3 text-sm">
          <span className="text-muted-foreground">Status:</span>
          <Badge variant="outline" data-testid="plugin-badge">
            {current
              ? current.error
                ? "Could not check"
                : PLUGIN_LABEL[current.status!.state]
              : "Checking…"}
          </Badge>
          <Button type="button" variant="outline" disabled={!canInstall} onClick={() => installPlugin(false)}>
            {pluginState === "outdated" ? "Update plugin" : "Install plugin"}
          </Button>
        </div>
        {current?.error && (
          <p className="text-sm text-destructive" role="alert" data-testid="plugin-error">
            {current.error}
          </p>
        )}
        {installProblem && (
          <PluginInstallProblem
            problem={installProblem}
            busy={installing}
            onInstallWithPermission={() => installPlugin(true)}
            onCheckAgain={() => setRecheck((n) => n + 1)}
          />
        )}
        <p className="text-sm text-muted-foreground">
          Copies the bundled plugin into the ETS2 folder (bin/win_x64/plugins). A different plugin
          already there is kept as a .bak file. Restart the game afterwards.
        </p>
      </section>

      <section className="space-y-3" aria-labelledby="units-heading">
        <h3 id="units-heading" className="text-lg font-medium">
          Units
        </h3>
        <div className="flex gap-2" role="group" aria-label="Distance unit">
          {(["km", "mi"] as const).map((unit) => (
            <Button
              key={unit}
              type="button"
              variant={settings.units === unit ? "default" : "outline"}
              aria-pressed={settings.units === unit}
              onClick={() => save({ units: unit })}
            >
              {unit === "km" ? "Kilometres" : "Miles"}
            </Button>
          ))}
        </div>
        <p className="text-sm text-muted-foreground">
          Distances are stored in kilometres; this only changes how they are shown.
        </p>
      </section>

      <section className="space-y-3" aria-labelledby="theme-heading">
        <h3 id="theme-heading" className="text-lg font-medium">
          Theme
        </h3>
        <div className="flex gap-2" role="group" aria-label="Theme">
          {(["light", "dark", "system"] as const).map((theme) => (
            <Button
              key={theme}
              type="button"
              variant={settings.theme === theme ? "default" : "outline"}
              aria-pressed={settings.theme === theme}
              onClick={() => save({ theme })}
            >
              {THEME_LABEL[theme]}
            </Button>
          ))}
        </div>
        <p className="text-sm text-muted-foreground">
          System follows the light or dark app mode set in Windows.
        </p>
      </section>

      <section className="space-y-3" aria-labelledby="updates-heading">
        <h3 id="updates-heading" className="text-lg font-medium">
          Updates
        </h3>
        <div className="flex items-center gap-3">
          <Checkbox
            id="check-updates"
            checked={settings.checkUpdates}
            onCheckedChange={(checked) => toggleUpdates(checked === true)}
          />
          <Label htmlFor="check-updates">Check for updates</Label>
        </div>
        <div className="flex items-center gap-3">
          <Checkbox
            id="auto-install-updates"
            checked={settings.autoInstallUpdates}
            disabled={!settings.checkUpdates}
            onCheckedChange={(checked) => toggleAutoInstall(checked === true)}
          />
          <Label htmlFor="auto-install-updates">Install updates automatically</Label>
        </div>
        <div className="flex flex-wrap items-center gap-3 text-sm">
          <span className="text-muted-foreground">
            Version {update?.currentVersion ?? "…"}
          </span>
          <span data-testid="update-summary">{update ? updateSummary(update) : ""}</span>
          <Button
            type="button"
            variant="outline"
            size="sm"
            disabled={
              checking ||
              !update ||
              update.state === "disabled" ||
              update.state === "checking" ||
              update.state === "downloading" ||
              update.state === "installing"
            }
            onClick={checkNow}
          >
            Check now
          </Button>
          <Button type="button" variant="outline" size="sm" onClick={() => showLicences(api.openLicences)}>
            Show licences
          </Button>
          <Button
            type="button"
            variant="outline"
            size="sm"
            onClick={() => showLicences(api.openPackageLicences)}
          >
            Show package licences
          </Button>
        </div>
        <p className="text-sm text-muted-foreground">
          Looks for a newer release on GitHub when ProjectTrucks starts. Updating downloads the
          installer, closes the app and reopens it on the new version; your data stays as it is.
          With &ldquo;Install updates automatically&rdquo; on, a new version downloads in the
          background and installs when you close ProjectTrucks (or the next time you open it), then
          reopens it on the new version. Never while ETS2 is running or a job is being recorded.
        </p>
      </section>

      <section className="space-y-3" aria-labelledby="data-heading">
        <h3 id="data-heading" className="text-lg font-medium">
          Your data
        </h3>
        <div className="flex flex-wrap gap-2">
          <Button type="button" variant="outline" disabled={busy !== null} onClick={exportCsv}>
            Export jobs to CSV
          </Button>
          <Button type="button" variant="outline" disabled={busy !== null} onClick={backup}>
            Back up database
          </Button>
        </div>
        <p className="text-sm text-muted-foreground">
          The CSV has one row per job for spreadsheets. The backup is a copy of the whole SQLite
          database (jobs, drives, trucks, settings); to restore it, close ProjectTrucks and copy
          the file over projecttrucks.db in the app data folder.
        </p>
      </section>
    </div>
  );
}

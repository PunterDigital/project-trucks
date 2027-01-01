import { useEffect, useRef, useState } from "react";
import { Link, useNavigate, useParams } from "react-router-dom";
import { toast } from "sonner";
import { ArrowLeft, FileQuestion, Loader2 } from "lucide-react";

import { EmptyState } from "@/components/EmptyState";
import { JobHubPanel } from "@/components/HubSync";
import { JobStatusBadge } from "@/components/JobStatusBadge";
import { LoadError } from "@/components/LoadError";
import { JobDetailSkeleton } from "@/components/Skeletons";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  AlertDialogTrigger,
} from "@/components/ui/alert-dialog";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Separator } from "@/components/ui/separator";
import { Textarea } from "@/components/ui/textarea";

import { api } from "@/lib/api";
import { useHubStatus } from "@/lib/hub";
import { jobIncome } from "@/lib/income";
import {
  formatCurrency,
  formatDate,
  formatDuration,
  formatKm,
} from "@/lib/format";
import type { ExpenseKind, Job, JobExpense } from "@/types";

type Status = "idle" | "pending" | "saving" | "saved" | "error";
type LoadState =
  | { kind: "loading" }
  | { kind: "missing" }
  | { kind: "ready"; job: Job }
  | { kind: "error"; message: string };

export function JobDetail() {
  const { id } = useParams<{ id: string }>();
  const navigate = useNavigate();

  const [load, setLoad] = useState<LoadState>({ kind: "loading" });
  const [notes, setNotes] = useState("");
  const [flagged, setFlagged] = useState(false);
  const [flagReason, setFlagReason] = useState("");
  const [saveStatus, setSaveStatus] = useState<Status>("idle");
  const [attempt, setAttempt] = useState(0);

  // What's currently on the server, so we can detect dirty state and bypass
  // the save loop on initial hydration.
  const lastSavedRef = useRef<{
    notes: string;
    flagged: boolean;
    flagReason: string;
  } | null>(null);

  // Back to "loading" when the route moves to another job. Done during
  // render (not in the effect) so the old job is never shown under the new id.
  const [loadedId, setLoadedId] = useState(id);
  if (loadedId !== id) {
    setLoadedId(id);
    setLoad({ kind: "loading" });
  }

  // Load
  useEffect(() => {
    if (!id) return;
    let cancelled = false;
    api
      .getJob(id)
      .then((j) => {
        if (cancelled) return;
        if (!j) {
          setLoad({ kind: "missing" });
          return;
        }
        setLoad({ kind: "ready", job: j });
        setNotes(j.notes ?? "");
        setFlagged(j.flagged);
        setFlagReason(j.flagReason ?? "");
        lastSavedRef.current = {
          notes: j.notes ?? "",
          flagged: j.flagged,
          flagReason: j.flagReason ?? "",
        };
      })
      .catch((e: unknown) => {
        if (!cancelled) setLoad({ kind: "error", message: String(e) });
      });
    return () => {
      cancelled = true;
    };
  }, [id, attempt]);

  // Debounced save of the three editable fields.
  useEffect(() => {
    if (!id || !lastSavedRef.current) return;
    const current = { notes, flagged, flagReason };
    const ref = lastSavedRef.current;
    if (
      current.notes === ref.notes &&
      current.flagged === ref.flagged &&
      current.flagReason === ref.flagReason
    ) {
      return;
    }
    setSaveStatus("pending");
    const timer = setTimeout(() => {
      setSaveStatus("saving");
      api
        .updateJob(id, current)
        .then((updated) => {
          if (updated) {
            lastSavedRef.current = current;
            setLoad({ kind: "ready", job: updated });
          }
          setSaveStatus("saved");
          window.setTimeout(() => setSaveStatus("idle"), 1500);
        })
        .catch((e: unknown) => {
          setSaveStatus("error");
          toast.error(`Couldn't save: ${String(e)}`);
        });
    }, 800);
    return () => clearTimeout(timer);
  }, [notes, flagged, flagReason, id]);

  const handleDelete = async () => {
    if (!id) return;
    try {
      await api.deleteJob(id);
      toast.success("Job deleted");
      navigate("/jobs");
    } catch (e) {
      toast.error(`Couldn't delete: ${String(e)}`);
    }
  };

  if (load.kind === "loading") {
    return (
      <div className="space-y-4">
        <BackLink />
        <JobDetailSkeleton />
      </div>
    );
  }

  if (load.kind === "missing") {
    return (
      <div className="space-y-4">
        <BackLink />
        <EmptyState
          icon={FileQuestion}
          title="Job not found"
          description="It may have been deleted, or the id in the URL is mistyped."
        >
          <Button variant="outline" asChild>
            <Link to="/jobs">Back to jobs</Link>
          </Button>
        </EmptyState>
      </div>
    );
  }

  if (load.kind === "error") {
    return (
      <div className="space-y-4">
        <BackLink />
        <LoadError
          what="this job"
          message={load.message}
          onRetry={() => setAttempt((a) => a + 1)}
        />
      </div>
    );
  }

  const job = load.job;

  return (
    <div className="mx-auto max-w-3xl space-y-6">
      <div className="flex items-center justify-between gap-4">
        <BackLink />
        <AlertDialog>
          <AlertDialogTrigger asChild>
            <Button variant="destructive">Delete job</Button>
          </AlertDialogTrigger>
          <AlertDialogContent>
            <AlertDialogHeader>
              <AlertDialogTitle>Delete this job?</AlertDialogTitle>
              <AlertDialogDescription>
                The job row is removed and the truck's rollup is recomputed.
                The underlying driving session (if any) survives — the
                kilometres still happened.
              </AlertDialogDescription>
            </AlertDialogHeader>
            <AlertDialogFooter>
              <AlertDialogCancel>Cancel</AlertDialogCancel>
              <AlertDialogAction
                onClick={handleDelete}
                className="bg-destructive text-destructive-foreground hover:bg-destructive/90"
              >
                Delete
              </AlertDialogAction>
            </AlertDialogFooter>
          </AlertDialogContent>
        </AlertDialog>
      </div>

      {/* Hero */}
      <header className="space-y-3">
        <div className="flex flex-wrap items-baseline gap-x-3 gap-y-1">
          <h1 className="text-2xl font-semibold tracking-tight">
            {job.sourceCity} → {job.destCity}
          </h1>
          <span className="text-muted-foreground text-sm">
            {job.sourceCompany} → {job.destCompany}
          </span>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <JobStatusBadge status={job.status} />
          <Badge variant="outline">
            {job.source === "MANUAL" ? "Manual entry" : "Telemetry"}
          </Badge>
          {job.flagged && (
            <Badge className="border-transparent bg-amber-100 text-amber-800 dark:bg-amber-950 dark:text-amber-300">
              Flagged
            </Badge>
          )}
        </div>
      </header>

      {/* Big-number summary */}
      <div className="grid grid-cols-2 gap-4 sm:grid-cols-4">
        <Stat label="Distance" value={formatKm(job.distanceKm)} />
        <Stat label="Duration" value={formatDuration(job.durationSec)} />
        <Stat
          label="Avg speed"
          value={
            // Recorded before 0.11: distance / real time, which means nothing for game
            // kilometres (#4771).
            job.source === "TELEMETRY" && job.gameDurationMin == null
              ? "—"
              : `${job.avgSpeedKmh.toFixed(1)} km/h`
          }
        />
        <Stat
          label="Income"
          value={formatCurrency(jobIncome(job))}
          sub={
            job.gameRevenue != null && job.gameRevenue !== job.declaredIncome
              ? `Offered ${formatCurrency(job.declaredIncome)}`
              : undefined
          }
        />
      </div>

      <Separator />

      {/* Details */}
      <Section title="Cargo">
        <Row label="Cargo id" value={<code className="font-mono text-xs">{job.cargoId}</code>} />
        <Row label="Cargo name" value={job.cargoName} />
        <Row label="Mass" value={`${job.cargoMassKg.toLocaleString()} kg`} />
      </Section>

      <Section title="Trip">
        <Row label="Started at" value={formatDate(job.startedAt) + ", " + new Date(job.startedAt).toLocaleTimeString()} />
        <Row label="Completed at" value={formatDate(job.completedAt) + ", " + new Date(job.completedAt).toLocaleTimeString()} />
        <Row
          label="Truck"
          value={
            job.truckMake && job.truckModel
              ? `${job.truckMake} ${job.truckModel}`
              : "—"
          }
        />
        <Row
          label="In-game time"
          value={
            job.gameDurationMin != null
              ? formatDuration(job.gameDurationMin * 60)
              : "—"
          }
        />
      </Section>

      <GameResultSection job={job} />

      <JobCostsSection job={job} />

      <Section title="Diagnostic">
        <Row
          label="Fuel used"
          value={job.fuelUsedL != null ? `${job.fuelUsedL} L` : "—"}
        />
        <Row
          label="Damage delta"
          value={
            job.damageDelta != null
              ? `${(job.damageDelta * 100).toFixed(1)}%`
              : "—"
          }
        />
        <Row
          label="Session"
          value={
            job.sessionId
              ? <code className="font-mono text-xs">{job.sessionId}</code>
              : "—"
          }
        />
      </Section>

      <Separator />

      <JobHubSection jobId={job.id} />

      {/* Review (editable) */}
      <Section
        title="Review"
        right={<SaveIndicator status={saveStatus} />}
      >
        <div className="space-y-3">
          <label className="text-sm font-medium">Notes</label>
          <Textarea
            value={notes}
            onChange={(e) => setNotes(e.target.value)}
            placeholder="What went well, what didn't, anything worth remembering…"
            rows={4}
          />
        </div>

        <div className="space-y-3">
          <div className="flex items-center gap-2">
            <Checkbox
              id="flagged"
              checked={flagged}
              onCheckedChange={(v) => setFlagged(v === true)}
            />
            <label htmlFor="flagged" className="text-sm font-medium select-none">
              Flag this job for review
            </label>
          </div>
          {flagged && (
            <Input
              value={flagReason}
              onChange={(e) => setFlagReason(e.target.value)}
              placeholder="Why is this flagged? (optional)"
            />
          )}
        </div>
      </Section>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Bits
// ---------------------------------------------------------------------------

function BackLink() {
  return (
    <Button variant="ghost" size="sm" asChild>
      <Link to="/jobs">
        <ArrowLeft className="mr-2 h-4 w-4" />
        Back to jobs
      </Link>
    </Button>
  );
}

function Stat({
  label,
  value,
  sub,
}: {
  label: string;
  value: React.ReactNode;
  sub?: string;
}) {
  return (
    <div className="space-y-1" data-testid="job-stat" data-label={label}>
      <div className="text-muted-foreground text-xs uppercase tracking-wide">
        {label}
      </div>
      <div className="text-xl font-semibold tabular-nums">{value}</div>
      {sub && <div className="text-muted-foreground text-xs">{sub}</div>}
    </div>
  );
}

function Section({
  title,
  right,
  children,
}: {
  title: string;
  right?: React.ReactNode;
  children: React.ReactNode;
}) {
  return (
    <section className="space-y-3">
      <div className="flex items-baseline justify-between gap-3">
        <h3 className="text-sm font-medium uppercase tracking-wide text-muted-foreground">
          {title}
        </h3>
        {right}
      </div>
      <div className="space-y-2">{children}</div>
    </section>
  );
}

function Row({ label, value }: { label: string; value: React.ReactNode }) {
  return (
    <div className="grid grid-cols-3 items-baseline gap-3 text-sm">
      <span className="text-muted-foreground">{label}</span>
      <span className="col-span-2">{value}</span>
    </div>
  );
}

function SaveIndicator({ status }: { status: Status }) {
  if (status === "idle") return null;
  if (status === "pending")
    return (
      <span className="text-muted-foreground text-xs">Unsaved changes…</span>
    );
  if (status === "saving")
    return (
      <span className="text-muted-foreground flex items-center gap-1 text-xs">
        <Loader2 className="h-3 w-3 animate-spin" />
        Saving…
      </span>
    );
  if (status === "saved")
    return <span className="text-xs text-emerald-600 dark:text-emerald-400">Saved</span>;
  return <span className="text-destructive text-xs">Save failed</span>;
}

/** What the game reported when the job ended (#4756); hidden when it reported nothing. */
function GameResultSection({ job }: { job: Job }) {
  const yesNo = (v: boolean | null) => (v == null ? "—" : v ? "Yes" : "No");
  if (job.gameRevenue == null && job.cancelPenalty == null) return null;
  return (
    <Section title="Reported by the game">
      <div data-testid="game-result" className="space-y-2">
        {job.cancelPenalty != null && (
          <Row label="Cancel penalty" value={formatCurrency(job.cancelPenalty)} />
        )}
        {job.gameRevenue != null && (
          <>
            <Row label="Revenue" value={formatCurrency(job.gameRevenue)} />
            <Row label="XP earned" value={job.earnedXp?.toLocaleString() ?? "—"} />
            <Row
              label="Cargo damage"
              value={
                job.cargoDamage != null ? `${(job.cargoDamage * 100).toFixed(1)}%` : "—"
              }
            />
            <Row
              label="Job distance"
              value={job.gameDistanceKm != null ? formatKm(job.gameDistanceKm) : "—"}
            />
            <Row label="Auto-park" value={yesNo(job.autoPark)} />
            <Row label="Auto-load" value={yesNo(job.autoLoad)} />
          </>
        )}
      </div>
    </Section>
  );
}

const EXPENSE_LABEL: Record<ExpenseKind, string> = {
  TOLL: "Toll",
  FINE: "Fine",
  FERRY: "Ferry",
  TRAIN: "Train",
};

/** "red_signal" -> "Red signal". */
function offence(id: string): string {
  const text = id.replace(/_/g, " ");
  return text.charAt(0).toUpperCase() + text.slice(1);
}

/** Tolls, fines and fares paid on the job (#4756). Recorded jobs only. */
function JobCostsSection({ job }: { job: Job }) {
  const [costs, setCosts] = useState<{ jobId: string; rows: JobExpense[] } | null>(null);
  useEffect(() => {
    if (job.source !== "TELEMETRY") return;
    let live = true;
    api
      .getJobExpenses(job.id)
      .then((rows) => {
        if (live) setCosts({ jobId: job.id, rows });
      })
      .catch(() => {
        if (live) setCosts({ jobId: job.id, rows: [] });
      });
    return () => {
      live = false;
    };
  }, [job.id, job.source]);
  const rows = costs?.jobId === job.id ? costs.rows : [];
  if (rows.length === 0) return null;
  const total = rows.reduce((sum, r) => sum + r.amount, 0);
  return (
    <Section title="Costs" right={<span className="text-sm">{formatCurrency(total)}</span>}>
      <div data-testid="job-costs" className="space-y-2">
        {rows.map((r) => (
          <Row
            key={r.id}
            label={EXPENSE_LABEL[r.kind]}
            value={
              <span className="flex flex-wrap justify-between gap-x-3">
                <span className="text-muted-foreground">
                  {r.detail ? (r.kind === "FINE" ? offence(r.detail) : r.detail) : "—"}
                </span>
                <span>{formatCurrency(r.amount)}</span>
              </span>
            }
          />
        ))}
      </div>
    </Section>
  );
}

/** "ProjectTrucks Hub" on the job page, only while linked (#4654). */
function JobHubSection({ jobId }: { jobId: string }) {
  const status = useHubStatus();
  if (!status?.linked) return null;
  return (
    <>
      <Section title="ProjectTrucks Hub">
        <JobHubPanel jobId={jobId} />
      </Section>
      <Separator />
    </>
  );
}

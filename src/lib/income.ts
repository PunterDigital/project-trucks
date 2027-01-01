import { formatCurrency } from "@/lib/format";
import type { Job } from "@/types";

type IncomeFields = Pick<Job, "status" | "gameRevenue" | "declaredIncome">;

/**
 * A job's income: what the game paid at delivery when it reported that, else the offered income
 * (manual entries, jobs from before 0.12, the old plugin). `null` for a cancelled job: nothing was
 * paid. The dashboard totals (`commands/stats.rs`) and the Hub count income by the same rule.
 */
export function jobIncome(job: IncomeFields): number | null {
  if (job.status === "CANCELLED") return null;
  return job.gameRevenue ?? job.declaredIncome;
}

/** A job's income as text, a dash when it has none. */
export function formatJobIncome(job: IncomeFields): string {
  const income = jobIncome(job);
  return income === null ? "—" : formatCurrency(income);
}

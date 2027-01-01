import type { Job } from "@/types";

/**
 * A job's income: what the game paid at delivery when it reported that, else the offered income
 * (manual entries, jobs from before 0.12, the old plugin). The dashboard totals
 * (`commands/stats.rs`) and the Hub count income by the same rule.
 */
export function jobIncome(job: Pick<Job, "gameRevenue" | "declaredIncome">): number {
  return job.gameRevenue ?? job.declaredIncome;
}

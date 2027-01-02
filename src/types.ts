// Wire-format types for the Tauri command surface.
//
// These mirror src-tauri/src/db/models.rs by hand. Rust uses snake_case for
// struct fields; serde renames everything to camelCase, so that's what the
// frontend sees. The enums serialize as SCREAMING_SNAKE_CASE strings.
//
// Keep this file in lockstep with the Rust models. If we add or rename a field
// there, update it here in the same change.

// --- Enums ---------------------------------------------------------------

export type SessionKind = "FREE_ROAM" | "JOB";
export type SessionStatus = "COMPLETED" | "CANCELLED";
export type JobStatus = "DELIVERED" | "LATE" | "CANCELLED";
export type JobSource = "TELEMETRY" | "MANUAL";

// Dates come across as ISO 8601 strings. We keep them as strings on the TS side
// and parse to Date only where we need to format/compare.
export type IsoDateTime = string;

// --- Stored rows ---------------------------------------------------------

export interface DrivingSession {
  id: string;
  kind: SessionKind;
  truckMake: string | null;
  truckModel: string | null;
  startOdometer: number;
  endOdometer: number;
  distanceKm: number;
  startedAt: IsoDateTime;
  endedAt: IsoDateTime;
  status: SessionStatus;
}

export interface Job {
  id: string;
  sessionId: string | null;
  truckMake: string | null;
  truckModel: string | null;
  sourceCity: string;
  sourceCompany: string;
  destCity: string;
  destCompany: string;
  cargoId: string;
  cargoName: string;
  cargoMassKg: number;
  declaredIncome: number;
  distanceKm: number;
  durationSec: number;
  /** In-game minutes from pickup to delivery (#4771); recorded jobs since 0.11 only. */
  gameDurationMin: number | null;
  /** Per in-game hour when `gameDurationMin` is set, else per real hour. */
  avgSpeedKmh: number;
  fuelUsedL: number | null;
  damageDelta: number | null;
  startedAt: IsoDateTime;
  completedAt: IsoDateTime;
  status: JobStatus;
  source: JobSource;
  flagged: boolean;
  flagReason: string | null;
  notes: string | null;
  // What the game reported when a recorded job ended (#4756); null for manual entries and for
  // jobs recorded before 0.12 or with the old plugin.
  /** What the game paid (can differ from `declaredIncome`, the offered income). */
  gameRevenue: number | null;
  earnedXp: number | null;
  /** Cargo damage at delivery, 0 to 1. */
  cargoDamage: number | null;
  /** The job's distance as the game counts it. */
  gameDistanceKm: number | null;
  autoPark: boolean | null;
  autoLoad: boolean | null;
  cancelPenalty: number | null;
}

export type ExpenseKind = "TOLL" | "FINE" | "FERRY" | "TRAIN";

/** A toll, fine or ferry/train fare the game charged (#4756). */
export interface JobExpense {
  id: string;
  jobId: string | null;
  kind: ExpenseKind;
  amount: number;
  /** Fine: the game's offence id (`red_signal`). Ferry/train: "From → To". */
  detail: string | null;
  truckMake: string | null;
  truckModel: string | null;
  occurredAt: IsoDateTime;
}

export interface Truck {
  id: string;
  make: string;
  model: string;
  firstSeenAt: IsoDateTime;
  totalDistanceKm: number;
  totalDeliveryDistance: number;
  totalFreeRoamDistance: number;
  totalJobs: number;
}

// --- Input shapes (sent to write commands) -------------------------------

export interface NewSession {
  kind: SessionKind;
  truckMake: string | null;
  truckModel: string | null;
  startOdometer: number;
  endOdometer: number;
  startedAt: IsoDateTime;
  endedAt: IsoDateTime;
  status: SessionStatus;
}

export interface NewJob {
  sessionId: string | null;
  truckMake: string | null;
  truckModel: string | null;
  sourceCity: string;
  sourceCompany: string;
  destCity: string;
  destCompany: string;
  cargoId: string;
  cargoName: string;
  cargoMassKg: number;
  declaredIncome: number;
  distanceKm: number;
  durationSec: number;
  fuelUsedL: number | null;
  damageDelta: number | null;
  startedAt: IsoDateTime;
  completedAt: IsoDateTime;
  status: JobStatus;
  source: JobSource;
  notes: string | null;
}

// --- Filter / page / patch shapes ---------------------------------------

export interface SessionFilter {
  limit?: number | null;
  offset?: number | null;
  kind?: SessionKind | null;
  /** Only sessions on this truck (send both). */
  truckMake?: string | null;
  truckModel?: string | null;
  from?: IsoDateTime | null;
  to?: IsoDateTime | null;
}

export interface JobFilter {
  limit?: number | null;
  offset?: number | null;
  status?: JobStatus | null;
  search?: string | null;
  /** Only jobs on this truck (send both). */
  truckMake?: string | null;
  truckModel?: string | null;
  from?: IsoDateTime | null;
  to?: IsoDateTime | null;
}

export interface SessionsPage {
  items: DrivingSession[];
  total: number;
}

export interface JobsPage {
  items: Job[];
  total: number;
}

export interface JobPatch {
  /** `undefined` = leave alone. `""` = clear. */
  notes?: string;
  flagged?: boolean;
  /** `undefined` = leave alone. `""` = clear. */
  flagReason?: string;
}

// --- Misc ----------------------------------------------------------------

export interface DbPing {
  ok: boolean;
  message: string;
}

// --- Settings ------------------------------------------------------------

/** Light / Dark / System (follow Windows). */
export type Theme = "light" | "dark" | "system";

export interface Settings {
  autoCapture: boolean;
  ets2InstallPath: string | null;
  units: "km" | "mi";
  pluginPromptDismissed: string | null;
  /** Check GitHub for a newer release when the app starts (default on). */
  checkUpdates: boolean;
  /** Download updates in the background and install them when the app closes (default off). */
  autoInstallUpdates: boolean;
  theme: Theme;
}

export type PluginState = "noFolder" | "badFolder" | "notInstalled" | "outdated" | "installed";

export interface PluginStatus {
  state: PluginState;
  pluginPath: string | null;
  bundledSha: string | null;
}

/** Mirrors `plugin_installer::AutoUpdate`; "ask": nothing was replaced, so the app asks. */
export type PluginAutoUpdate = "updated" | "gameRunning" | "ask";

/** Why the plugin wasn't installed. Mirrors `plugin_installer::InstallError`. */
export interface PluginInstallError {
  /** "denied": Windows refused; "declined": the user said no to Windows' question. */
  kind: "denied" | "declined" | "inUse" | "failed" | "other";
  message: string;
}

/** Fields to change; leave one out to keep it. An empty path clears it. */
export interface SettingsPatch {
  autoCapture?: boolean;
  ets2InstallPath?: string;
  units?: "km" | "mi";
  pluginPromptDismissed?: string;
  checkUpdates?: boolean;
  autoInstallUpdates?: boolean;
  theme?: Theme;
}

// --- App updates (src-tauri/src/updater.rs) ------------------------------

export type UpdateState =
  | "disabled"
  | "idle"
  | "checking"
  | "upToDate"
  | "available"
  | "downloading"
  /** Downloaded and verified in the background; installs when the app closes. */
  | "ready"
  | "installing"
  | "error";

export interface LatestRelease {
  /** Without the leading "v". */
  version: string;
  /** The app can download and run the installer itself (Windows); otherwise link to the page. */
  canInstall: boolean;
}

export interface UpdateStatus {
  currentVersion: string;
  state: UpdateState;
  latest: LatestRelease | null;
  received: number;
  total: number;
  /** The error for "error", the reason for "disabled". */
  message: string | null;
  /** A downloaded update that was refused while no window was open. */
  notice: string | null;
}

// --- Dashboard (M3.1) ----------------------------------------------------

/** Totals for one period. Mirrors `commands::stats::PeriodStats`. */
export interface PeriodStats {
  totalKm: number;
  deliveryKm: number;
  freeRoamKm: number;
  /** Delivered (on time or late); cancelled jobs are not deliveries. */
  deliveries: number;
  /** What the game paid when it said so (#4756), else the declared income. */
  income: number;
  onTime: number;
  late: number;
  /** Tolls, fines, ferry/train fares and cancel penalties (#4756). */
  costs: number;
}

/** One local day of the distance series (`day` is YYYY-MM-DD). */
export interface DistanceDay {
  day: string;
  deliveryKm: number;
  freeRoamKm: number;
}

export interface DashboardStats {
  lifetime: PeriodStats;
  thisMonth: PeriodStats;
  lastMonth: PeriodStats;
  /** 30 entries, oldest first, ending today. */
  last30Days: DistanceDay[];
  recentJobs: Job[];
}

export interface DashboardQuery {
  /** Minutes east of UTC (`-new Date().getTimezoneOffset()`). */
  utcOffsetMinutes?: number;
  now?: IsoDateTime;
}

// --- Truck detail (M3.2) -------------------------------------------------

/** One truck's figures. Mirrors `commands::stats::TruckStats`. */
export interface TruckStats {
  truck: Truck;
  /** Everything driven on this truck; `totalKm` equals the Trucks list. */
  lifetime: PeriodStats;
  /** Jobs of any status, the Trucks list's count. */
  totalJobs: number;
  /** Mean job distance (the per-row figure in the Jobs table); null with no jobs. */
  avgJobKm: number | null;
  /** 30 entries, oldest first, ending today. */
  last30Days: DistanceDay[];
}

// --- Rows that couldn't be written yet (#7619) ----------------------------

/** What auto-capture still has to save. Mirrors `telemetry::pipeline::Unsaved`. */
export interface Unsaved {
  deliveries: number;
  /** Drives without a delivery, and costs paid without one. */
  other: number;
}

// --- Job in progress (#4620) ---------------------------------------------

/** The job on the truck right now. Mirrors `telemetry::current_job::CurrentJob`. */
export interface CurrentJob {
  cargoName: string | null;
  cargoMassKg: number;
  sourceCity: string | null;
  sourceCompany: string | null;
  destinationCity: string | null;
  destinationCompany: string | null;
  income: number;
  /** In-game deadline (game clock, no time zone). */
  deadline: IsoDateTime | null;
  gameTime: IsoDateTime | null;
  /** Game minutes until the deadline; negative once it has passed. */
  minutesToDeadline: number | null;
  drivenKm: number;
  /** Route advisor km to go; null when no route is set. */
  distanceLeftKm: number | null;
  /** Route advisor game minutes to go; null when no route is set. */
  routeMinutesLeft: number | null;
  /** 0–100; null without a route. */
  progressPct: number | null;
  /** Stopped or paused mid-job. */
  parked: boolean;
}

// --- ProjectTrucks Hub (#4634) ---------------------------------------------

/** Mirrors `hub::api::HubAccount`. */
export interface HubAccount {
  name: string;
  username: string | null;
  profileUrl: string;
  /** From the Hub's `GET /me`; null when not in a company (or not fetched yet). */
  company?: HubCompany | null;
}

export interface HubCompany {
  name: string;
  tag: string | null;
}

/** Mirrors `hub::outbox::JobHubState` (#4654). */
export interface JobHubState {
  jobId: string;
  state: "synced" | "pending" | "refused" | "local" | "notSynced";
  /** The job's page on the Hub, once synced. */
  url: string | null;
  hidden: boolean;
  /** Why the Hub refused it. */
  error: string | null;
}

/** A link in progress: the code the driver approves on the website. */
export interface HubLinking {
  userCode: string;
  verificationUri: string;
  expiresAt: string;
}

/** Mirrors `hub::HubStatus`. */
export interface HubStatus {
  /** Goes up with every change; a lower one is older. */
  revision: number;
  /** null when the Hub is off (test profile without a stub). */
  hubUrl: string | null;
  linked: boolean;
  account: HubAccount | null;
  linking: HubLinking | null;
  /** Waiting to be sent. */
  pending: number;
  /** Refused by the Hub; not retried until "Retry". */
  failed: number;
  synced: number;
  /** Jobs from before linking, sent only by "Sync history". */
  history: number;
  lastSyncAt: string | null;
  lastError: string | null;
  /** The Hub asked the app to wait, and jobs are waiting (#8329). */
  waiting: HubWaiting | null;
}

/** Mirrors `hub::Waiting`. */
export interface HubWaiting {
  until: string;
  /** Why the Hub takes no new jobs (updates still go out); null = nothing goes out. */
  newJobs: string | null;
}

//! Commands and helpers for `jobs`.
//!
//! Like sessions.rs, the helper layer (`insert_job`) is exposed so M2's
//! telemetry pipeline can call it without going through the Tauri wrapper.

#![allow(dead_code)]

use anyhow::{bail, Context, Result};
use sqlx::{QueryBuilder, Sqlite, SqliteConnection, SqlitePool};
use tauri::State;
use uuid::Uuid;

use crate::db::models::{
    Job, JobFilter, JobPatch, JobSource, JobStatus, JobsPage, NewJob, MAX_MONEY,
};
use crate::db::rollups::recompute_truck;
use crate::db::AppState;

const DEFAULT_LIMIT: i64 = 25;
const MAX_LIMIT: i64 = 200;

/// Insert a job row. Generates the id, computes `avg_speed_kmh` from
/// distance/duration, then refreshes the truck rollup. Returns the inserted
/// row.
pub async fn insert_job(pool: &SqlitePool, input: NewJob) -> Result<Job> {
    let job = {
        // Release the connection before the rollup asks for one (small pools would deadlock).
        let mut conn = pool.acquire().await.context("acquiring connection")?;
        insert_job_row(&mut conn, input).await?
    };
    if let (Some(make), Some(model)) = (&job.truck_make, &job.truck_model) {
        recompute_truck(pool, make, model).await?;
    }
    Ok(job)
}

/// Insert the job row only, on a caller-supplied connection (or transaction). The caller
/// refreshes the truck rollup after committing.
pub async fn insert_job_row(conn: &mut SqliteConnection, input: NewJob) -> Result<Job> {
    let input = within_limits(input)?;
    let id = format!("job_{}", Uuid::new_v4().simple());
    let avg_speed_kmh = compute_avg_speed(
        input.distance_km,
        input.duration_sec,
        input.game_duration_min,
    );
    // Manual entries are the user's own numbers; only recorded deliveries get sanity-checked
    // (a recorded cancel is often under 1 km on purpose: dropped right after pickup).
    let flag_reason =
        if input.source == JobSource::Telemetry && input.status != JobStatus::Cancelled {
            sanity_flag(
                input.distance_km,
                input.duration_sec,
                input.game_duration_min,
                avg_speed_kmh,
            )
        } else {
            None
        };
    let flagged = flag_reason.is_some();

    sqlx::query(
        "INSERT INTO jobs
           (id, session_id, truck_make, truck_model,
            source_city, source_company, dest_city, dest_company,
            cargo_id, cargo_name, cargo_mass_kg, declared_income,
            distance_km, duration_sec, game_duration_min, avg_speed_kmh,
            fuel_used_l, damage_delta,
            started_at, completed_at, status, source,
            flagged, flag_reason, notes)
         VALUES (?, ?, ?, ?,
                 ?, ?, ?, ?,
                 ?, ?, ?, ?,
                 ?, ?, ?, ?,
                 ?, ?,
                 ?, ?, ?, ?,
                 ?, ?, ?)",
    )
    .bind(&id)
    .bind(&input.session_id)
    .bind(&input.truck_make)
    .bind(&input.truck_model)
    .bind(&input.source_city)
    .bind(&input.source_company)
    .bind(&input.dest_city)
    .bind(&input.dest_company)
    .bind(&input.cargo_id)
    .bind(&input.cargo_name)
    .bind(input.cargo_mass_kg)
    .bind(input.declared_income)
    .bind(input.distance_km)
    .bind(input.duration_sec)
    .bind(input.game_duration_min)
    .bind(avg_speed_kmh)
    .bind(input.fuel_used_l)
    .bind(input.damage_delta)
    .bind(input.started_at)
    .bind(input.completed_at)
    .bind(input.status)
    .bind(input.source)
    .bind(flagged)
    .bind(&flag_reason)
    .bind(&input.notes)
    .execute(&mut *conn)
    .await
    .context("inserting job")?;

    Ok(Job {
        id,
        session_id: input.session_id,
        truck_make: input.truck_make,
        truck_model: input.truck_model,
        source_city: input.source_city,
        source_company: input.source_company,
        dest_city: input.dest_city,
        dest_company: input.dest_company,
        cargo_id: input.cargo_id,
        cargo_name: input.cargo_name,
        cargo_mass_kg: input.cargo_mass_kg,
        declared_income: input.declared_income,
        distance_km: input.distance_km,
        duration_sec: input.duration_sec,
        game_duration_min: input.game_duration_min,
        avg_speed_kmh,
        fuel_used_l: input.fuel_used_l,
        damage_delta: input.damage_delta,
        started_at: input.started_at,
        completed_at: input.completed_at,
        status: input.status,
        source: input.source,
        flagged,
        flag_reason,
        notes: input.notes,
        game: Default::default(),
    })
}

/// The most a job row can hold (#7596): far more than any real job, small enough to add up.
const MAX_JOB_KM: f64 = 1_000_000.0;
const MAX_CARGO_KG: f64 = 10_000_000.0;
/// Ten years: a job can stay parked for a long time.
const MAX_JOB_SEC: i64 = 10 * 365 * 24 * 3600;

/// Impossible numbers: refused in a job typed in by hand, brought back into range in a recorded
/// one, because a delivery must not be lost over a broken reading.
fn within_limits(mut job: NewJob) -> Result<NewJob> {
    fn limit(value: f64, max: f64) -> f64 {
        if value.is_finite() {
            value.clamp(0.0, max)
        } else {
            0.0
        }
    }
    let income = job.declared_income.clamp(-MAX_MONEY, MAX_MONEY);
    let distance_km = limit(job.distance_km, MAX_JOB_KM);
    let duration_sec = job.duration_sec.clamp(0, MAX_JOB_SEC);
    let cargo_mass_kg = limit(job.cargo_mass_kg, MAX_CARGO_KG);
    let wrong: Vec<&str> = [
        ("income", income != job.declared_income),
        ("distance", distance_km != job.distance_km),
        ("time", duration_sec != job.duration_sec),
        ("cargo weight", cargo_mass_kg != job.cargo_mass_kg),
    ]
    .into_iter()
    .filter_map(|(name, wrong)| wrong.then_some(name))
    .collect();
    if wrong.is_empty() {
        return Ok(job);
    }
    if job.source == JobSource::Manual {
        bail!("This isn't possible for one job: {}.", wrong.join(", "));
    }
    tracing::warn!(?wrong, "impossible numbers in a recorded job");
    job.declared_income = income;
    job.distance_km = distance_km;
    job.duration_sec = duration_sec;
    job.cargo_mass_kg = cargo_mass_kg;
    Ok(job)
}

/// A recorded delivery above this average speed (per in-game hour) probably had a teleport or a
/// bad odometer reading.
pub const MAX_PLAUSIBLE_AVG_KMH: f64 = 150.0;
/// Kilometres per **real** hour no delivery can reach (#4771). The game's odometer counts game
/// kilometres, which pass ~19x faster than real time on roads, so a real-time average of several
/// hundred km/h is normal; 150 km/h at the top time scale (~20x) is 3,000. The Hub uses the same
/// number (`max_real_km_per_hour` in its `config/anticheat.php`).
pub const MAX_PLAUSIBLE_REAL_KMH: f64 = 3_000.0;
/// A recorded delivery shorter than this is probably a job picked up and dropped, or a glitch.
pub const MIN_PLAUSIBLE_KM: f64 = 1.0;

/// Reason a recorded delivery looks suspicious, if it does. `avg_speed_kmh` is per in-game hour
/// when `game_duration_min` is known; without it (recorded before 0.11) only the real-time limit
/// applies.
pub fn sanity_flag(
    distance_km: f64,
    duration_sec: i64,
    game_duration_min: Option<i64>,
    avg_speed_kmh: f64,
) -> Option<String> {
    let mut reasons = Vec::new();
    if distance_km < MIN_PLAUSIBLE_KM {
        reasons.push(format!("Distance under {MIN_PLAUSIBLE_KM:.0} km"));
    }
    let too_fast_for_game_time = match game_duration_min {
        Some(m) if m > 0 => avg_speed_kmh > MAX_PLAUSIBLE_AVG_KMH,
        // Kilometres with no game time at all.
        Some(_) => distance_km >= MIN_PLAUSIBLE_KM,
        None => false,
    };
    let too_fast_for_real_time =
        duration_sec > 0 && real_km_per_hour(distance_km, duration_sec) > MAX_PLAUSIBLE_REAL_KMH;
    if too_fast_for_game_time || too_fast_for_real_time {
        reasons.push(format!(
            "Average speed over {MAX_PLAUSIBLE_AVG_KMH:.0} km/h"
        ));
    }
    if reasons.is_empty() {
        None
    } else {
        Some(reasons.join("; "))
    }
}

/// Average speed: distance per in-game hour when the game time is known (#4771), else per real
/// hour (manual entries, and recorded jobs from before 0.11).
fn compute_avg_speed(distance_km: f64, duration_sec: i64, game_duration_min: Option<i64>) -> f64 {
    match game_duration_min {
        Some(m) if m > 0 => distance_km / (m as f64 / 60.0),
        Some(_) => 0.0,
        None => real_km_per_hour(distance_km, duration_sec),
    }
}

fn real_km_per_hour(distance_km: f64, duration_sec: i64) -> f64 {
    if duration_sec <= 0 {
        return 0.0;
    }
    distance_km / (duration_sec as f64 / 3600.0)
}

/// Read a paginated, filtered slice of `jobs`. Ordered by `completed_at DESC`.
pub async fn fetch_jobs(pool: &SqlitePool, filter: JobFilter) -> Result<JobsPage> {
    let limit = filter.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let offset = filter.offset.unwrap_or(0).max(0);
    let search_pattern = filter.search.as_deref().map(|s| format!("%{}%", s));

    let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new("SELECT * FROM jobs WHERE 1=1");
    apply_job_filters(&mut qb, &filter, search_pattern.as_deref());
    qb.push(" ORDER BY completed_at DESC LIMIT ");
    qb.push_bind(limit);
    qb.push(" OFFSET ");
    qb.push_bind(offset);

    let items: Vec<Job> = qb
        .build_query_as::<Job>()
        .fetch_all(pool)
        .await
        .context("listing jobs")?;

    let mut cb: QueryBuilder<Sqlite> = QueryBuilder::new("SELECT COUNT(*) FROM jobs WHERE 1=1");
    apply_job_filters(&mut cb, &filter, search_pattern.as_deref());
    let total: (i64,) = cb
        .build_query_as::<(i64,)>()
        .fetch_one(pool)
        .await
        .context("counting jobs")?;

    Ok(JobsPage {
        items,
        total: total.0,
    })
}

fn apply_job_filters(
    qb: &mut QueryBuilder<Sqlite>,
    filter: &JobFilter,
    search_pattern: Option<&str>,
) {
    if let Some(status) = filter.status {
        qb.push(" AND status = ");
        qb.push_bind(status);
    }
    if let Some(make) = &filter.truck_make {
        qb.push(" AND truck_make = ");
        qb.push_bind(make.clone());
    }
    if let Some(model) = &filter.truck_model {
        qb.push(" AND truck_model = ");
        qb.push_bind(model.clone());
    }
    if let Some(from) = filter.from {
        qb.push(" AND completed_at >= ");
        qb.push_bind(from);
    }
    if let Some(to) = filter.to {
        qb.push(" AND completed_at < ");
        qb.push_bind(to);
    }
    if let Some(pattern) = search_pattern {
        qb.push(" AND (source_city LIKE ");
        qb.push_bind(pattern);
        qb.push(" OR dest_city LIKE ");
        qb.push_bind(pattern);
        qb.push(" OR source_company LIKE ");
        qb.push_bind(pattern);
        qb.push(" OR dest_company LIKE ");
        qb.push_bind(pattern);
        qb.push(" OR cargo_name LIKE ");
        qb.push_bind(pattern);
        qb.push(")");
    }
}

pub async fn fetch_job(pool: &SqlitePool, id: &str) -> Result<Option<Job>> {
    sqlx::query_as::<_, Job>("SELECT * FROM jobs WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await
        .context("loading job")
}

/// Update notes / flagged / flag_reason on a job. Returns the row after the
/// update. Truck make/model are not editable here, so no rollup recompute.
pub async fn patch_job(pool: &SqlitePool, id: &str, patch: JobPatch) -> Result<Option<Job>> {
    if patch.notes.is_none() && patch.flagged.is_none() && patch.flag_reason.is_none() {
        // Nothing to do — return the row as-is.
        return fetch_job(pool, id).await;
    }

    let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new("UPDATE jobs SET ");
    let mut sep = qb.separated(", ");
    if let Some(notes) = &patch.notes {
        sep.push("notes = ");
        sep.push_bind_unseparated(notes);
    }
    if let Some(flagged) = patch.flagged {
        sep.push("flagged = ");
        sep.push_bind_unseparated(flagged);
    }
    if let Some(flag_reason) = &patch.flag_reason {
        sep.push("flag_reason = ");
        sep.push_bind_unseparated(flag_reason);
    }
    qb.push(" WHERE id = ");
    qb.push_bind(id);

    qb.build().execute(pool).await.context("updating job")?;

    fetch_job(pool, id).await
}

/// Delete a job row. Refreshes the affected truck rollup if the job had
/// make/model set. Does not touch the linked `driving_session` — the km still
/// happened, even if the user wants to forget about the delivery.
pub async fn remove_job(pool: &SqlitePool, id: &str) -> Result<()> {
    let row: Option<(Option<String>, Option<String>)> =
        sqlx::query_as("SELECT truck_make, truck_model FROM jobs WHERE id = ?")
            .bind(id)
            .fetch_optional(pool)
            .await
            .context("loading job for delete")?;

    sqlx::query("DELETE FROM jobs WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await
        .context("deleting job")?;

    if let Some((Some(make), Some(model))) = row {
        recompute_truck(pool, &make, &model).await?;
    }
    Ok(())
}

// --- Tauri command wrappers ---

#[tauri::command]
pub async fn create_job(state: State<'_, AppState>, mut input: NewJob) -> Result<Job, String> {
    // This command is the Add job form: whatever it sends, a job typed in by hand is MANUAL, so
    // it never counts as recorded or reaches the Hub (#4751). Recorded jobs are inserted by the
    // telemetry runner, not through here. Test profiles may seed recorded jobs.
    if crate::db::test_profile_dir().is_none() {
        input.source = JobSource::Manual;
    }
    insert_job(&state.pool, input)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn list_jobs(
    state: State<'_, AppState>,
    filter: Option<JobFilter>,
) -> Result<JobsPage, String> {
    fetch_jobs(&state.pool, filter.unwrap_or_default())
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_job(state: State<'_, AppState>, id: String) -> Result<Option<Job>, String> {
    fetch_job(&state.pool, &id).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn update_job(
    state: State<'_, AppState>,
    id: String,
    patch: JobPatch,
) -> Result<Option<Job>, String> {
    patch_job(&state.pool, &id, patch)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn delete_job(state: State<'_, AppState>, id: String) -> Result<(), String> {
    remove_job(&state.pool, &id)
        .await
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::sessions::insert_session;
    use crate::db::models::{JobSource, JobStatus, NewSession, SessionKind, SessionStatus};
    use crate::db::rollups::truck_id;
    use chrono::{TimeZone, Utc};
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
    use std::str::FromStr;

    async fn test_pool() -> SqlitePool {
        let opts = SqliteConnectOptions::from_str("sqlite::memory:")
            .unwrap()
            .foreign_keys(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        pool
    }

    fn sample_job(session_id: Option<String>) -> NewJob {
        NewJob {
            session_id,
            truck_make: Some("Scania".into()),
            truck_model: Some("R 730".into()),
            source_city: "Hamburg".into(),
            source_company: "DHL".into(),
            dest_city: "Berlin".into(),
            dest_company: "Tradeaux".into(),
            cargo_id: "container".into(),
            cargo_name: "Containers".into(),
            cargo_mass_kg: 20000.0,
            declared_income: 4250,
            distance_km: 290.0,
            duration_sec: 14_400, // 4h
            game_duration_min: None,
            fuel_used_l: Some(95.5),
            damage_delta: Some(0.02),
            started_at: Utc.with_ymd_and_hms(2026, 5, 1, 10, 0, 0).unwrap(),
            completed_at: Utc.with_ymd_and_hms(2026, 5, 1, 14, 0, 0).unwrap(),
            status: JobStatus::Delivered,
            source: JobSource::Manual,
            notes: Some("first trip".into()),
        }
    }

    #[test]
    fn avg_speed_handles_zero_duration() {
        assert_eq!(compute_avg_speed(100.0, 0, None), 0.0);
        assert_eq!(compute_avg_speed(100.0, -1, None), 0.0);
        assert_eq!(compute_avg_speed(100.0, 3_600, Some(0)), 0.0);
    }

    #[test]
    fn avg_speed_is_per_in_game_hour_when_the_game_time_is_known() {
        // #4771, Shay's Algeciras → Rotterdam: 2,455.2 km in 2 h 27 min of real time is 1,004.7
        // km per real hour; over ~46.5 in-game hours it's ~53 km/h.
        assert!((compute_avg_speed(2_455.2, 8_797, Some(2_790)) - 52.8).abs() < 0.01);
        assert!((compute_avg_speed(2_455.2, 8_797, None) - 1_004.7).abs() < 0.1);
    }

    #[test]
    fn sanity_flag_catches_fast_and_tiny_deliveries() {
        assert_eq!(sanity_flag(290.0, 14_400, Some(240), 72.5), None);
        // Per in-game hour.
        assert_eq!(
            sanity_flag(400.0, 7_200, Some(120), 200.0).as_deref(),
            Some("Average speed over 150 km/h")
        );
        // A long real delivery: hundreds of km per real hour, fine per in-game hour.
        assert_eq!(sanity_flag(2_455.2, 8_797, Some(2_790), 52.8), None);
        // Kilometres with no game time.
        assert_eq!(
            sanity_flag(50.0, 600, Some(0), 0.0).as_deref(),
            Some("Average speed over 150 km/h")
        );
        // More km per real hour than any time scale allows, whatever the game time says.
        assert_eq!(
            sanity_flag(3_500.0, 3_600, Some(2_880), 72.9).as_deref(),
            Some("Average speed over 150 km/h")
        );
        // No game time (recorded before 0.11): only the real-time limit.
        assert_eq!(sanity_flag(2_455.2, 8_797, None, 1_004.7), None);
        assert_eq!(
            sanity_flag(3_500.0, 3_600, None, 3_500.0).as_deref(),
            Some("Average speed over 150 km/h")
        );
        assert_eq!(
            sanity_flag(0.4, 600, Some(10), 2.4).as_deref(),
            Some("Distance under 1 km")
        );
        assert_eq!(
            sanity_flag(0.5, 0, Some(0), 0.0).as_deref(),
            Some("Distance under 1 km")
        );
        assert_eq!(
            sanity_flag(0.9, 1, Some(0), 0.0).as_deref(),
            Some("Distance under 1 km; Average speed over 150 km/h")
        );
    }

    #[tokio::test]
    async fn only_telemetry_jobs_are_sanity_flagged() {
        let pool = test_pool().await;
        let mut fast = sample_job(None);
        fast.distance_km = 500.0;
        fast.duration_sec = 7_200;
        fast.game_duration_min = Some(120);
        fast.source = JobSource::Telemetry;
        let flagged = insert_job(&pool, fast.clone()).await.unwrap();
        assert!(flagged.flagged);
        assert_eq!(
            flagged.flag_reason.as_deref(),
            Some("Average speed over 150 km/h")
        );

        fast.source = JobSource::Manual;
        let manual = insert_job(&pool, fast).await.unwrap();
        assert!(!manual.flagged);
        assert_eq!(manual.flag_reason, None);
    }

    #[tokio::test]
    async fn impossible_numbers_are_refused_by_hand_and_limited_when_recorded() {
        let pool = test_pool().await;
        let base = sample_job(None);
        type Change = fn(&mut NewJob);
        let cases: [(&str, Change); 8] = [
            ("income", |j| j.declared_income = i64::MAX),
            ("income", |j| j.declared_income = i64::MIN),
            ("distance", |j| j.distance_km = 1e300),
            ("distance", |j| j.distance_km = -1.0),
            ("distance", |j| j.distance_km = f64::NAN),
            ("time", |j| j.duration_sec = i64::MAX),
            ("time", |j| j.duration_sec = -1),
            ("cargo weight", |j| j.cargo_mass_kg = f64::INFINITY),
        ];
        for (field, change) in cases {
            let mut job = base.clone();
            change(&mut job);
            let error = insert_job(&pool, job.clone()).await.unwrap_err();
            assert_eq!(
                error.to_string(),
                format!("This isn't possible for one job: {field}.")
            );
            job.source = JobSource::Telemetry;
            let kept = insert_job(&pool, job).await.unwrap();
            assert!((-MAX_MONEY..=MAX_MONEY).contains(&kept.declared_income));
            assert!((0.0..=MAX_JOB_KM).contains(&kept.distance_km), "{field}");
            assert!((0..=MAX_JOB_SEC).contains(&kept.duration_sec));
            assert!((0.0..=MAX_CARGO_KG).contains(&kept.cargo_mass_kg));
        }
        // The most the plugins can report is kept as it is.
        let mut job = base;
        job.source = JobSource::Telemetry;
        job.declared_income = i64::from(i32::MAX);
        let kept = insert_job(&pool, job).await.unwrap();
        assert_eq!(kept.declared_income, i64::from(i32::MAX));
    }

    #[test]
    fn avg_speed_basic_math() {
        assert!((compute_avg_speed(290.0, 14_400, None) - 72.5).abs() < 1e-9);
        assert!((compute_avg_speed(290.0, 600, Some(240)) - 72.5).abs() < 1e-9);
    }

    #[tokio::test]
    async fn inserting_manual_job_computes_avg_speed_and_updates_truck() {
        let pool = test_pool().await;
        let job = insert_job(&pool, sample_job(None)).await.unwrap();
        assert!(job.id.starts_with("job_"));
        assert!((job.avg_speed_kmh - 72.5).abs() < 1e-9);
        assert_eq!(job.source, JobSource::Manual);
        assert!(!job.flagged);

        let (total_jobs, total_distance): (i64, f64) =
            sqlx::query_as("SELECT total_jobs, total_distance_km FROM trucks WHERE id = ?")
                .bind(truck_id("Scania", "R 730"))
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(total_jobs, 1);
        // No driving session, so the job's own 290 km counts.
        assert_eq!(total_distance, 290.0);
    }

    #[tokio::test]
    async fn telemetry_job_links_to_session_and_both_contribute_to_truck() {
        let pool = test_pool().await;
        let session = insert_session(
            &pool,
            NewSession {
                kind: SessionKind::Job,
                truck_make: Some("Scania".into()),
                truck_model: Some("R 730".into()),
                start_odometer: 100.0,
                end_odometer: 390.0,
                started_at: Utc.with_ymd_and_hms(2026, 5, 1, 10, 0, 0).unwrap(),
                ended_at: Utc.with_ymd_and_hms(2026, 5, 1, 14, 0, 0).unwrap(),
                status: SessionStatus::Completed,
            },
        )
        .await
        .unwrap();

        let mut input = sample_job(Some(session.id.clone()));
        input.source = JobSource::Telemetry;
        let job = insert_job(&pool, input).await.unwrap();
        assert_eq!(job.session_id.as_deref(), Some(session.id.as_str()));

        let (total, delivery, free_roam, jobs): (f64, f64, f64, i64) = sqlx::query_as(
            "SELECT total_distance_km, total_delivery_distance, total_free_roam_distance, total_jobs
               FROM trucks WHERE id = ?",
        )
        .bind(truck_id("Scania", "R 730"))
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(total, 290.0);
        assert_eq!(delivery, 290.0);
        assert_eq!(free_roam, 0.0);
        assert_eq!(jobs, 1);
    }

    #[tokio::test]
    async fn fetch_jobs_paginates_and_orders_newest_first() {
        let pool = test_pool().await;
        for hour in [8u32, 10, 12] {
            let mut input = sample_job(None);
            input.completed_at = Utc.with_ymd_and_hms(2026, 5, 1, hour, 0, 0).unwrap();
            insert_job(&pool, input).await.unwrap();
        }

        let page = fetch_jobs(
            &pool,
            JobFilter {
                limit: Some(2),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(page.total, 3);
        assert_eq!(page.items.len(), 2);
        assert_eq!(
            page.items[0].completed_at,
            Utc.with_ymd_and_hms(2026, 5, 1, 12, 0, 0).unwrap()
        );
    }

    #[tokio::test]
    async fn fetch_jobs_search_matches_city_and_cargo() {
        let pool = test_pool().await;
        let mut a = sample_job(None);
        a.source_city = "Hamburg".into();
        a.cargo_name = "Containers".into();
        insert_job(&pool, a).await.unwrap();

        let mut b = sample_job(None);
        b.source_city = "Paris".into();
        b.cargo_name = "Logs".into();
        insert_job(&pool, b).await.unwrap();

        let only_paris = fetch_jobs(
            &pool,
            JobFilter {
                search: Some("paris".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(only_paris.total, 1);
        assert_eq!(only_paris.items[0].source_city, "Paris");

        let by_cargo = fetch_jobs(
            &pool,
            JobFilter {
                search: Some("contain".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(by_cargo.total, 1);
        assert_eq!(by_cargo.items[0].cargo_name, "Containers");
    }

    #[tokio::test]
    async fn fetch_jobs_filters_by_status_and_date_range() {
        let pool = test_pool().await;
        let mut delivered = sample_job(None);
        delivered.status = JobStatus::Delivered;
        delivered.completed_at = Utc.with_ymd_and_hms(2026, 5, 1, 10, 0, 0).unwrap();
        insert_job(&pool, delivered).await.unwrap();

        let mut late = sample_job(None);
        late.status = JobStatus::Late;
        late.completed_at = Utc.with_ymd_and_hms(2026, 5, 2, 10, 0, 0).unwrap();
        insert_job(&pool, late).await.unwrap();

        let only_late = fetch_jobs(
            &pool,
            JobFilter {
                status: Some(JobStatus::Late),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(only_late.total, 1);
        assert_eq!(only_late.items[0].status, JobStatus::Late);

        let only_first_day = fetch_jobs(
            &pool,
            JobFilter {
                from: Some(Utc.with_ymd_and_hms(2026, 5, 1, 0, 0, 0).unwrap()),
                to: Some(Utc.with_ymd_and_hms(2026, 5, 2, 0, 0, 0).unwrap()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(only_first_day.total, 1);
        assert_eq!(only_first_day.items[0].status, JobStatus::Delivered);
    }

    #[tokio::test]
    async fn fetch_jobs_filters_by_truck() {
        let pool = test_pool().await;
        insert_job(&pool, sample_job(None)).await.unwrap();
        let mut volvo = sample_job(None);
        volvo.truck_make = Some("Volvo".into());
        volvo.truck_model = Some("FH16".into());
        volvo.dest_city = "Oslo".into();
        insert_job(&pool, volvo).await.unwrap();
        // Same make, another model: must not match.
        let mut other_scania = sample_job(None);
        other_scania.truck_model = Some("S 730".into());
        insert_job(&pool, other_scania).await.unwrap();

        let page = fetch_jobs(
            &pool,
            JobFilter {
                truck_make: Some("Volvo".into()),
                truck_model: Some("FH16".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(page.total, 1);
        assert_eq!(page.items[0].dest_city, "Oslo");

        // The truck filter stacks with the others.
        let page = fetch_jobs(
            &pool,
            JobFilter {
                truck_make: Some("Scania".into()),
                truck_model: Some("R 730".into()),
                search: Some("Berlin".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(page.total, 1);
        assert_eq!(page.items[0].truck_model.as_deref(), Some("R 730"));
    }

    #[tokio::test]
    async fn fetch_job_returns_none_for_unknown_id() {
        let pool = test_pool().await;
        let found = fetch_job(&pool, "job_nope").await.unwrap();
        assert!(found.is_none());
    }

    #[tokio::test]
    async fn patch_job_updates_only_provided_fields() {
        let pool = test_pool().await;
        let job = insert_job(&pool, sample_job(None)).await.unwrap();

        let patched = patch_job(
            &pool,
            &job.id,
            JobPatch {
                notes: Some("updated note".into()),
                flagged: None,
                flag_reason: None,
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(patched.notes.as_deref(), Some("updated note"));
        assert!(!patched.flagged);

        let patched2 = patch_job(
            &pool,
            &job.id,
            JobPatch {
                notes: None,
                flagged: Some(true),
                flag_reason: Some("avg speed > 150".into()),
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(patched2.notes.as_deref(), Some("updated note")); // unchanged
        assert!(patched2.flagged);
        assert_eq!(patched2.flag_reason.as_deref(), Some("avg speed > 150"));
    }

    #[tokio::test]
    async fn patch_job_empty_patch_is_a_noop() {
        let pool = test_pool().await;
        let job = insert_job(&pool, sample_job(None)).await.unwrap();
        let patched = patch_job(&pool, &job.id, JobPatch::default())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(patched.notes, job.notes);
        assert_eq!(patched.flagged, job.flagged);
    }

    #[tokio::test]
    async fn delete_job_drops_count_keeps_session_distance() {
        let pool = test_pool().await;
        let session = insert_session(
            &pool,
            NewSession {
                kind: SessionKind::Job,
                truck_make: Some("Scania".into()),
                truck_model: Some("R 730".into()),
                start_odometer: 0.0,
                end_odometer: 200.0,
                started_at: Utc.with_ymd_and_hms(2026, 5, 1, 10, 0, 0).unwrap(),
                ended_at: Utc.with_ymd_and_hms(2026, 5, 1, 13, 0, 0).unwrap(),
                status: SessionStatus::Completed,
            },
        )
        .await
        .unwrap();
        let mut input = sample_job(Some(session.id.clone()));
        input.source = JobSource::Telemetry;
        let job = insert_job(&pool, input).await.unwrap();

        remove_job(&pool, &job.id).await.unwrap();

        // Session row survives — the km still happened.
        let (total, delivery, jobs): (f64, f64, i64) = sqlx::query_as(
            "SELECT total_distance_km, total_delivery_distance, total_jobs
               FROM trucks WHERE id = ?",
        )
        .bind(truck_id("Scania", "R 730"))
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(total, 200.0);
        assert_eq!(delivery, 200.0);
        assert_eq!(jobs, 0);
    }

    #[tokio::test]
    async fn delete_unknown_job_is_noop() {
        let pool = test_pool().await;
        remove_job(&pool, "job_nope").await.unwrap();
    }
}

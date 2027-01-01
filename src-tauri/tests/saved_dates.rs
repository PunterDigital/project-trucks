//! Dates in people's databases must keep reading exactly as they always did (#7800).
//!
//! `fixtures/v0.15.0-dates.sql` holds rows written by v0.15.0, the last version that used chrono,
//! and `fixtures/v0.15.0-dates.json` what that version read back from them: every page's JSON, the
//! CSV, filters, statistics and the saved job in progress. Both files were made by running this same
//! file against v0.15.0's code. Don't regenerate them with newer code: that would prove nothing.
//!
//! Everything goes in and out as JSON, so nothing here depends on a date library.

use projecttrucks_lib::commands::expenses::insert_expense_row;
use projecttrucks_lib::commands::export::jobs_csv;
use projecttrucks_lib::commands::jobs::{fetch_jobs, insert_job};
use projecttrucks_lib::commands::sessions::{fetch_sessions, insert_session};
use projecttrucks_lib::commands::stats::{fetch_dashboard_stats, fetch_truck_stats};
use projecttrucks_lib::commands::trucks::fetch_trucks;
use projecttrucks_lib::db::migrate;
use projecttrucks_lib::telemetry::state_machine::JobInProgress;
use serde_json::{json, Value};
use sqlx::sqlite::{SqlitePool, SqlitePoolOptions};
use sqlx::Row;
use std::path::PathBuf;

/// What the app was given as the start and end of a job. The first ones are what the Add job form
/// sends, the rest are precisions, offsets and years a clock or a typing mistake can produce.
const JOBS: [(&str, &str); 14] = [
    ("2026-05-01T08:00:00.000Z", "2026-05-01T12:00:00.000Z"),
    ("2026-05-02T08:00:00.000Z", "2026-05-02T23:59:59.999Z"),
    // Around one second: as text, these must sort in the order they happened.
    ("2026-05-01T12:00:00Z", "2026-05-03T12:00:00Z"),
    ("2026-05-01T12:00:00Z", "2026-05-03T12:00:00.120Z"),
    ("2026-05-01T12:00:00Z", "2026-05-03T12:00:00.5Z"),
    ("2026-05-01T12:00:00Z", "2026-05-03T12:00:00.999999Z"),
    ("2026-05-01T12:00:00.1234567Z", "2026-05-03T12:00:01Z"),
    (
        "2026-05-01T12:00:00.000000001Z",
        "2026-05-03T12:00:01.100200300Z",
    ),
    ("2026-05-04T01:30:00+02:00", "2026-05-04T23:30:00-05:30"),
    ("2024-02-29T00:00:00Z", "2024-02-29T23:59:59Z"),
    ("2025-12-31T22:00:00Z", "2026-01-01T00:00:00Z"),
    ("1969-12-31T23:59:59.250Z", "1970-01-01T00:00:00Z"),
    // A typed year of 202 or 20266.
    ("0202-05-01T08:00:00.000Z", "0202-05-01T12:00:00.000Z"),
    ("+020266-05-01T08:00:00.000Z", "+020266-05-01T12:00:00.500Z"),
];

/// Ways another tool may have written a date into the file; the app has always read them.
const BY_HAND: [&str; 12] = [
    "2026-05-05 08:00:00",
    "2026-05-05 08:00:00.250",
    "2026-05-05 08:00",
    "2026-05-05 08:00Z",
    "2026-05-05 08:00+01:00",
    "2026-05-05 08:00:00Z",
    "2026-05-05 08:00:00.5-03:30",
    "2026-05-05T08:00",
    "2026-05-05T08:00Z",
    "2026-05-05T08:00+01:00",
    "2026-05-05T08:00:00.25",
    "2026-05-05T08:00:00.000Z",
];

/// The job in progress, as v0.15.0 saves it in the settings table.
const ACTIVE_JOB: &str = r#"{"job":{"income":4478,"deadline":"0001-01-09T03:34:00","sourceCity":"Hamburg","destinationCity":"Berlin","sourceCompany":"LKW Log","destinationCompany":"Stokes","cargoId":"steel","cargoName":"Steel coils","cargoMassKg":22000.0,"routeDistanceKm":120.5,"routeTimeMinutes":95},"truck_make":"Volvo","truck_model":"FH4","start_odometer_km":1234.5,"started_at":"2026-12-28T18:04:05.123456700","started_game_time":"0001-01-08T10:30:00","wear":{"fuel_used_l":12.5,"damage":0.25,"tracked":true},"expenses":[{"kind":"TOLL","amount":19,"detail":null,"at":"2026-12-28T18:10:00.500","truckMake":"Volvo","truckModel":"FH4"},{"kind":"FINE","amount":400,"detail":"speeding_camera","at":"2026-12-28T18:11:00","truckMake":"Volvo","truckModel":"FH4"}]}"#;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

async fn empty_db() -> SqlitePool {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    migrate(&pool).await.unwrap();
    pool
}

/// Write everything above through the app's own code.
async fn fill(pool: &SqlitePool) {
    for (i, (started, completed)) in JOBS.iter().enumerate() {
        let job = json!({
            "sessionId": null, "truckMake": "Scania", "truckModel": "R 730",
            "sourceCity": "Hamburg", "sourceCompany": "A", "destCity": "Berlin", "destCompany": "B",
            "cargoId": format!("in-{i:02}"), "cargoName": "Logs", "cargoMassKg": 18000.0,
            "declaredIncome": 1000, "distanceKm": 100.0 + i as f64, "durationSec": 14400,
            "fuelUsedL": null, "damageDelta": null,
            "startedAt": started, "completedAt": completed,
            "status": "DELIVERED", "source": "MANUAL", "notes": null
        });
        insert_job(pool, serde_json::from_value(job).unwrap())
            .await
            .unwrap();
        let session = json!({
            "kind": "FREE_ROAM", "truckMake": "Volvo", "truckModel": "FH4",
            "startOdometer": i as f64, "endOdometer": 10.0 + 2.0 * i as f64,
            "startedAt": started, "endedAt": completed, "status": "COMPLETED"
        });
        insert_session(pool, serde_json::from_value(session).unwrap())
            .await
            .unwrap();
    }
    let active: JobInProgress = serde_json::from_str(ACTIVE_JOB).unwrap();
    let mut conn = pool.acquire().await.unwrap();
    for expense in &active.expenses {
        insert_expense_row(&mut conn, None, expense).await.unwrap();
    }
}

/// The dates as the text that is in the file, in a fixed order.
async fn raw_dates(pool: &SqlitePool) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT * FROM (
           SELECT cargo_id || ' ' || started_at || ' ' || completed_at FROM jobs
            WHERE cargo_id LIKE 'in-%' ORDER BY cargo_id)
         UNION ALL SELECT * FROM (
           SELECT start_odometer || ' ' || started_at || ' ' || ended_at FROM driving_sessions
            ORDER BY start_odometer)
         UNION ALL SELECT * FROM (SELECT kind || ' ' || occurred_at FROM expenses ORDER BY kind)",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

/// Everything the app shows or exports from these rows.
async fn read_everything(pool: &SqlitePool) -> Value {
    let jobs = |filter: Value| async move {
        fetch_jobs(pool, serde_json::from_value(filter).unwrap())
            .await
            .unwrap()
    };
    let mut filtered = Vec::new();
    for (from, to) in [
        ("2026-05-03T12:00:00.000Z", "2026-05-03T12:00:01.000Z"),
        ("2026-05-03T12:00:00.120Z", "2026-05-03T12:00:00.999999Z"),
        ("2026-05-03T14:00:00.5+02:00", "2026-05-05T08:00:00Z"),
        ("1970-01-01T00:00:00Z", "2026-01-01T00:00:00.000Z"),
    ] {
        let page = jobs(json!({ "from": from, "to": to, "limit": 100 })).await;
        let ids: Vec<_> = page.items.into_iter().map(|j| j.cargo_id).collect();
        filtered.push(json!({ "from": from, "to": to, "jobs": ids }));
    }
    let mut stats = Vec::new();
    for (now, offset) in [
        ("2026-05-05T12:00:00Z", 0),
        ("2026-05-05T12:00:00.5Z", 120),
        ("2026-05-04T23:30:00Z", -330),
        ("2026-01-15T00:30:00Z", 840),
        ("2024-03-01T00:30:00Z", -60),
        ("2026-05-31T23:59:59.999Z", 5000),
    ] {
        let query = json!({ "now": now, "utcOffsetMinutes": offset });
        let dashboard = fetch_dashboard_stats(pool, serde_json::from_value(query.clone()).unwrap())
            .await
            .unwrap();
        let mut trucks = Vec::new();
        for truck in fetch_trucks(pool).await.unwrap() {
            let query = serde_json::from_value(query.clone()).unwrap();
            trucks.push(fetch_truck_stats(pool, &truck.id, query).await.unwrap());
        }
        stats.push(json!({ "query": query, "dashboard": dashboard, "trucks": trucks }));
    }
    let sessions = fetch_sessions(pool, serde_json::from_value(json!({"limit": 100})).unwrap())
        .await
        .unwrap();
    let expenses: Vec<projecttrucks_lib::db::models::JobExpense> =
        sqlx::query_as("SELECT * FROM expenses ORDER BY occurred_at")
            .fetch_all(pool)
            .await
            .unwrap();
    let active: JobInProgress = serde_json::from_str(ACTIVE_JOB).unwrap();
    json!({
        "rawDates": raw_dates(pool).await,
        "jobs": jobs(json!({ "limit": 100 })).await,
        "filtered": filtered,
        "sessions": sessions,
        "trucks": fetch_trucks(pool).await.unwrap(),
        "expenses": expenses,
        "csv": jobs_csv(pool).await.unwrap().0,
        "stats": stats,
        "activeJob": serde_json::to_string(&active).unwrap(),
    })
}

/// The rows as INSERT statements, every value exactly as SQLite holds it.
async fn dump(pool: &SqlitePool) -> String {
    let mut sql = String::new();
    for table in ["driving_sessions", "jobs", "trucks", "expenses"] {
        let columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info(?)")
            .bind(table)
            .fetch_all(pool)
            .await
            .unwrap();
        let quoted: Vec<String> = columns.iter().map(|c| format!("quote({c})")).collect();
        let query = format!(
            "SELECT {} AS v FROM {table} ORDER BY rowid",
            quoted.join(" || ', ' || ")
        );
        for row in sqlx::query(sqlx::AssertSqlSafe(query))
            .fetch_all(pool)
            .await
            .unwrap()
        {
            let values: String = row.get("v");
            sql += &format!(
                "INSERT INTO {table} ({}) VALUES ({values});\n",
                columns.join(", ")
            );
        }
    }
    sql
}

/// Made the fixtures, with v0.15.0's code. See the top of the file before running it.
#[tokio::test]
#[ignore]
async fn write_the_fixtures() {
    let pool = empty_db().await;
    fill(&pool).await;
    for (i, date) in BY_HAND.iter().enumerate() {
        sqlx::query(
            "INSERT INTO jobs
               (id, truck_make, truck_model, source_city, source_company, dest_city, dest_company,
                cargo_id, cargo_name, cargo_mass_kg, declared_income, distance_km, duration_sec,
                avg_speed_kmh, started_at, completed_at, status, source)
             VALUES (?1, 'Scania', 'R 730', 'Oslo', 'A', 'Bergen', 'B', ?1, 'Fish', 1.0, 10, 5.0,
                     600, 30.0, ?2, ?2, 'DELIVERED', 'MANUAL')",
        )
        .bind(format!("hand-{i:02}"))
        .bind(date)
        .execute(&pool)
        .await
        .unwrap();
    }
    let read = serde_json::to_string(&read_everything(&pool).await).unwrap();
    std::fs::write(fixture("v0.15.0-dates.sql"), dump(&pool).await).unwrap();
    std::fs::write(fixture("v0.15.0-dates.json"), read + "\n").unwrap();
}

fn expected() -> Value {
    serde_json::from_str(&std::fs::read_to_string(fixture("v0.15.0-dates.json")).unwrap()).unwrap()
}

#[tokio::test]
async fn rows_written_by_v0_15_0_read_back_exactly_the_same() {
    let pool = empty_db().await;
    let sql = std::fs::read_to_string(fixture("v0.15.0-dates.sql")).unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(&pool)
        .await
        .unwrap();

    let read = read_everything(&pool).await;
    for (key, value) in expected().as_object().unwrap() {
        assert_eq!(&read[key], value, "{key} changed");
    }
}

/// New rows sit next to old ones, and SQLite compares and sorts them as text.
#[tokio::test]
async fn new_rows_get_the_same_text_as_v0_15_0_wrote() {
    let pool = empty_db().await;
    fill(&pool).await;
    assert_eq!(json!(raw_dates(&pool).await), expected()["rawDates"]);
}

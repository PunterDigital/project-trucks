//! The background task: polls the telemetry source once a second, runs the pipeline and tells the
//! frontend what happened.
//!
//! Tauri events: `telemetry:status` (a string, only when it changes), `session:created` (a
//! `DrivingSession`) and `job:created` (a `Job`). The latest status is also kept in
//! [`TelemetryStatus`] so a page that opens later can ask for it. `telemetry:job` carries the job in
//! progress (a [`CurrentJob`] or `null`) whenever it changes, kept in [`CurrentJobState`] too.
//!
//! The job in progress is saved in the settings table as it changes and picked up again when the
//! app starts (#4730), so a restart or an update mid-delivery doesn't reset it.
//!
//! When the database can't take a row (#7619), the pipeline keeps it and `telemetry:unsaved` says
//! how much is waiting (an [`Unsaved`], kept in [`UnsavedState`]). `telemetry:refused` carries the
//! number of deliveries that had to be dropped because the database will never take them.

use std::sync::Mutex;
use std::time::Duration;

use crate::dates::{ClockTime, UtcTime};
use sqlx::SqlitePool;
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::watch;

use super::current_job::{current_job, CurrentJob};
use super::pipeline::{Created, Pipeline, Unsaved};
use super::reader::{Readings, TelemetryReader};
use super::replay::Replay;
use super::state_machine::DrivingState;
use super::TelemetrySnapshot;

const POLL_INTERVAL: Duration = Duration::from_secs(1);
/// How often rows that couldn't be written are tried again while nothing is being read.
const RETRY_INTERVAL: Duration = Duration::from_secs(2);

pub const STATUS_NOT_CONNECTED: &str = "not_connected";
pub const STATUS_PARKED: &str = "parked";
pub const STATUS_FREE_ROAM: &str = "free_roam";
pub const STATUS_DELIVERY: &str = "delivery";

/// Latest value of the `telemetry:status` event, as Tauri managed state.
pub struct TelemetryStatus(pub Mutex<String>);

impl Default for TelemetryStatus {
    fn default() -> Self {
        Self(Mutex::new(STATUS_NOT_CONNECTED.to_string()))
    }
}

/// Latest value of the `telemetry:job` event.
#[derive(Default)]
pub struct CurrentJobState(pub Mutex<Option<CurrentJob>>);

/// Latest value of the `telemetry:unsaved` event.
#[derive(Default)]
pub struct UnsavedState(pub Mutex<Unsaved>);

pub enum Source {
    /// Read the plugin's memory-mapped file.
    Live,
    /// Replay a recorded sequence, one sample per `interval`.
    Replay(Replay, Duration),
}

/// Status name for the frontend: no frame means the game (or plugin) is not there; otherwise the
/// state machine says what the truck is doing.
pub fn status_name(connected: bool, state: DrivingState) -> &'static str {
    match (connected, state) {
        (false, _) => STATUS_NOT_CONNECTED,
        (true, DrivingState::NotDriving) => STATUS_PARKED,
        (true, DrivingState::FreeRoam) => STATUS_FREE_ROAM,
        (true, DrivingState::Delivery) => STATUS_DELIVERY,
    }
}

/// Run until the app exits (live) or the fixture is used up (replay).
///
/// `enabled` is the auto-capture setting. While it is false nothing is read and the status is
/// `not_connected`. Turning it off drops a live session in progress (the pipeline starts over), so
/// a drive resumed later is not stitched to the old one; a replay just pauses.
///
/// `pool` waits for a locked database, so it's only used while capture is off or a replay is over.
pub async fn run(
    app: AppHandle,
    pool: SqlitePool,
    source: Source,
    mut enabled: watch::Receiver<bool>,
) {
    // Carry on with a delivery that was running when the app last stopped (#4730).
    let mut pipeline = Pipeline::restored(&pool).await;
    let quick_pool = crate::db::telemetry_pool(&pool);
    match source {
        Source::Live => {
            // Reading has a task of its own, so it goes on while a row is being saved (#8955).
            let mut readings: Option<Readings> = None;
            loop {
                if !*enabled.borrow_and_update() {
                    if let Some(mut readings) = readings.take() {
                        // What the game did before the switch still counts.
                        readings.stop();
                        while let Some(r) = readings.next().await {
                            let frame = r.snapshot.as_ref();
                            tick(&app, &quick_pool, &mut pipeline, r.at, frame).await;
                        }
                    }
                    pipeline.stop_tracking();
                    if let Err(e) = Pipeline::forget(&pool).await {
                        tracing::warn!(error = %e, "could not clear the saved job");
                    }
                    set_status(&app, STATUS_NOT_CONNECTED);
                    set_current_job(&app, None);
                    crate::hub::live::publish(&app, None, None);
                    if !capture_changed(&app, &pool, &mut pipeline, &mut enabled).await {
                        return;
                    }
                    continue;
                }
                let current =
                    readings.get_or_insert_with(|| Readings::start(POLL_INTERVAL, game_reader()));
                let reading = tokio::select! {
                    reading = current.next() => reading,
                    changed = enabled.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        continue;
                    }
                };
                match reading {
                    Some(r) => {
                        let frame = r.snapshot.as_ref();
                        tick(&app, &quick_pool, &mut pipeline, r.at, frame).await;
                    }
                    None => {
                        tracing::error!("reading the game stopped, starting it again");
                        readings = None;
                        tokio::time::sleep(POLL_INTERVAL).await;
                    }
                }
            }
        }
        Source::Replay(replay, every) => {
            tracing::info!(
                samples = replay.samples.len(),
                "replaying telemetry fixture"
            );
            let mut interval = tokio::time::interval(every);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut started = None;
            for sample in &replay.samples {
                while !*enabled.borrow_and_update() {
                    set_status(&app, STATUS_NOT_CONNECTED);
                    set_current_job(&app, None);
                    crate::hub::live::publish(&app, None, None);
                    if !capture_changed(&app, &pool, &mut pipeline, &mut enabled).await {
                        return;
                    }
                    interval.reset();
                }
                let start = *started.get_or_insert_with(|| UtcTime::now().clock());
                interval.tick().await;
                let at = start + time::Duration::milliseconds((sample.t * 1000.0) as i64);
                tick(
                    &app,
                    &quick_pool,
                    &mut pipeline,
                    at,
                    sample.snapshot.as_ref(),
                )
                .await;
            }
            tracing::info!("telemetry replay finished");
            // Stay around so switching auto-capture off still resets the status.
            while capture_changed(&app, &pool, &mut pipeline, &mut enabled).await {
                if !*enabled.borrow_and_update() {
                    set_status(&app, STATUS_NOT_CONNECTED);
                    set_current_job(&app, None);
                    crate::hub::live::publish(&app, None, None);
                }
            }
        }
    }
}

/// Reads the plugin's frame, connecting first when the game has just started.
fn game_reader() -> impl FnMut() -> Option<TelemetrySnapshot> + Send + 'static {
    let mut reader: Option<TelemetryReader> = None;
    move || {
        if reader.is_none() {
            reader = TelemetryReader::open_any(Duration::ZERO).ok();
            if let Some(r) = &reader {
                tracing::info!(plugin = ?r.plugin(), "connected to the telemetry plugin");
            }
        }
        match reader.as_ref()?.read() {
            Ok(s) => Some(s),
            Err(e) => {
                tracing::debug!(error = %e, "telemetry read failed, reconnecting");
                reader = None;
                None
            }
        }
    }
}

/// Wait until the auto-capture setting changes (`false` = the app is going away). Rows that
/// couldn't be written yet are tried again meanwhile.
async fn capture_changed(
    app: &AppHandle,
    pool: &SqlitePool,
    pipeline: &mut Pipeline,
    enabled: &mut watch::Receiver<bool>,
) -> bool {
    while pipeline.unsaved() != Unsaved::default() {
        tokio::select! {
            changed = enabled.changed() => return changed.is_ok(),
            _ = tokio::time::sleep(RETRY_INTERVAL) => {}
        }
        let created = pipeline.flush(pool).await;
        report(app, pipeline, created);
    }
    enabled.changed().await.is_ok()
}

async fn tick(
    app: &AppHandle,
    pool: &SqlitePool,
    pipeline: &mut Pipeline,
    at: ClockTime,
    frame: Option<&TelemetrySnapshot>,
) {
    let created = pipeline.step(pool, at, frame).await;
    report(app, pipeline, created);
    set_status(app, status_name(frame.is_some(), pipeline.state()));
    let job = current_job(pipeline.active_job(), frame, pipeline.state());
    crate::hub::live::publish(app, frame, job.as_ref());
    set_current_job(app, job);
}

/// Tell the frontend which rows were written and what is still waiting.
fn report(app: &AppHandle, pipeline: &mut Pipeline, created: Vec<Created>) {
    for row in created {
        let sent = match &row {
            Created::Session(s) => app.emit("session:created", s),
            Created::Job(j) => app.emit("job:created", j),
            Created::Expense(e) => app.emit("expense:created", e),
        };
        if let Err(e) = sent {
            tracing::warn!(error = %e, "could not emit telemetry event");
        }
    }
    let refused = pipeline.take_refused();
    if refused > 0 {
        if let Err(e) = app.emit("telemetry:refused", refused) {
            tracing::warn!(error = %e, "could not emit telemetry:refused");
        }
    }
    let unsaved = pipeline.unsaved();
    let state = app.state::<UnsavedState>();
    let mut current = state.0.lock().expect("unsaved lock");
    if *current != unsaved {
        *current = unsaved;
        drop(current);
        if let Err(e) = app.emit("telemetry:unsaved", unsaved) {
            tracing::warn!(error = %e, "could not emit telemetry:unsaved");
        }
    }
}

#[tauri::command]
pub fn get_unsaved(state: tauri::State<'_, UnsavedState>) -> Unsaved {
    *state.0.lock().expect("unsaved lock")
}

fn set_current_job(app: &AppHandle, job: Option<CurrentJob>) {
    let state = app.state::<CurrentJobState>();
    let mut current = state.0.lock().expect("current job lock");
    if *current != job {
        *current = job.clone();
        drop(current);
        if let Err(e) = app.emit("telemetry:job", job) {
            tracing::warn!(error = %e, "could not emit telemetry:job");
        }
    }
}

#[tauri::command]
pub fn get_current_job(state: tauri::State<'_, CurrentJobState>) -> Option<CurrentJob> {
    state.0.lock().expect("current job lock").clone()
}

fn set_status(app: &AppHandle, name: &str) {
    let state = app.state::<TelemetryStatus>();
    let mut current = state.0.lock().expect("telemetry status lock");
    if *current != name {
        *current = name.to_string();
        drop(current);
        if let Err(e) = app.emit("telemetry:status", name) {
            tracing::warn!(error = %e, "could not emit telemetry:status");
        }
    }
}

#[tauri::command]
pub fn get_telemetry_status(state: tauri::State<'_, TelemetryStatus>) -> String {
    state.0.lock().expect("telemetry status lock").clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_names() {
        assert_eq!(
            status_name(false, DrivingState::Delivery),
            "not_connected",
            "no frame wins over a stale state"
        );
        assert_eq!(status_name(true, DrivingState::NotDriving), "parked");
        assert_eq!(status_name(true, DrivingState::FreeRoam), "free_roam");
        assert_eq!(status_name(true, DrivingState::Delivery), "delivery");
    }
}

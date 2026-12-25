//! Cron jobs for the Asnoryn SDK.
//!
//! ```ignore
//! let mut scheduler = Scheduler::new(&Config::load_prefixed("SCHEDULER_")?)?;
//! scheduler.add(Job::new("cleanup-sessions", "*/5 * * * *", cleanup_sessions))?;
//! scheduler.add(
//!     Job::new("daily-report", "0 7 * * *", send_daily_report).timeout(Duration::from_secs(300)),
//! )?;
//! scheduler.run_until(tokio::signal::ctrl_c()).await;
//! ```
//!
//! Schedules are cron expressions with 5 fields (minute precision) or 6 (a leading
//! seconds field), evaluated in `SCHEDULER_TIMEZONE`. Change them without a code
//! change through env:
//!
//! - `SCHEDULER_ENABLED=false` runs no job, e.g. on all replicas but one;
//! - `SCHEDULER_JOB_CLEANUP_SESSIONS="0 3 * * *"` replaces the schedule of the
//!   `cleanup-sessions` job, `=off` disables it.
//!
//! Each run gets its own request id (`Mandatory::current()`, in logs as
//! `request_id`) and, with the `otel` feature, its own trace in Tempo.

mod run;

use std::fmt::{self, Display};
use std::future::Future;
use std::pin::Pin;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use asnoryn_config::Config;
use asnoryn_core::error::{AsnorynError, Result};
use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use croner::Cron;
use serde::Deserialize;
use tokio::sync::watch;
use tokio::task::JoinSet;

/// Can be bound from env, e.g. `Config::load_prefixed::<SchedulerConfig>("SCHEDULER_")`
/// reads `SCHEDULER_TIMEZONE` and `SCHEDULER_ENABLED`. Every field has a default.
#[derive(Debug, Clone, Deserialize)]
pub struct SchedulerConfig {
    /// IANA name the schedules are evaluated in, e.g. `Asia/Jakarta`. Default `UTC`.
    #[serde(default = "default_timezone")]
    pub timezone: String,
    /// `false` runs no job, e.g. on every replica but the one meant to run them.
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

fn default_timezone() -> String {
    "UTC".to_string()
}

fn default_enabled() -> bool {
    true
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        Self {
            timezone: default_timezone(),
            enabled: default_enabled(),
        }
    }
}

type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;
type Handler = Arc<dyn Fn() -> BoxFuture<std::result::Result<(), String>> + Send + Sync>;

/// A named job: what to run and when.
pub struct Job {
    name: String,
    schedule: String,
    handler: Handler,
    timeout: Option<Duration>,
    allow_overlap: bool,
}

impl Job {
    /// `schedule` is the default cron expression; `SCHEDULER_JOB_<NAME>` overrides it.
    /// `handler` returns `Result<(), E>`; an `Err` is logged and the job keeps its
    /// schedule.
    pub fn new<F, Fut, E>(name: impl Into<String>, schedule: impl Into<String>, handler: F) -> Self
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = std::result::Result<(), E>> + Send + 'static,
        E: Display + Send + 'static,
    {
        let handler: Handler = Arc::new(move || {
            let run = handler();
            Box::pin(async move { run.await.map_err(|e| e.to_string()) })
        });

        Self {
            name: name.into(),
            schedule: schedule.into(),
            handler,
            timeout: None,
            allow_overlap: false,
        }
    }

    /// A run still going after `timeout` is cancelled and counts as failed.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// Start a run even while the previous one is still going. By default that run
    /// is skipped.
    pub fn allow_overlap(mut self) -> Self {
        self.allow_overlap = true;
        self
    }
}

impl fmt::Debug for Job {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Job")
            .field("name", &self.name)
            .field("schedule", &self.schedule)
            .field("timeout", &self.timeout)
            .field("allow_overlap", &self.allow_overlap)
            .finish_non_exhaustive()
    }
}

/// A job ready to run: its schedule parsed, after the env override.
struct Scheduled {
    name: String,
    schedule: String,
    cron: Cron,
    handler: Handler,
    timeout: Option<Duration>,
    allow_overlap: bool,
}

#[derive(Debug)]
pub struct Scheduler {
    timezone: Tz,
    enabled: bool,
    jobs: Vec<Arc<Scheduled>>,
}

impl fmt::Debug for Scheduled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Scheduled")
            .field("name", &self.name)
            .field("schedule", &self.schedule)
            .finish_non_exhaustive()
    }
}

impl Scheduler {
    pub fn new(config: &SchedulerConfig) -> Result<Self> {
        let timezone = config.timezone.parse::<Tz>().map_err(|_| {
            AsnorynError::Config(format!(
                "Unknown scheduler timezone {:?}, expected an IANA name like Asia/Jakarta",
                config.timezone
            ))
        })?;

        Ok(Self {
            timezone,
            enabled: config.enabled,
            jobs: Vec::new(),
        })
    }

    /// Fails on an invalid schedule or a job name added twice. A job disabled with
    /// `SCHEDULER_JOB_<NAME>=off` is accepted and never runs.
    pub fn add(&mut self, job: Job) -> Result<&mut Self> {
        if self.jobs.iter().any(|scheduled| scheduled.name == job.name) {
            return Err(AsnorynError::Config(format!("Job {:?} is added twice", job.name)));
        }

        let key = override_key(&job.name);
        let schedule = match Config::get(&key) {
            Some(value) if is_off(&value) => {
                tracing::info!(job = job.name, env = key, "job disabled");
                return Ok(self);
            }
            Some(value) => value,
            None => job.schedule,
        };

        let cron = Cron::from_str(&schedule).map_err(|e| {
            AsnorynError::Config(format!("Invalid schedule {schedule:?} for job {:?}: {e}", job.name))
        })?;

        self.jobs.push(Arc::new(Scheduled {
            name: job.name,
            schedule,
            cron,
            handler: job.handler,
            timeout: job.timeout,
            allow_overlap: job.allow_overlap,
        }));
        Ok(self)
    }

    /// When each enabled job runs next, in the scheduler's timezone.
    pub fn next_runs(&self) -> Vec<(String, Option<DateTime<Tz>>)> {
        let now = Utc::now();
        self.jobs
            .iter()
            .map(|job| (job.name.clone(), next_run(&job.cron, self.timezone, now)))
            .collect()
    }

    /// Runs the jobs until the process ends.
    pub async fn run(self) {
        self.run_until(std::future::pending::<()>()).await;
    }

    /// Runs the jobs until `shutdown` completes, e.g. `tokio::signal::ctrl_c()`, then
    /// starts no new run and waits for the running ones to finish.
    pub async fn run_until<S: Future>(self, shutdown: S) {
        if !self.enabled {
            tracing::info!("scheduler disabled (SCHEDULER_ENABLED=false)");
            shutdown.await;
            return;
        }

        let (stop, stopped) = watch::channel(false);
        let mut loops = JoinSet::new();
        for job in self.jobs {
            loops.spawn(job_loop(job, self.timezone, stopped.clone()));
        }

        shutdown.await;
        tracing::info!("scheduler stopping, waiting for running jobs");
        let _ = stop.send(true);
        while loops.join_next().await.is_some() {}
        tracing::info!("scheduler stopped");
    }
}

/// Sleeps until each occurrence, then starts a run; on stop, waits for its runs.
async fn job_loop(job: Arc<Scheduled>, timezone: Tz, mut stopped: watch::Receiver<bool>) {
    let mut runs = JoinSet::new();

    loop {
        let now = Utc::now();
        let Some(next) = next_run(&job.cron, timezone, now) else {
            tracing::warn!(job = job.name, schedule = job.schedule, "schedule has no next run");
            break;
        };
        tracing::info!(job = job.name, schedule = job.schedule, next_run = %next, "job scheduled");

        let wait = (next.with_timezone(&Utc) - now).to_std().unwrap_or_default();
        tokio::select! {
            _ = tokio::time::sleep(wait) => {}
            _ = stopped.changed() => break,
        }

        while runs.try_join_next().is_some() {}
        if !job.allow_overlap && !runs.is_empty() {
            tracing::warn!(job = job.name, "previous run still going, skipping this one");
            continue;
        }

        let job = job.clone();
        runs.spawn(async move { run::run_once(&job).await });
    }

    while runs.join_next().await.is_some() {}
}

/// The first occurrence strictly after `now`, in `timezone`.
fn next_run(cron: &Cron, timezone: Tz, now: DateTime<Utc>) -> Option<DateTime<Tz>> {
    cron.find_next_occurrence(&now.with_timezone(&timezone), false).ok()
}

/// `cleanup-sessions` → `SCHEDULER_JOB_CLEANUP_SESSIONS`.
fn override_key(name: &str) -> String {
    let name: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' })
        .collect();
    format!("SCHEDULER_JOB_{name}")
}

fn is_off(value: &str) -> bool {
    matches!(value.trim().to_ascii_lowercase().as_str(), "off" | "disabled" | "false")
}

#[cfg(test)]
mod tests;

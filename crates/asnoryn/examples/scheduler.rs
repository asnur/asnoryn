//! Cron jobs with schedules you can change from env, each run with its own request id.
//!
//! ENV_FILE=crates/asnoryn/examples/.env.example cargo run -p asnoryn --example scheduler --features scheduler
//!
//! Override a schedule or turn a job off without a code change:
//! SCHEDULER_JOB_HEARTBEAT="*/2 * * * * *" SCHEDULER_JOB_FLAKY_SYNC=off cargo run ...

use std::time::Duration;

use asnoryn::config::Config;
use asnoryn::logging::{self, LoggingConfig};
use asnoryn::scheduler::{Job, Scheduler, SchedulerConfig};
use asnoryn::Mandatory;

/// Every 5 seconds (6 fields: the first one is seconds). The run's request id is in
/// the log already, and in `Mandatory::current()` for HTTP calls or queue messages.
async fn heartbeat() -> Result<(), String> {
    let has_request_id = Mandatory::current().is_some_and(|m| m.request_id.is_some());
    logging::info!(has_request_id, "still alive");
    Ok(())
}

/// Fails every other run; the failure is logged and the job keeps its schedule.
async fn flaky_sync() -> Result<(), String> {
    static RUNS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let run = RUNS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    if run % 2 == 1 {
        return Err("upstream returned 503".into());
    }
    logging::info!("synced");
    Ok(())
}

/// Runs longer than its interval: the next run is skipped, never doubled.
async fn slow_report() -> Result<(), String> {
    tokio::time::sleep(Duration::from_secs(7)).await;
    logging::info!("report sent");
    Ok(())
}

#[tokio::main]
async fn main() -> asnoryn::Result<()> {
    logging::init(&Config::load_prefixed::<LoggingConfig>("LOG_")?)?;

    let mut scheduler = Scheduler::new(&Config::load_prefixed::<SchedulerConfig>("SCHEDULER_")?)?;
    scheduler
        .add(Job::new("heartbeat", "*/5 * * * * *", heartbeat))?
        .add(Job::new("flaky-sync", "*/3 * * * * *", flaky_sync))?
        .add(Job::new("slow-report", "*/5 * * * * *", slow_report).timeout(Duration::from_secs(20)))?;

    for (job, next) in scheduler.next_runs() {
        logging::info!(job, next = ?next, "next run");
    }

    // Ctrl+C stops scheduling and waits for running jobs.
    scheduler
        .run_until(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await;
    Ok(())
}

use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use asnoryn_core::mandatory::Mandatory;
use chrono::TimeZone;

use super::*;

const EVERY_SECOND: &str = "* * * * * *";

fn scheduler() -> Scheduler {
    Scheduler::new(&SchedulerConfig::default()).unwrap()
}

async fn run_for(scheduler: Scheduler, duration: Duration) {
    scheduler.run_until(tokio::time::sleep(duration)).await;
}

#[test]
fn override_key_and_off_values() {
    assert_eq!(override_key("cleanup-sessions"), "SCHEDULER_JOB_CLEANUP_SESSIONS");
    assert_eq!(override_key("report.daily v2"), "SCHEDULER_JOB_REPORT_DAILY_V2");
    assert!(is_off(" OFF ") && is_off("disabled") && is_off("false"));
    assert!(!is_off("0 3 * * *"));
}

#[test]
fn schedules_are_evaluated_in_the_timezone() {
    let cron = Cron::from_str("0 9 * * *").unwrap();
    let jakarta: Tz = "Asia/Jakarta".parse().unwrap();
    let now = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(); // 07:00 in Jakarta

    let next = next_run(&cron, jakarta, now).unwrap();
    assert_eq!(next.with_timezone(&Utc), Utc.with_ymd_and_hms(2026, 1, 1, 2, 0, 0).unwrap());
}

#[test]
fn rejects_bad_timezone_schedule_and_duplicate_names() {
    let config = SchedulerConfig { timezone: "Mars/Olympus".into(), enabled: true };
    assert!(Scheduler::new(&config).is_err_and(|e| e.to_string().contains("Mars/Olympus")));

    let mut scheduler = scheduler();
    let job = |name| Job::new(name, "*/5 * * * *", || async { Ok::<_, String>(()) });
    let bad = Job::new("bad", "every tuesday", || async { Ok::<_, String>(()) });
    assert!(scheduler.add(bad).is_err_and(|e| e.to_string().contains("every tuesday")));

    scheduler.add(job("twice")).unwrap();
    assert!(scheduler.add(job("twice")).is_err_and(|e| e.to_string().contains("added twice")));
}

#[test]
fn env_overrides_or_disables_a_job() {
    // Unique names: env vars are shared by every test in the process.
    unsafe {
        std::env::set_var("SCHEDULER_JOB_TEST_OVERRIDDEN", "0 3 * * *");
        std::env::set_var("SCHEDULER_JOB_TEST_DISABLED", "off");
    }
    let mut scheduler = scheduler();
    let noop = || async { Ok::<_, String>(()) };
    scheduler.add(Job::new("test-overridden", "*/5 * * * *", noop)).unwrap();
    scheduler.add(Job::new("test-disabled", "*/5 * * * *", noop)).unwrap();

    let names: Vec<_> = scheduler.jobs.iter().map(|job| (job.name.as_str(), job.schedule.as_str())).collect();
    assert_eq!(names, [("test-overridden", "0 3 * * *")]);
}

#[tokio::test]
async fn runs_on_schedule_each_with_its_own_request_id() {
    let request_ids = Arc::new(Mutex::new(Vec::new()));
    let seen = request_ids.clone();

    let mut scheduler = scheduler();
    scheduler
        .add(Job::new("tick", EVERY_SECOND, move || {
            let seen = seen.clone();
            async move {
                let id = Mandatory::current().and_then(|m| m.request_id);
                seen.lock().unwrap().push(id);
                Ok::<_, String>(())
            }
        }))
        .unwrap();
    run_for(scheduler, Duration::from_millis(2500)).await;

    let ids = request_ids.lock().unwrap();
    assert!(ids.len() >= 2, "ran {} times", ids.len());
    assert!(ids.iter().all(Option::is_some));
    assert_eq!(ids.iter().collect::<HashSet<_>>().len(), ids.len(), "one id per run");
}

/// Counts concurrent runs of a job that outlasts its one-second interval.
fn slow_job(name: &str, running: Arc<AtomicUsize>, peak: Arc<AtomicUsize>) -> Job {
    Job::new(name, EVERY_SECOND, move || {
        let (running, peak) = (running.clone(), peak.clone());
        async move {
            let now = running.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(now, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(1600)).await;
            running.fetch_sub(1, Ordering::SeqCst);
            Ok::<_, String>(())
        }
    })
}

#[tokio::test]
async fn overlapping_runs_are_skipped_unless_allowed() {
    let (running, no_overlap_peak) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let mut skipping = scheduler();
    skipping.add(slow_job("no-overlap", running, no_overlap_peak.clone())).unwrap();

    let (running, overlap_peak) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let mut overlapping = scheduler();
    overlapping.add(slow_job("overlap", running, overlap_peak.clone()).allow_overlap()).unwrap();

    tokio::join!(
        run_for(skipping, Duration::from_millis(3500)),
        run_for(overlapping, Duration::from_millis(3500)),
    );
    assert_eq!(no_overlap_peak.load(Ordering::SeqCst), 1);
    assert!(overlap_peak.load(Ordering::SeqCst) >= 2);
}

#[tokio::test]
async fn failing_timed_out_and_panicking_runs_do_not_stop_the_schedule() {
    let counts: Vec<Arc<AtomicUsize>> = (0..3).map(|_| Arc::new(AtomicUsize::new(0))).collect();
    let mut scheduler = scheduler();

    let failing = counts[0].clone();
    scheduler
        .add(Job::new("failing", EVERY_SECOND, move || {
            failing.fetch_add(1, Ordering::SeqCst);
            async { Err::<(), _>("database down") }
        }))
        .unwrap();

    let slow = counts[1].clone();
    scheduler
        .add(
            Job::new("slow", EVERY_SECOND, move || {
                slow.fetch_add(1, Ordering::SeqCst);
                async {
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    Ok::<_, String>(())
                }
            })
            .timeout(Duration::from_millis(200)),
        )
        .unwrap();

    let panicking = counts[2].clone();
    scheduler
        .add(Job::new("panicking", EVERY_SECOND, move || {
            panicking.fetch_add(1, Ordering::SeqCst);
            async {
                if true {
                    panic!("boom");
                }
                Ok::<_, String>(())
            }
        }))
        .unwrap();

    run_for(scheduler, Duration::from_millis(2500)).await;
    for (name, count) in ["failing", "slow", "panicking"].iter().zip(&counts) {
        assert!(count.load(Ordering::SeqCst) >= 2, "{name} ran {} times", count.load(Ordering::SeqCst));
    }
}

#[tokio::test]
async fn shutdown_waits_for_running_jobs() {
    let (started, finished) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let (s, f) = (started.clone(), finished.clone());

    let mut scheduler = scheduler();
    scheduler
        .add(Job::new("finishes", EVERY_SECOND, move || {
            let (s, f) = (s.clone(), f.clone());
            async move {
                s.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(800)).await;
                f.fetch_add(1, Ordering::SeqCst);
                Ok::<_, String>(())
            }
        }))
        .unwrap();
    run_for(scheduler, Duration::from_millis(1500)).await;

    assert!(started.load(Ordering::SeqCst) >= 1);
    assert_eq!(finished.load(Ordering::SeqCst), started.load(Ordering::SeqCst));
}

#[tokio::test]
async fn disabled_scheduler_runs_nothing() {
    let runs = Arc::new(AtomicUsize::new(0));
    let counter = runs.clone();

    let mut scheduler = Scheduler::new(&SchedulerConfig { enabled: false, ..Default::default() }).unwrap();
    scheduler
        .add(Job::new("never", EVERY_SECOND, move || {
            counter.fetch_add(1, Ordering::SeqCst);
            async { Ok::<_, String>(()) }
        }))
        .unwrap();
    run_for(scheduler, Duration::from_millis(1500)).await;

    assert_eq!(runs.load(Ordering::SeqCst), 0);
}

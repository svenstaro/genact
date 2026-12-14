//! Pretend to run the Playwright test runner
use async_trait::async_trait;
use rand::seq::IndexedRandom;
use rand::{RngExt, rng};
use yansi::Paint;

use crate::args::AppConfig;
use crate::data::{
    PLAYWRIGHT_CONDITIONS_LIST, PLAYWRIGHT_FEATURES_LIST, PLAYWRIGHT_PREDICATES_LIST,
};
use crate::io::{csleep, newline, print};
use crate::modules::Module;

pub struct Playwright;

#[async_trait(?Send)]
impl Module for Playwright {
    fn name(&self) -> &'static str {
        "playwright"
    }

    fn signature(&self) -> String {
        "npx playwright test".to_string()
    }

    async fn run(&self, appconfig: &AppConfig) {
        let mut rng = rng();
        let projects = &["chromium", "firefox", "webkit"][..rng.random_range(1..=3)];
        let num_files = rng.random_range(4..=10);
        let mut files = Vec::new();
        for feature in PLAYWRIGHT_FEATURES_LIST.sample(&mut rng, num_files) {
            let column = [2, 4].choose(&mut rng).unwrap() + 1;
            let mut line = rng.random_range(8..=20);
            let mut tests = Vec::new();
            for _ in 0..rng.random_range(1..=8) {
                let predicate = PLAYWRIGHT_PREDICATES_LIST.choose(&mut rng).unwrap();
                let condition = PLAYWRIGHT_CONDITIONS_LIST.choose(&mut rng).unwrap();
                let title = format!(
                    "tests/{feature}.spec.ts:{line}:{column} › {feature} › should {predicate} {condition}"
                );
                tests.push(title);
                line += rng.random_range(9..=30);
            }
            files.push(tests);
        }

        let workers = rng.random_range(2..=8).min(files.len() * projects.len());
        let mut worker_times: Vec<u64> =
            (0..workers).map(|_| rng.random_range(800..=2000)).collect();
        let mut results = Vec::new();
        for project in projects {
            for tests in &files {
                // Tests in a file share a worker; files run in parallel.
                let worker = worker_times.iter_mut().min().unwrap();
                for title in tests {
                    let duration = rng.random_range(800..=11000);
                    *worker += duration;
                    results.push((
                        *worker,
                        results.len() + 1,
                        format!("[{project}] › {title}"),
                        duration,
                    ));
                }
            }
        }
        results.sort_by_key(|result| result.0);
        let total = results.len();

        newline().await;
        print(format!("Running {total} tests using {workers} workers")).await;
        newline().await;
        newline().await;

        let width = total.to_string().len();
        let mut elapsed = 0;
        for (end, index, title, duration) in results {
            csleep(end - elapsed).await;
            elapsed = end;
            print(format!(
                "  {}  {}{}{}",
                Paint::green("✓"),
                Paint::new(format!("{index:>width$} ")).dim(),
                title,
                Paint::new(format!(" ({})", format_duration(duration))).dim(),
            ))
            .await;
            newline().await;
            if appconfig.should_exit() {
                return;
            }
        }

        newline().await;
        print(format!(
            "{}{}",
            Paint::new(format!("  {total} passed")).green(),
            Paint::new(format!(" ({})", format_duration(elapsed))).dim(),
        ))
        .await;
        newline().await;
    }
}

fn format_duration(ms: u64) -> String {
    match ms {
        0..=999 => format!("{ms}ms"),
        1000..=59_999 => format!("{:.1}s", ms as f64 / 1000.0),
        _ => format!("{:.1}m", ms as f64 / 60_000.0),
    }
}

//! Pretend to build a Windows console application with MSVC.
use async_trait::async_trait;
use rand::seq::IndexedRandom;
use rand::{RngExt, rng};

use crate::args::AppConfig;
use crate::io::{csleep, newline, print};
use crate::modules::Module;

pub struct Msvc;

#[async_trait(?Send)]
impl Module for Msvc {
    fn name(&self) -> &'static str {
        "msvc"
    }

    fn signature(&self) -> String {
        "cl.exe main.c".to_string()
    }

    async fn run(&self, appconfig: &AppConfig) {
        const SOURCES: &[&str] = &[
            "args", "config", "console", "format", "input", "log", "output", "path", "report",
            "utf8",
        ];
        let mut rng = rng();
        let (profile, cflags, ldflags) = if rng.random_bool(0.5) {
            ("Debug", "/Od /Z7 /MDd /D_DEBUG", "/DEBUG")
        } else {
            ("Release", "/O2 /MD /DNDEBUG", "/OPT:REF")
        };
        let count = rng.random_range(3..=SOURCES.len());
        let sources = std::iter::once("main").chain(SOURCES.sample(&mut rng, count).copied());
        let mut objects = Vec::new();
        for source in sources {
            let object = format!(r"{profile}\{source}.obj");
            print(format!(
                r"cl.exe /nologo /W4 {cflags} /c src\{source}.c /Fo{object}"
            ))
            .await;
            newline().await;
            print(format!("{source}.c")).await;
            newline().await;
            objects.push(object);
            csleep(rng.random_range(70..350)).await;
            if appconfig.should_exit() {
                return;
            }
        }

        print(format!(
            r"link.exe /NOLOGO /SUBSYSTEM:CONSOLE {ldflags} /OUT:{profile}\app.exe {} kernel32.lib",
            objects.join(" ")
        ))
        .await;
        newline().await;
        csleep(rng.random_range(300..800)).await;
    }
}

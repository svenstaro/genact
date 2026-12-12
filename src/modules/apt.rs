//! Pretend to update package lists and upgrade or install packages with apt
use async_trait::async_trait;
use rand::rngs::ThreadRng;
use rand::seq::{IndexedRandom, SliceRandom};
use rand::{RngExt, rng};
use yansi::Paint;

use crate::args::AppConfig;
use crate::data::APT_PACKAGES_LIST;
use crate::io::{csleep, dprint, erase_line, newline, print};
use crate::modules::Module;

/// apt wraps lists to the terminal; a fixed width keeps this working without one.
const WIDTH: usize = 80;

struct Distro {
    suite: &'static str,
    ubuntu: bool,
    release: &'static str,
    archive: &'static str,
    security: &'static str,
    components: &'static [&'static str],
    /// dpkg ends its messages with `…` in Ubuntu's English translation and ` ...` otherwise.
    ellipsis: &'static str,
}

static DISTROS: &[Distro] = &[
    Distro {
        suite: "bookworm",
        ubuntu: false,
        release: "12",
        archive: "http://deb.debian.org/debian",
        security: "http://deb.debian.org/debian-security",
        components: &["main", "non-free-firmware"],
        ellipsis: " ...",
    },
    Distro {
        suite: "noble",
        ubuntu: true,
        release: "24.04",
        archive: "http://archive.ubuntu.com/ubuntu",
        security: "http://security.ubuntu.com/ubuntu",
        components: &["main", "restricted", "universe", "multiverse"],
        ellipsis: "…",
    },
];

impl Distro {
    fn suites(&self) -> Vec<(&'static str, String)> {
        let s = self.suite;
        let mut suites = vec![
            (self.archive, s.to_string()),
            (self.archive, format!("{s}-updates")),
        ];
        if self.ubuntu {
            suites.push((self.archive, format!("{s}-backports")));
        }
        suites.push((self.security, format!("{s}-security")));
        suites
    }

    /// An installed version and the stable update replacing it, e.g. `1.2.3-4+deb12u5` or
    /// `1.2.3-4ubuntu0.24.04.5`.
    fn versions(&self, rng: &mut ThreadRng) -> (String, String) {
        let base = format!(
            "{}.{}.{}-{}",
            rng.random_range(0..10),
            rng.random_range(0..30),
            rng.random_range(0..20),
            rng.random_range(1..8)
        );
        let update = |n: u32| {
            if self.ubuntu {
                format!("{base}ubuntu0.{}.{n}", self.release)
            } else {
                format!("{base}+deb{}u{n}", self.release)
            }
        };
        let n = rng.random_range(2..10);
        (update(n - 1), update(n))
    }
}

struct Pkg {
    name: &'static str,
    /// Installed version, `None` for new installs.
    old: Option<String>,
    new: String,
    size: u64,
    /// `<base URL> <dist>/<component>` as shown in `Get:` lines.
    origin: String,
}

impl Pkg {
    /// Libraries are `Multi-Arch: same`, so dpkg qualifies them with the architecture.
    fn qualified(&self) -> String {
        if self.name.starts_with("lib") {
            format!("{}:amd64", self.name)
        } else {
            self.name.to_string()
        }
    }
}

/// Format a byte count like apt does in an English locale: `48.0 kB`, `1,395 kB`, `17.5 MB`.
fn size_to_str(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "kB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 10_000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if unit > 0 && value < 100.0 {
        return format!("{value:.1} {}", UNITS[unit]);
    }
    let digits = (value.round() as u64).to_string();
    let mut grouped = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(c);
    }
    format!("{grouped} {}", UNITS[unit])
}

/// Wrap package names into indented lines the way apt lists them.
fn wrap(names: &[&str]) -> Vec<String> {
    let mut lines = vec![];
    let mut current = String::from(" ");
    for name in names {
        if current.len() > 1 && current.len() + 1 + name.len() > WIDTH {
            lines.push(current);
            current = String::from(" ");
        }
        current.push(' ');
        current.push_str(name);
    }
    lines.push(current);
    lines
}

fn go(appconfig: &AppConfig) -> Option<()> {
    (!appconfig.should_exit()).then_some(())
}

async fn line<S: Into<String>>(s: S) {
    print(s).await;
    newline().await;
}

async fn type_command(rng: &mut ThreadRng, command: &str) {
    print(format!("{} ", Paint::green("$").bold())).await;
    csleep(rng.random_range(300..900)).await;
    dprint(command, rng.random_range(30..90)).await;
    newline().await;
}

/// Show `Reading package lists... 42%` until it's `Done`.
async fn status(rng: &mut ThreadRng, label: &str) {
    for pct in [0, 50] {
        erase_line().await;
        print(format!("{label}... {pct}%")).await;
        csleep(rng.random_range(30..200)).await;
    }
    erase_line().await;
    line(format!("{label}... Done")).await;
}

/// Print `Hit:` lines (no size) and `Get:` lines with apt's progress line in between, then the
/// `Fetched` summary.
async fn acquire(
    rng: &mut ThreadRng,
    appconfig: &AppConfig,
    items: &[(String, Option<u64>)],
    speed: f64,
) -> Option<()> {
    let total: u64 = items.iter().filter_map(|(_, size)| *size).sum();
    let mut done = 0;
    for (i, (desc, size)) in items.iter().enumerate() {
        let id = i + 1;
        let Some(size) = *size else {
            line(format!("Hit:{id} {desc}")).await;
            csleep(rng.random_range(30..250)).await;
            continue;
        };
        let millis = (size as f64 / speed * 1000.0).clamp(20.0, 3000.0) as u64;
        for step in 0..4 {
            let part = size * step / 4;
            erase_line().await;
            print(format!(
                "{}% [{id} {} {}/{}]",
                (done + part) * 100 / total.max(1),
                desc.rsplit(' ').next().unwrap_or_default(),
                size_to_str(part),
                size_to_str(size)
            ))
            .await;
            csleep(millis / 4).await;
        }
        erase_line().await;
        done += size;
        line(format!("Get:{id} {desc} [{}]", size_to_str(size))).await;
        go(appconfig)?;
    }
    let secs = total as f64 / speed;
    line(format!(
        "Fetched {} in {}s ({}/s)",
        size_to_str(total),
        secs.round(),
        size_to_str(speed as u64)
    ))
    .await;
    Some(())
}

async fn update(
    rng: &mut ThreadRng,
    appconfig: &AppConfig,
    distro: &Distro,
    upgradable: usize,
    speed: f64,
) -> Option<()> {
    let mut releases = vec![];
    let mut indexes = vec![];
    for (url, dist) in distro.suites() {
        // The security suite always has news, so there's always something to fetch.
        if !dist.ends_with("-security") && rng.random_bool(0.5) {
            releases.push((format!("{url} {dist} InRelease"), None));
            continue;
        }
        releases.push((
            format!("{url} {dist} InRelease"),
            Some(rng.random_range(40_000..140_000)),
        ));
        for comp in distro.components {
            if rng.random_bool(0.6) {
                let size = rng.random_range(8.0_f64..16.0).exp() as u64;
                indexes.push((format!("{url} {dist}/{comp} amd64 Packages"), Some(size)));
            }
        }
    }
    // apt downloads in parallel: InRelease files come back first, then the indexes.
    indexes.shuffle(rng);
    releases.extend(indexes);
    acquire(rng, appconfig, &releases, speed).await?;
    status(rng, "Reading package lists").await;
    status(rng, "Building dependency tree").await;
    status(rng, "Reading state information").await;
    line(format!(
        "{upgradable} packages can be upgraded. Run 'apt list --upgradable' to see them."
    ))
    .await;
    Some(())
}

async fn dpkg(
    rng: &mut ThreadRng,
    appconfig: &AppConfig,
    distro: &Distro,
    packages: &mut [Pkg],
) -> Option<()> {
    let ellipsis = distro.ellipsis;
    let dots = ellipsis.trim_start();
    packages.shuffle(rng);
    for pct in (0..=100).step_by(10) {
        print(format!("\r(Reading database{ellipsis} {pct}%")).await;
        csleep(rng.random_range(10..40)).await;
    }
    erase_line().await;
    line(format!(
        "(Reading database{ellipsis} {} files and directories currently installed.)",
        rng.random_range(40_000..400_000)
    ))
    .await;

    // apt numbers the archives it hands to dpkg with just enough digits.
    let width = packages.len().saturating_sub(1).to_string().len();
    for (i, pkg) in packages.iter().enumerate() {
        let mut file = format!("{}_{}_amd64.deb", pkg.name, pkg.new);
        if packages.len() > 1 {
            file = format!("{i:0width$}-{file}");
        }
        if pkg.old.is_none() {
            line(format!(
                "Selecting previously unselected package {}.",
                pkg.qualified()
            ))
            .await;
        }
        line(format!("Preparing to unpack {dots}/{file}{ellipsis}")).await;
        csleep(rng.random_range(30..300)).await;
        let over = pkg
            .old
            .as_ref()
            .map(|old| format!(" over ({old})"))
            .unwrap_or_default();
        line(format!(
            "Unpacking {} ({}){over}{ellipsis}",
            pkg.qualified(),
            pkg.new
        ))
        .await;
        csleep(rng.random_range(50..400)).await;
        go(appconfig)?;
    }

    packages.shuffle(rng);
    for pkg in packages.iter() {
        line(format!(
            "Setting up {} ({}){ellipsis}",
            pkg.qualified(),
            pkg.new
        ))
        .await;
        csleep(rng.random_range(50..600)).await;
        go(appconfig)?;
    }

    let (man_db, libc) = if distro.ubuntu {
        ("2.12.0-4build2", "2.39-0ubuntu8.6")
    } else {
        ("2.11.2-2", "2.36-9+deb12u10")
    };
    for (trigger, version) in [("man-db", man_db), ("libc-bin", libc)] {
        line(format!(
            "Processing triggers for {trigger} ({version}){ellipsis}"
        ))
        .await;
        csleep(rng.random_range(300..1500)).await;
    }
    Some(())
}

async fn session(rng: &mut ThreadRng, appconfig: &AppConfig) -> Option<()> {
    let distro = DISTROS.choose(rng).unwrap();
    let install = rng.random_bool(0.4);
    let count = if install {
        rng.random_range(1..15)
    } else {
        rng.random_range(5..50)
    };
    let names: Vec<&'static str> = APT_PACKAGES_LIST.sample(rng, count).copied().collect();
    let mut packages: Vec<Pkg> = names
        .iter()
        .map(|&name| {
            let (old, new) = distro.versions(rng);
            let (url, suite) = if install {
                (distro.archive, distro.suite.to_string())
            } else if rng.random_bool(0.5) {
                (distro.archive, format!("{}-updates", distro.suite))
            } else {
                (distro.security, format!("{}-security", distro.suite))
            };
            Pkg {
                name,
                old: (!install).then_some(old),
                new,
                size: rng.random_range(8.5_f64..15.5).exp() as u64,
                origin: format!("{url} {suite}/main"),
            }
        })
        .collect();
    let not_upgraded = if install { rng.random_range(0..30) } else { 0 };
    let speed = rng.random_range(1_000_000.0..30_000_000.0);

    type_command(rng, "sudo apt update").await;
    let upgradable = if install { not_upgraded } else { count };
    update(rng, appconfig, distro, upgradable, speed).await?;

    let mut sorted = names.clone();
    sorted.sort_unstable();
    let command = if install {
        // The first package was asked for; the rest are its dependencies.
        format!("sudo apt install {}", names[0])
    } else {
        "sudo apt upgrade".to_string()
    };
    type_command(rng, &command).await;
    status(rng, "Reading package lists").await;
    status(rng, "Building dependency tree").await;
    status(rng, "Reading state information").await;
    if install {
        if count > 1 {
            let mut deps = names[1..].to_vec();
            deps.sort_unstable();
            line("The following additional packages will be installed:").await;
            for l in wrap(&deps) {
                line(l).await;
            }
        }
        line("The following NEW packages will be installed:").await;
    } else {
        line("Calculating upgrade... Done").await;
        line("The following packages will be upgraded:").await;
    }
    for l in wrap(&sorted) {
        line(l).await;
    }
    let (upgraded, installed) = if install { (0, count) } else { (count, 0) };
    line(format!(
        "{upgraded} upgraded, {installed} newly installed, 0 to remove and {not_upgraded} not upgraded."
    ))
    .await;
    let total: u64 = packages.iter().map(|p| p.size).sum();
    line(format!("Need to get {} of archives.", size_to_str(total))).await;
    let used = if install { total * 3 } else { total / 50 };
    line(format!(
        "After this operation, {} of additional disk space will be used.",
        size_to_str(used)
    ))
    .await;
    print("Do you want to continue? [Y/n] ").await;
    csleep(rng.random_range(600..2000)).await;
    line("y").await;

    let items: Vec<(String, Option<u64>)> = packages
        .iter()
        .map(|p| {
            let desc = format!("{} amd64 {} amd64 {}", p.origin, p.name, p.new);
            (desc, Some(p.size))
        })
        .collect();
    acquire(rng, appconfig, &items, speed).await?;
    dpkg(rng, appconfig, distro, &mut packages).await
}

pub struct Apt;

#[async_trait(?Send)]
impl Module for Apt {
    fn name(&self) -> &'static str {
        "apt"
    }

    fn signature(&self) -> String {
        "sudo apt upgrade".to_string()
    }

    async fn run(&self, appconfig: &AppConfig) {
        let mut rng = rng();
        let _ = session(&mut rng, appconfig).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_match_apt() {
        assert_eq!(size_to_str(512), "512 B");
        assert_eq!(size_to_str(48_000), "48.0 kB");
        assert_eq!(size_to_str(1_395_000), "1,395 kB");
        assert_eq!(size_to_str(17_500_000), "17.5 MB");
    }
}

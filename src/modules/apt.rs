//! Pretend to run apt to refresh package lists and then upgrade or install Debian/Ubuntu packages.
//!
//! Two output styles are modeled: the classic style printed by apt 1.x/2.x (and by `apt-get` on
//! every version, including 3.x), and the modern style introduced with apt 3.0. Runs happen either
//! on a regular machine (English UTF-8 locale, `sudo`) or inside a container (C locale, root
//! prompt, debconf complaining about missing frontends).
use async_trait::async_trait;
use rand::rngs::ThreadRng;
use rand::seq::{IndexedRandom, SliceRandom};
use rand::{RngExt, rng};
use yansi::Paint;

use crate::args::AppConfig;
use crate::data::APT_PACKAGES_LIST;
use crate::generators::gen_hex_string;
use crate::io::{csleep, dprint, erase_line, newline, print};
use crate::modules::Module;

/// Real apt wraps to the terminal width. A fixed width keeps the output sane when stdout isn't a
/// terminal.
const LINE_WIDTH: usize = 80;

#[derive(Clone, Copy, PartialEq)]
enum Style {
    /// apt 1.x/2.x, and `apt-get` everywhere.
    Classic,
    /// apt 3.x: status lines are transient, lists are in columns, and there's a `Summary:` block.
    Modern,
}

#[derive(Clone, Copy)]
enum Family {
    Debian(u8),
    Ubuntu(&'static str),
    /// Kali's rolling release, which tracks Debian testing.
    Kali,
}

struct Distro {
    suite: &'static str,
    family: Family,
    has_apt3: bool,
    /// Perl version, which shows up in debconf's complaints inside containers.
    perl: &'static str,
}

static DISTROS: &[Distro] = &[
    Distro {
        suite: "bookworm",
        family: Family::Debian(12),
        has_apt3: false,
        perl: "5.36.0",
    },
    Distro {
        suite: "trixie",
        family: Family::Debian(13),
        has_apt3: true,
        perl: "5.40.1",
    },
    Distro {
        suite: "focal",
        family: Family::Ubuntu("20.04"),
        has_apt3: false,
        perl: "5.30.0",
    },
    Distro {
        suite: "jammy",
        family: Family::Ubuntu("22.04"),
        has_apt3: false,
        perl: "5.34.0",
    },
    Distro {
        suite: "noble",
        family: Family::Ubuntu("24.04"),
        has_apt3: false,
        perl: "5.38.2",
    },
    Distro {
        suite: "resolute",
        family: Family::Ubuntu("26.04"),
        has_apt3: true,
        perl: "5.40.1",
    },
    Distro {
        suite: "kali-rolling",
        family: Family::Kali,
        has_apt3: true,
        perl: "5.44.0",
    },
];

/// Mirrors that `http.kali.org` redirects to. apt downloads from several of them at once.
static KALI_MIRRORS: &[&str] = &[
    "http://http.kali.org/kali",
    "http://kali.download/kali",
    "http://mirror.us.cdn-perfprod.com/kali",
    "http://us.mirror.ionos.com/linux/distributions/kali/kali",
];

/// Security tools from the Kali archive, mixed into Kali runs.
static KALI_TOOLS: &[&str] = &[
    "aircrack-ng",
    "amass",
    "beef-xss",
    "binwalk",
    "bloodhound",
    "burpsuite",
    "dirb",
    "enum4linux",
    "evil-winrm",
    "exploitdb",
    "feroxbuster",
    "ffuf",
    "ghidra",
    "gobuster",
    "hashcat",
    "hydra",
    "impacket-scripts",
    "john",
    "kali-linux-headless",
    "kali-tools-top10",
    "metasploit-framework",
    "netexec",
    "nikto",
    "nmap",
    "radare2",
    "recon-ng",
    "responder",
    "seclists",
    "sqlmap",
    "theharvester",
    "whatweb",
    "wireshark",
    "wordlists",
    "wpscan",
    "zaproxy",
];

static TRIGGERS: &[&str] = &[
    "man-db",
    "libc-bin",
    "mailcap",
    "hicolor-icon-theme",
    "shared-mime-info",
    "desktop-file-utils",
    "dbus",
    "install-info",
    "fontconfig",
    "systemd",
    "initramfs-tools",
    "ufw",
];

/// Packages that enable a systemd service when first installed, and the unit they enable.
static SERVICES: &[(&str, &str)] = &[
    ("apache2", "apache2"),
    ("containerd", "containerd"),
    ("cron", "cron"),
    ("docker.io", "docker"),
    ("fail2ban", "fail2ban"),
    ("mariadb-server", "mariadb"),
    ("nginx", "nginx"),
    ("openssh-server", "ssh"),
    ("postgresql-15", "postgresql"),
    ("redis-server", "redis-server"),
    ("rsyslog", "rsyslog"),
    ("systemd-timesyncd", "systemd-timesyncd"),
    ("ufw", "ufw"),
    ("unattended-upgrades", "unattended-upgrades"),
];

/// When maintainer scripts ask debconf questions.
#[derive(Clone, Copy, PartialEq)]
enum Debconf {
    /// The preinst asks, so debconf complains before unpacking.
    BeforeUnpack,
    /// The postinst asks, so debconf complains after setting up.
    AfterSetup,
    Both,
}

/// Packages whose maintainer scripts ask debconf questions, as seen in real container runs.
static DEBCONF_PACKAGES: &[(&str, Debconf)] = &[
    ("console-setup", Debconf::AfterSetup),
    ("keyboard-configuration", Debconf::AfterSetup),
    ("libc6", Debconf::Both),
    ("libpam-modules", Debconf::BeforeUnpack),
    ("libpam-runtime", Debconf::AfterSetup),
    ("libpam0g", Debconf::AfterSetup),
    ("libssl3", Debconf::AfterSetup),
    ("locales", Debconf::AfterSetup),
    ("openssh-server", Debconf::AfterSetup),
    ("tzdata", Debconf::AfterSetup),
    ("unattended-upgrades", Debconf::AfterSetup),
];

/// Config files dpkg replaces on upgrade, announcing "Installing new version of config file".
static CONFFILES: &[(&str, &str)] = &[
    ("libpam-modules", "/etc/security/namespace.init"),
    ("logrotate", "/etc/logrotate.conf"),
    ("nginx-common", "/etc/nginx/mime.types"),
    ("openssh-server", "/etc/ssh/moduli"),
    ("rsyslog", "/etc/rsyslog.conf"),
];

/// Packages built as `Architecture: all` that the suffix heuristics in `arch_for` don't catch.
static ARCH_ALL: &[&str] = &[
    "adduser",
    "bash-completion",
    "ca-certificates",
    "console-setup",
    "debconf",
    "debian-archive-keyring",
    "distro-info-data",
    "firmware-linux-free",
    "fontconfig-config",
    "git-man",
    "init-system-helpers",
    "keyboard-configuration",
    "lsb-release",
    "manpages",
    "media-types",
    "ncurses-base",
    "ncurses-term",
    "netbase",
    "perl-modules-5.36",
    "sensible-utils",
    "tasksel",
    "tasksel-data",
    "tzdata",
    "ucf",
    "unattended-upgrades",
    "usr-is-merged",
    "xkb-data",
    "exploitdb",
    "seclists",
    "wordlists",
];

impl Distro {
    fn is_ubuntu(&self) -> bool {
        matches!(self.family, Family::Ubuntu(_))
    }

    fn is_kali(&self) -> bool {
        matches!(self.family, Family::Kali)
    }

    fn archive(&self) -> &'static str {
        match self.family {
            Family::Debian(_) => "http://deb.debian.org/debian",
            Family::Ubuntu(_) => "http://archive.ubuntu.com/ubuntu",
            Family::Kali => KALI_MIRRORS[0],
        }
    }

    fn security(&self) -> &'static str {
        match self.family {
            Family::Debian(_) => "http://deb.debian.org/debian-security",
            Family::Ubuntu(_) => "http://security.ubuntu.com/ubuntu",
            Family::Kali => KALI_MIRRORS[0],
        }
    }

    /// Where a package gets downloaded from. Kali spreads downloads over several mirrors.
    fn download_base(&self, rng: &mut ThreadRng) -> &'static str {
        if self.is_kali() {
            KALI_MIRRORS.choose(rng).unwrap()
        } else {
            self.archive()
        }
    }

    fn mirror_host(&self) -> &'static str {
        match self.family {
            Family::Debian(_) => "deb.debian.org",
            Family::Ubuntu(_) => "archive.ubuntu.com",
            Family::Kali => "http.kali.org",
        }
    }

    fn components(&self) -> &'static [&'static str] {
        match self.family {
            Family::Debian(_) => &["main", "non-free-firmware"],
            Family::Ubuntu(_) => &["main", "restricted", "universe", "multiverse"],
            Family::Kali => &["main", "non-free-firmware", "contrib", "non-free"],
        }
    }

    fn component(&self, rng: &mut ThreadRng) -> &'static str {
        if self.is_ubuntu() && rng.random_bool(0.3) {
            "universe"
        } else {
            "main"
        }
    }

    /// Kernel release for `update-initramfs`, where known.
    fn kernel(&self, rng: &mut ThreadRng) -> Option<String> {
        match self.suite {
            "bookworm" => Some(format!("6.1.0-{}-amd64", rng.random_range(20..42))),
            "trixie" => Some(format!("6.12.{}+deb13-amd64", rng.random_range(30..60))),
            "focal" => Some(format!("5.4.0-{}-generic", rng.random_range(150..220))),
            "jammy" => Some(format!("5.15.0-{}-generic", rng.random_range(100..140))),
            "noble" => Some(format!("6.8.0-{}-generic", rng.random_range(40..90))),
            _ => None,
        }
    }

    /// The installed version of a package whose trigger runs. Common ones are pinned to what
    /// each release actually ships.
    fn trigger_version(&self, rng: &mut ThreadRng, trigger: &str) -> String {
        match (trigger, self.suite) {
            ("man-db", "bookworm") => "2.11.2-2".to_string(),
            ("man-db", "trixie") => "2.13.1-1".to_string(),
            ("man-db", "focal") => "2.9.1-1".to_string(),
            ("man-db", "jammy") => "2.10.2-1".to_string(),
            ("libc-bin", "focal") => format!("2.31-0ubuntu9.{}", rng.random_range(9..19)),
            ("man-db", "noble") => "2.12.0-4build2".to_string(),
            ("libc-bin", "bookworm") => format!("2.36-9+deb12u{}", rng.random_range(8..16)),
            ("libc-bin", "trixie") => format!("2.41-12+deb13u{}", rng.random_range(1..8)),
            ("libc-bin", "jammy") => format!("2.35-0ubuntu3.{}", rng.random_range(10..20)),
            ("libc-bin", "noble") => format!("2.39-0ubuntu8.{}", rng.random_range(3..14)),
            ("libc-bin", "resolute") => format!("2.43-2ubuntu2.{}", rng.random_range(2..10)),
            ("libc-bin", "kali-rolling") => format!("2.43-{}", rng.random_range(6..10)),
            ("ufw", "noble") => "0.36.2-6".to_string(),
            ("mailcap", "noble") => "3.70+nmu1ubuntu1".to_string(),
            _ => gen_versions(rng, self, false).1,
        }
    }

    fn systemd_unit_dir(&self) -> &'static str {
        match self.suite {
            "bookworm" | "focal" | "jammy" => "/lib/systemd/system",
            _ => "/usr/lib/systemd/system",
        }
    }

    /// The paths perl lists when debconf fails to load `Term::ReadLine`.
    fn perl_inc(&self) -> String {
        let full = self.perl;
        let short = full
            .rsplit_once('.')
            .map_or(full, |(major_minor, _)| major_minor);
        let paths = if full < "5.32" {
            // Before Perl 5.32, Debian put perl-base at the end.
            format!(
                "/etc/perl /usr/local/lib/x86_64-linux-gnu/perl/{full} /usr/local/share/perl/{full} \
                 /usr/lib/x86_64-linux-gnu/perl5/{short} /usr/share/perl5 \
                 /usr/lib/x86_64-linux-gnu/perl/{short} /usr/share/perl/{short} \
                 /usr/local/lib/site_perl /usr/lib/x86_64-linux-gnu/perl-base"
            )
        } else {
            format!(
                "/etc/perl /usr/local/lib/x86_64-linux-gnu/perl/{full} /usr/local/share/perl/{full} \
                 /usr/lib/x86_64-linux-gnu/perl5/{short} /usr/share/perl5 \
                 /usr/lib/x86_64-linux-gnu/perl-base /usr/lib/x86_64-linux-gnu/perl/{short} \
                 /usr/share/perl/{short} /usr/local/lib/site_perl"
            )
        };
        // Perl 5.38 reworded this message.
        if full < "5.38" {
            format!("@INC contains: {paths}")
        } else {
            format!("@INC entries checked: {paths}")
        }
    }
}

/// Everything that stays the same for one run of the module.
struct Run {
    distro: &'static Distro,
    style: Style,
    /// Inside a container: C locale, root prompt, no `sudo`, debconf noise.
    container: bool,
    apt_get: bool,
    /// Run with `-y`, so apt doesn't ask before going ahead.
    assume_yes: bool,
    /// Download speed in bytes per second.
    speed: f64,
    /// What dpkg reports when it reads its database; a container image is tiny.
    installed_files: u32,
}

impl Run {
    fn new(rng: &mut ThreadRng) -> Self {
        let distro = DISTROS.choose(rng).unwrap();
        let container = rng.random_bool(0.3);
        let apt_get = rng.random_bool(if container { 0.6 } else { 0.25 });
        // `apt-get` keeps the classic output even with apt 3.x.
        let style = if distro.has_apt3 && !apt_get {
            Style::Modern
        } else {
            Style::Classic
        };
        Run {
            distro,
            style,
            container,
            apt_get,
            assume_yes: rng.random_bool(if container { 0.7 } else { 0.1 }),
            speed: rng.random_range(1_000_000.0..40_000_000.0),
            installed_files: if container {
                rng.random_range(5_000..20_000)
            } else {
                rng.random_range(40_000..400_000)
            },
        }
    }

    fn is_ubuntu(&self) -> bool {
        self.distro.is_ubuntu()
    }

    /// In a container, packages whose maintainer scripts talk to debconf trigger its complaints
    /// about missing frontends.
    fn debconf_complains(&self, pkg: &Pkg, when: Debconf) -> bool {
        self.container
            && DEBCONF_PACKAGES
                .iter()
                .any(|&(name, w)| name == pkg.name && (w == when || w == Debconf::Both))
    }

    /// Format a size; only an English locale groups thousands.
    fn size(&self, bytes: u64) -> String {
        size_to_str(bytes, !self.container)
    }

    /// How dpkg ends its progress messages. Ubuntu's English translation uses a typographic
    /// ellipsis with no space (`Setting up tar (1.35)…`); untranslated dpkg prints ` ...`.
    fn ellipsis(&self) -> &'static str {
        if self.is_ubuntu() && !self.container {
            "…"
        } else {
            " ..."
        }
    }

    fn command(&self, args: &str) -> String {
        let tool = if self.apt_get { "apt-get" } else { "apt" };
        if self.container {
            format!("{tool} {args}")
        } else {
            format!("sudo {tool} {args}")
        }
    }

    /// `(base URL, dist, third party)` entries: the distro's own suites, plus on a regular machine
    /// a random selection of the third-party repositories a typical desktop has added.
    fn sources(&self, rng: &mut ThreadRng) -> Vec<(String, String, bool)> {
        let d = self.distro;
        let s = d.suite;
        if d.is_kali() {
            let mirror = KALI_MIRRORS.choose(rng).unwrap();
            return vec![(mirror.to_string(), s.to_string(), false)];
        }
        let mut sources = vec![
            (d.archive().to_string(), s.to_string(), false),
            (d.archive().to_string(), format!("{s}-updates"), false),
        ];
        if d.is_ubuntu() {
            sources.push((d.archive().to_string(), format!("{s}-backports"), false));
        }
        sources.push((d.security().to_string(), format!("{s}-security"), false));
        if self.container {
            return sources;
        }

        let docker = if d.is_ubuntu() {
            "https://download.docker.com/linux/ubuntu"
        } else {
            "https://download.docker.com/linux/debian"
        };
        let mut third_party = vec![
            (docker, s),
            ("https://dl.google.com/linux/chrome-stable/deb", "stable"),
            ("https://packages.microsoft.com/repos/code", "stable"),
        ];
        if d.is_ubuntu() {
            third_party.push((
                "https://ppa.launchpadcontent.net/fish-shell/release-4/ubuntu",
                s,
            ));
        }
        // apt fetches in parallel, so third-party lines end up interleaved with the rest.
        for (url, dist) in third_party {
            if rng.random_bool(0.3) {
                let at = rng.random_range(1..=sources.len());
                sources.insert(at, (url.to_string(), dist.to_string(), true));
            }
        }
        sources
    }
}

struct Pkg {
    name: &'static str,
    arch: &'static str,
    /// Installed version for upgrades, `None` for new installs.
    old: Option<String>,
    new: String,
    size: u64,
    /// Already in apt's archive cache, so it isn't downloaded again.
    cached: bool,
    /// `<base URL> <dist>/<component>`, as shown in `Get:` lines.
    origin: String,
}

impl Pkg {
    /// Library packages are `Multi-Arch: same`, so dpkg shows them with an architecture qualifier.
    fn qualified(&self) -> String {
        if self.arch != "all" && self.name.starts_with("lib") {
            format!("{}:{}", self.name, self.arch)
        } else {
            self.name.to_string()
        }
    }

    fn deb_file(&self) -> String {
        // apt stores epochs URL-encoded in archive file names.
        format!(
            "{}_{}_{}.deb",
            self.name,
            self.new.replace(':', "%3a"),
            self.arch
        )
    }
}

struct Plan {
    upgrades: Vec<Pkg>,
    installs: Vec<Pkg>,
    requested: Vec<&'static str>,
    suggested: Vec<&'static str>,
    /// Upgradable but held back (kept back on Debian, phased on Ubuntu).
    held: Vec<&'static str>,
    /// Ubuntu Pro (esm-apps) updates that won't be installed.
    esm: Vec<&'static str>,
    /// Upgradable packages left alone by an `install`.
    not_upgraded: usize,
    space_delta: i64,
}

impl Plan {
    fn new(rng: &mut ThreadRng, run: &Run, install: bool) -> Self {
        let distro = run.distro;
        let n_up = if install { 0 } else { rng.random_range(5..60) };
        let n_req = if install { rng.random_range(1..4) } else { 0 };
        let n_dep = if install {
            rng.random_range(0..25)
        } else if rng.random_bool(0.3) {
            rng.random_range(1..4)
        } else {
            0
        };
        let n_sug = if install { rng.random_range(0..8) } else { 0 };
        let n_held = if !install && rng.random_bool(0.4) {
            rng.random_range(1..6)
        } else {
            0
        };
        // Ubuntu Pro's apt hook only exists on full installs of the LTS releases that use the
        // classic output.
        // 20.04 is past standard support, so its Pro output differs and isn't modeled.
        let pro = run.is_ubuntu()
            && run.style == Style::Classic
            && !run.container
            && run.distro.suite != "focal";
        let n_esm = if !install && pro && rng.random_bool(0.5) {
            rng.random_range(10..60)
        } else {
            0
        };
        // Sometimes part of the download is already cached from an earlier aborted run.
        let partly_cached = rng.random_bool(0.25);

        let total = n_up + n_req + n_dep + n_sug + n_held + n_esm;
        let mut picked: Vec<&'static str> = if distro.is_kali() {
            let tools = (total * 35 / 100).min(KALI_TOOLS.len());
            let mut picked: Vec<&'static str> = KALI_TOOLS.sample(rng, tools).copied().collect();
            picked.extend(APT_PACKAGES_LIST.sample(rng, total - tools).copied());
            picked
        } else {
            APT_PACKAGES_LIST.sample(rng, total).copied().collect()
        };
        picked.shuffle(rng);
        let mut names = picked.into_iter();
        let mut take = |n: usize| -> Vec<&'static str> { names.by_ref().take(n).collect() };

        let up_names = take(n_up);
        let requested = take(n_req);
        let dep_names = take(n_dep);
        let suggested = take(n_sug);
        let held = take(n_held);
        let esm = take(n_esm);

        let upgrades: Vec<Pkg> = up_names
            .into_iter()
            .map(|name| {
                let (old, new) = gen_versions(rng, distro, true);
                let origin = upgrade_origin(rng, distro);
                Pkg {
                    name,
                    arch: arch_for(name),
                    old,
                    new,
                    size: gen_size(rng),
                    cached: partly_cached && rng.random_bool(0.3),
                    origin,
                }
            })
            .collect();
        let installs: Vec<Pkg> = requested
            .iter()
            .chain(dep_names.iter())
            .map(|&name| {
                let (old, new) = gen_versions(rng, distro, false);
                let base = distro.download_base(rng);
                let origin = format!("{base} {}/{}", distro.suite, distro.component(rng));
                Pkg {
                    name,
                    arch: arch_for(name),
                    old,
                    new,
                    size: gen_size(rng),
                    cached: partly_cached && rng.random_bool(0.3),
                    origin,
                }
            })
            .collect();

        let up_size: u64 = upgrades.iter().map(|p| p.size).sum();
        let in_size: u64 = installs.iter().map(|p| p.size).sum();
        let space_delta = (in_size as f64 * rng.random_range(2.0..4.0)
            + up_size as f64 * rng.random_range(-0.05..0.15)) as i64;
        let not_upgraded = if install {
            rng.random_range(0..30)
        } else {
            held.len()
        };

        Plan {
            upgrades,
            installs,
            requested,
            suggested,
            held,
            esm,
            not_upgraded,
            space_delta,
        }
    }

    fn packages(&self) -> impl Iterator<Item = &Pkg> {
        self.upgrades.iter().chain(self.installs.iter())
    }

    /// What `apt update` reports as upgradable.
    fn upgradable(&self) -> usize {
        self.upgrades.len() + self.not_upgraded
    }

    /// Bytes still to download, and the total size of all archives.
    fn download_size(&self) -> (u64, u64) {
        let total = self.packages().map(|p| p.size).sum();
        let needed = self.packages().filter(|p| !p.cached).map(|p| p.size).sum();
        (needed, total)
    }

    /// Upgrades coming from the security suite, which Ubuntu Pro's apt hook counts.
    fn security_updates(&self) -> usize {
        self.upgrades
            .iter()
            .filter(|p| p.origin.contains("-security/"))
            .count()
    }

    fn dependencies(&self) -> Vec<&'static str> {
        self.installs
            .iter()
            .map(|p| p.name)
            .filter(|n| !self.requested.contains(n))
            .collect()
    }
}

fn arch_for(name: &str) -> &'static str {
    let all = ARCH_ALL.contains(&name)
        || name.starts_with("fonts-")
        || (name.starts_with("python3-") && name != "python3-apt")
        || ["-common", "-data", "-doc", "-l10n", "-runtime"]
            .iter()
            .any(|suffix| name.ends_with(suffix));
    if all { "all" } else { "amd64" }
}

fn upgrade_origin(rng: &mut ThreadRng, distro: &Distro) -> String {
    let s = distro.suite;
    let comp = distro.component(rng);
    if distro.is_kali() {
        return format!("{} {s}/{comp}", distro.download_base(rng));
    }
    if distro.is_ubuntu() {
        if rng.random_bool(0.6) {
            format!("{} {s}-updates/{comp}", distro.archive())
        } else {
            format!("{} {s}-security/{comp}", distro.security())
        }
    } else {
        match rng.random_range(0..3) {
            0 => format!("{} {s}/{comp}", distro.archive()),
            1 => format!("{} {s}-updates/{comp}", distro.archive()),
            _ => format!("{} {s}-security/{comp}", distro.security()),
        }
    }
}

fn gen_size(rng: &mut ThreadRng) -> u64 {
    // Log-uniform between ~5 kB and ~9 MB: lots of small packages, a few big ones. Now and
    // then something huge like a browser or IDE, up to ~100 MB.
    let exponent = if rng.random_bool(0.05) {
        rng.random_range(16.0_f64..18.4)
    } else {
        rng.random_range(8.5_f64..16.0)
    };
    exponent.exp() as u64
}

fn gen_upstream(rng: &mut ThreadRng) -> String {
    let version = match rng.random_range(0..4) {
        0 => format!("{}.{}", rng.random_range(0..10), rng.random_range(0..40)),
        1 => format!(
            "{}.{}.{}",
            rng.random_range(0..10),
            rng.random_range(0..30),
            rng.random_range(0..20)
        ),
        2 => format!(
            "{}.{}.{}",
            rng.random_range(10..120),
            rng.random_range(0..10),
            rng.random_range(0..10)
        ),
        _ => format!(
            "{}{:02}{:02}",
            rng.random_range(2019..2026),
            rng.random_range(1..13),
            rng.random_range(1..29)
        ),
    };
    // Repacked upstream tarballs, e.g. `1.35+dfsg`.
    if rng.random_bool(0.1) {
        format!("{version}+dfsg")
    } else {
        version
    }
}

/// Generate a Debian/Ubuntu style version, and the version it replaces if this is an upgrade.
fn gen_versions(rng: &mut ThreadRng, distro: &Distro, upgrade: bool) -> (Option<String>, String) {
    let epoch = if rng.random_bool(0.07) {
        format!("{}:", rng.random_range(1..3))
    } else {
        String::new()
    };
    let upstream = gen_upstream(rng);
    let rev = rng.random_range(1..8);
    let mut update = rng.random_range(1..6);

    // `base` is the version as released; stable updates are `prefix` followed by a counter.
    let (base, prefix) = match distro.family {
        Family::Kali => {
            // Rolling: each upload bumps the Debian revision. Some installed versions are binary
            // rebuilds (`1.0.8-6+b2`), and Kali's own packages carry `+kaliN`.
            let kali_build = rng.random_bool(0.1);
            let version = |r: u32| {
                if kali_build {
                    format!("{epoch}{upstream}+kali{r}")
                } else {
                    format!("{epoch}{upstream}-{r}")
                }
            };
            let new = version(rev + 1);
            if !upgrade {
                return (None, new);
            }
            let old = if !kali_build && rng.random_bool(0.3) {
                format!("{}+b{}", version(rev), rng.random_range(1..4))
            } else {
                version(rev)
            };
            return (Some(old), new);
        }
        Family::Debian(release) => {
            // Older releases have had more point updates.
            if release <= 12 {
                update = rng.random_range(1..16);
            }
            let base = format!("{epoch}{upstream}-{rev}");
            let prefix = format!("{base}+deb{release}u");
            (base, prefix)
        }
        Family::Ubuntu(release) => match rng.random_range(0..5) {
            0 | 1 => {
                let base = format!("{epoch}{upstream}-{rev}ubuntu{}", rng.random_range(1..5));
                let prefix = format!("{base}.");
                (base, prefix)
            }
            2 | 3 => {
                let base = format!("{epoch}{upstream}-{rev}");
                let prefix = format!("{epoch}{upstream}-{rev}ubuntu0.{release}.");
                (base, prefix)
            }
            _ => {
                // A newer upstream backported to the release, e.g. `14.2.0-4ubuntu2~24.04.2`.
                // The first upload is `~24.04.1`, so updates start counting from 2.
                let prefix = format!(
                    "{epoch}{upstream}-{rev}ubuntu{}~{release}.",
                    rng.random_range(1..5)
                );
                update += 1;
                (format!("{prefix}1"), prefix)
            }
        },
    };

    if !upgrade {
        let version = if rng.random_bool(0.7) {
            base
        } else {
            format!("{prefix}{update}")
        };
        return (None, version);
    }
    let old = if update == 1 {
        base
    } else {
        format!("{prefix}{}", update - 1)
    };
    (Some(old), format!("{prefix}{update}"))
}

/// Insert thousands separators, as apt does in an English locale.
fn group(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Format a byte count the way apt's `SizeToStr` does. `grouped` selects an English locale
/// (`1,395 kB`) over the C locale (`1395 kB`).
fn size_to_str(bytes: u64, grouped: bool) -> String {
    const UNITS: [&str; 5] = ["B", "kB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 10_000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if unit > 0 && value < 100.0 {
        format!("{value:.1} {}", UNITS[unit])
    } else if grouped {
        format!("{} {}", group(value.round() as u64), UNITS[unit])
    } else {
        format!("{} {}", value.round() as u64, UNITS[unit])
    }
}

/// Format a duration the way apt's `TimeToStr` does.
fn time_to_str(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}min {}s", secs / 60, secs % 60)
    } else {
        format!("{}h {}min {}s", secs / 3600, (secs % 3600) / 60, secs % 60)
    }
}

/// Wrap names into indented lines the way apt 2.x lists packages.
fn wrap(names: &[&str]) -> Vec<String> {
    let mut lines = vec![];
    let mut current = String::from(" ");
    for name in names {
        if current.len() > 1 && current.len() + 1 + name.len() > LINE_WIDTH {
            lines.push(current);
            current = String::from(" ");
        }
        current.push(' ');
        current.push_str(name);
    }
    if current.len() > 1 {
        lines.push(current);
    }
    lines
}

/// Lay names out the way apt 3.x lists packages: like `ls`, filled top to bottom, with as many
/// columns as fit and each column as wide as its longest name.
fn columns(names: &[&str]) -> Vec<String> {
    let n = names.len();
    for cols in (1..=n).rev() {
        let rows = n.div_ceil(cols);
        let used = n.div_ceil(rows);
        let widths: Vec<usize> = (0..used)
            .map(|c| {
                names[c * rows..((c + 1) * rows).min(n)]
                    .iter()
                    .map(|name| name.len())
                    .max()
                    .unwrap_or(0)
            })
            .collect();
        let total = 2 + widths.iter().sum::<usize>() + 2 * (used - 1);
        if total > LINE_WIDTH && cols > 1 {
            continue;
        }
        return (0..rows)
            .map(|r| {
                let mut line = String::from("  ");
                for (c, width) in widths.iter().enumerate() {
                    let Some(name) = names.get(c * rows + r) else {
                        break;
                    };
                    let last = c + 1 == used || (c + 1) * rows + r >= n;
                    if last {
                        line.push_str(name);
                    } else {
                        line.push_str(&format!("{name:<w$}", w = width + 2));
                    }
                }
                line
            })
            .collect();
    }
    vec![]
}

fn sorted(mut names: Vec<&'static str>) -> Vec<&'static str> {
    names.sort_unstable();
    names
}

fn go(appconfig: &AppConfig) -> Option<()> {
    (!appconfig.should_exit()).then_some(())
}

async fn line<S: Into<String>>(s: S) {
    print(s).await;
    newline().await;
}

async fn print_list(heading: &str, lines: Vec<String>) {
    line(heading).await;
    for l in lines {
        line(l).await;
    }
}

async fn type_command(rng: &mut ThreadRng, prompt: &str, command: &str) {
    print(prompt).await;
    csleep(rng.random_range(300..900)).await;
    dprint(command, rng.random_range(30..90)).await;
    newline().await;
    csleep(rng.random_range(200..600)).await;
}

async fn confirm(rng: &mut ThreadRng, prompt: &str) {
    print(prompt).await;
    csleep(rng.random_range(600..2000)).await;
    dprint("y", 0).await;
    newline().await;
}

/// Show a status like `Reading package lists... 42%`. apt 2.x leaves `... Done` behind; apt 3.x
/// erases the line once it's finished.
async fn status(rng: &mut ThreadRng, run: &Run, label: &str) {
    let steps = rng.random_range(1..5);
    for step in 0..steps {
        erase_line().await;
        print(format!("{label}... {}%", step * 100 / steps)).await;
        csleep(rng.random_range(30..200)).await;
    }
    erase_line().await;
    if run.style == Style::Classic {
        // apt 2.0 didn't add "... Done" to this one.
        if label == "Building dependency tree" && run.distro.suite == "focal" {
            line(label).await;
        } else {
            line(format!("{label}... Done")).await;
        }
    }
}

enum Item {
    Hit(String),
    Get {
        desc: String,
        short: String,
        size: u64,
    },
}

/// Print `Hit:`/`Get:` lines with apt's live status line between them.
async fn acquire(
    rng: &mut ThreadRng,
    appconfig: &AppConfig,
    run: &Run,
    items: &[Item],
    out_of_order: bool,
) -> Option<u64> {
    let total: u64 = items
        .iter()
        .map(|item| match item {
            Item::Get { size, .. } => *size,
            Item::Hit(_) => 0,
        })
        .sum();

    print(format!("0% [Connecting to {}]", run.distro.mirror_host())).await;
    csleep(rng.random_range(200..900)).await;
    erase_line().await;

    // With several mirrors serving in parallel, downloads finish out of order: `Get:1`, `Get:6`,
    // `Get:2`, ... Each item keeps its number, but the lines come in a shuffled order.
    let mut order: Vec<usize> = (0..items.len()).collect();
    if out_of_order {
        for i in 0..order.len() {
            let j = (i + rng.random_range(0..4)).min(order.len() - 1);
            order.swap(i, j);
        }
    }

    let mut done = 0;
    for index in order {
        let item = &items[index];
        let id = index + 1;
        match item {
            Item::Hit(desc) => {
                line(format!("Hit:{id} {desc}")).await;
                csleep(rng.random_range(30..250)).await;
            }
            Item::Get { desc, short, size } => {
                let item_ms = (*size as f64 / run.speed * 1000.0).clamp(20.0, 4000.0);
                let steps = ((item_ms / 150.0) as u64).clamp(1, 12);
                for step in 0..steps {
                    let part = size * step / steps;
                    let current_speed = run.speed * rng.random_range(0.7..1.3);
                    let left = format!(
                        "{}% [{id} {short} {}/{} {}%]",
                        (done + part) * 100 / total.max(1),
                        run.size(part),
                        run.size(*size),
                        part * 100 / size.max(&1)
                    );
                    let eta = ((total - done - part) as f64 / current_speed) as u64;
                    let right =
                        format!("{}/s {}", run.size(current_speed as u64), time_to_str(eta));
                    let pad = LINE_WIDTH.saturating_sub(left.len() + right.len()).max(1);
                    erase_line().await;
                    print(format!("{left}{}{right}", " ".repeat(pad))).await;
                    csleep(item_ms as u64 / steps).await;
                    go(appconfig)?;
                }
                erase_line().await;
                done += size;
                line(format!("Get:{id} {desc} [{}]", run.size(*size))).await;
            }
        }
        go(appconfig)?;
    }
    Some(total)
}

async fn fetched(rng: &mut ThreadRng, run: &Run, total: u64) {
    let secs = total as f64 / run.speed * rng.random_range(1.05..1.4);
    line(format!(
        "Fetched {} in {} ({}/s)",
        run.size(total),
        time_to_str(secs.round() as u64),
        run.size((total as f64 / secs.max(0.001)) as u64)
    ))
    .await;
}

async fn update(
    rng: &mut ThreadRng,
    appconfig: &AppConfig,
    run: &Run,
    upgradable: usize,
) -> Option<()> {
    let distro = run.distro;
    // Desktops with 32-bit support enabled (Steam, Wine, …) also fetch i386 indexes.
    let i386 = !run.container && rng.random_bool(0.3);
    // A fresh container has no lists yet, so it fetches everything.
    let fresh = run.container && rng.random_bool(0.7);
    let sources = run.sources(rng);
    let mut items = vec![];
    let mut index_files = vec![];
    for (url, dist, third_party) in &sources {
        // Always fetch something from the security suite so there's at least one `Get:`.
        // A rolling release changes constantly, so Kali always has new lists.
        let changed = fresh
            || distro.is_kali()
            || dist.ends_with("-security")
            || rng.random_bool(if *third_party { 0.2 } else { 0.5 });
        if !changed {
            items.push(Item::Hit(format!("{url} {dist} InRelease")));
            continue;
        }
        items.push(Item::Get {
            desc: format!("{url} {dist} InRelease"),
            short: "InRelease".to_string(),
            size: rng.random_range(40_000..140_000),
        });
        if *third_party {
            continue;
        }
        // The Debian container image only enables `main`.
        let components = if run.container && matches!(distro.family, Family::Debian(_)) {
            &["main"][..]
        } else {
            distro.components()
        };
        for comp in components {
            let always = distro.is_kali() && *comp == "main";
            if !fresh && !always && !rng.random_bool(0.6) {
                continue;
            }
            let packages_size = if distro.is_kali() && *comp == "main" {
                rng.random_range(15_000_000..25_000_000)
            } else if dist == distro.suite && !distro.is_kali() {
                rng.random_range(1_000_000..9_000_000)
            } else {
                // Log-uniform from a few hundred bytes (a quiet `-updates` suite) to ~1.5 MB.
                rng.random_range(6.5_f64..14.2).exp() as u64
            };
            let mut indexes = vec![Item::Get {
                desc: format!("{url} {dist}/{comp} amd64 Packages"),
                short: "Packages".to_string(),
                size: packages_size,
            }];
            if i386 {
                let i386_index = Item::Get {
                    desc: format!("{url} {dist}/{comp} i386 Packages"),
                    short: "Packages".to_string(),
                    size: (packages_size as f64 * rng.random_range(0.3..0.8)) as u64,
                };
                if rng.random_bool(0.5) {
                    indexes.insert(0, i386_index);
                } else {
                    indexes.push(i386_index);
                }
            }
            index_files.extend(indexes);
            // Container images drop translations and AppStream metadata.
            if run.container {
                continue;
            }
            if rng.random_bool(0.6) {
                index_files.push(Item::Get {
                    desc: format!("{url} {dist}/{comp} Translation-en"),
                    short: "Translation-en".to_string(),
                    size: packages_size / rng.random_range(3..6),
                });
            }
            if distro.is_ubuntu() && rng.random_bool(0.5) {
                index_files.push(Item::Get {
                    desc: format!("{url} {dist}/{comp} amd64 Components"),
                    short: "Components".to_string(),
                    size: packages_size / rng.random_range(4..10),
                });
            }
            if distro.is_ubuntu() && rng.random_bool(0.4) {
                index_files.push(Item::Get {
                    desc: format!("{url} {dist}/{comp} amd64 c-n-f Metadata"),
                    short: "c-n-f Metadata".to_string(),
                    size: rng.random_range(500..30_000),
                });
            }
        }
    }

    // apt downloads in parallel: all the InRelease files come back first, then the indexes in
    // whatever order they finish.
    index_files.shuffle(rng);
    items.extend(index_files);
    let total = acquire(rng, appconfig, run, &items, false).await?;
    fetched(rng, run, total).await;
    status(rng, run, "Reading package lists").await;
    if !run.apt_get {
        status(rng, run, "Building dependency tree").await;
        status(rng, run, "Reading state information").await;
        match upgradable {
            0 => line("All packages are up to date.").await,
            1 => line("1 package can be upgraded. Run 'apt list --upgradable' to see it.").await,
            n => {
                line(format!(
                    "{n} packages can be upgraded. Run 'apt list --upgradable' to see them."
                ))
                .await
            }
        }
    }
    go(appconfig)
}

/// Whether apt asks before going ahead: not with `-y`, and not when installing only what was
/// asked for.
fn asks(run: &Run, plan: &Plan, install: bool) -> bool {
    !run.assume_yes && (!install || !plan.dependencies().is_empty())
}

async fn summary_classic(rng: &mut ThreadRng, run: &Run, plan: &Plan, install: bool) {
    if !plan.esm.is_empty() {
        // Unlike apt's own lists, the Ubuntu Pro hook doesn't sort this one.
        print_list(
            "Get more security updates through Ubuntu Pro with 'esm-apps' enabled:",
            wrap(&plan.esm),
        )
        .await;
        line("Learn more about Ubuntu Pro at https://ubuntu.com/pro").await;
    }
    if !plan.held.is_empty() {
        let heading = if run.is_ubuntu() {
            "The following upgrades have been deferred due to phasing:"
        } else {
            "The following packages have been kept back:"
        };
        print_list(heading, wrap(&sorted(plan.held.clone()))).await;
    }
    let deps = plan.dependencies();
    if install && !deps.is_empty() {
        print_list(
            "The following additional packages will be installed:",
            wrap(&sorted(deps)),
        )
        .await;
    }
    if !plan.suggested.is_empty() {
        // Suggestions keep the order the packages' metadata lists them in.
        print_list("Suggested packages:", wrap(&plan.suggested)).await;
    }
    if !plan.installs.is_empty() {
        let names = plan.installs.iter().map(|p| p.name).collect();
        print_list(
            "The following NEW packages will be installed:",
            wrap(&sorted(names)),
        )
        .await;
    }
    if !plan.upgrades.is_empty() {
        let names = plan.upgrades.iter().map(|p| p.name).collect();
        print_list(
            "The following packages will be upgraded:",
            wrap(&sorted(names)),
        )
        .await;
    }
    line(format!(
        "{} upgraded, {} newly installed, 0 to remove and {} not upgraded.",
        plan.upgrades.len(),
        plan.installs.len(),
        plan.not_upgraded
    ))
    .await;
    // Ubuntu Pro's apt hook adds this line on LTS releases.
    if !plan.esm.is_empty()
        || (run.is_ubuntu() && !run.container && !install && run.distro.suite != "focal")
    {
        match plan.security_updates() {
            0 => {}
            1 => line("1 standard LTS security update").await,
            n => line(format!("{n} standard LTS security updates")).await,
        }
    }
    let (needed, total) = plan.download_size();
    if needed < total {
        line(format!(
            "Need to get {}/{} of archives.",
            run.size(needed),
            run.size(total)
        ))
        .await;
    } else {
        line(format!("Need to get {} of archives.", run.size(total))).await;
    }
    if plan.space_delta >= 0 {
        line(format!(
            "After this operation, {} of additional disk space will be used.",
            run.size(plan.space_delta as u64)
        ))
        .await;
    } else {
        line(format!(
            "After this operation, {} disk space will be freed.",
            run.size(plan.space_delta.unsigned_abs())
        ))
        .await;
    }
    if asks(run, plan, install) {
        confirm(rng, "Do you want to continue? [Y/n] ").await;
    }
}

async fn summary_modern(rng: &mut ThreadRng, run: &Run, plan: &Plan, install: bool) {
    let section = |heading: &'static str, names: Vec<&'static str>, green: bool| async move {
        if names.is_empty() {
            return;
        }
        line(heading).await;
        for l in columns(&names) {
            if green {
                line(Paint::green(&l).to_string()).await;
            } else {
                line(l).await;
            }
        }
        newline().await;
    };

    section("Not upgrading:", sorted(plan.held.clone()), false).await;
    section(
        "Upgrading:",
        sorted(plan.upgrades.iter().map(|p| p.name).collect()),
        false,
    )
    .await;
    if install {
        section("Installing:", sorted(plan.requested.clone()), true).await;
    }
    section(
        "Installing dependencies:",
        sorted(plan.dependencies()),
        true,
    )
    .await;
    // Suggestions keep the order the packages' metadata lists them in.
    section("Suggested packages:", plan.suggested.clone(), false).await;

    line("Summary:").await;
    line(format!(
        "  Upgrading: {}, Installing: {}, Removing: 0, Not Upgrading: {}",
        plan.upgrades.len(),
        plan.installs.len(),
        plan.not_upgraded
    ))
    .await;
    line(format!(
        "  Download size: {}",
        run.size(plan.download_size().0)
    ))
    .await;
    line(format!(
        "  Space needed: {} / {} available",
        // How apt 3 reports freed space is unverified, so keep this small and positive.
        run.size(if plan.space_delta > 0 {
            plan.space_delta as u64
        } else {
            rng.random_range(1..64) * 1024
        }),
        run.size(rng.random_range(5..900) * 1_000_000_000)
    ))
    .await;
    newline().await;
    if asks(run, plan, install) {
        confirm(rng, "Continue? [Y/n] ").await;
    }
}

/// What debconf prints in a container where neither `dialog` nor `Term::ReadLine` is available.
async fn debconf_noise(run: &Run, stdin_line: Option<usize>) {
    let at = |file: &str, line_no: u32| match stdin_line {
        Some(n) => format!("at {file} line {line_no}, <STDIN> line {n}."),
        None => format!("at {file} line {line_no}."),
    };
    // Line numbers in debconf's own source, which moved between versions.
    let (dialog_line, readline_line) = match run.distro.suite {
        "focal" => (76, 7),
        "bookworm" | "jammy" => (78, 7),
        _ => (79, 8),
    };
    line("debconf: unable to initialize frontend: Dialog").await;
    line(format!(
        "debconf: (No usable dialog-like program is installed, so the dialog based frontend cannot be used. {})",
        at("/usr/share/perl5/Debconf/FrontEnd/Dialog.pm", dialog_line)
    ))
    .await;
    line("debconf: falling back to frontend: Readline").await;
    line("debconf: unable to initialize frontend: Readline").await;
    line(format!(
        "debconf: (Can't locate Term/ReadLine.pm in @INC (you may need to install the Term::ReadLine module) ({}) {})",
        run.distro.perl_inc(),
        at("/usr/share/perl5/Debconf/FrontEnd/Readline.pm", readline_line)
    ))
    .await;
    line("debconf: falling back to frontend: Teletype").await;
}

async fn read_database(rng: &mut ThreadRng, run: &Run, files: u32) {
    let ellipsis = run.ellipsis();
    for pct in (5..=100).step_by(5) {
        print(format!("\r(Reading database{ellipsis} {pct}%")).await;
        csleep(rng.random_range(10..40)).await;
    }
    erase_line().await;
    line(format!(
        "(Reading database{ellipsis} {files} files and directories currently installed.)"
    ))
    .await;
}

async fn setting_up(rng: &mut ThreadRng, run: &Run, pkg: &Pkg) {
    line(format!(
        "Setting up {} ({}){}",
        pkg.qualified(),
        pkg.new,
        run.ellipsis()
    ))
    .await;
    if run.debconf_complains(pkg, Debconf::AfterSetup) {
        debconf_noise(run, None).await;
    }
    if let (Some(_), Some((_, conffile))) = (
        &pkg.old,
        CONFFILES.iter().find(|(name, _)| *name == pkg.name),
    ) && rng.random_bool(0.5)
    {
        line(format!(
            "Installing new version of config file {conffile}{}",
            run.ellipsis()
        ))
        .await;
    }
    // Maintainer scripts print their own messages, in plain ASCII.
    if pkg.name == "rsyslog" && run.distro.suite == "noble" && !run.container {
        line("info: The user `syslog' is already a member of `adm'.").await;
    }
    let service = SERVICES
        .iter()
        .find(|(name, _)| *name == pkg.name)
        .map(|(_, unit)| unit);
    if let (None, Some(unit)) = (&pkg.old, service) {
        line(format!(
            "Created symlink /etc/systemd/system/multi-user.target.wants/{unit}.service → {dir}/{unit}.service.",
            dir = run.distro.systemd_unit_dir()
        ))
        .await;
    }
    csleep(rng.random_range(50..600)).await;
}

async fn unpack(rng: &mut ThreadRng, run: &Run, pkg: &Pkg, file: &str) {
    let ellipsis = run.ellipsis();
    let dots = ellipsis.trim_start();
    line(format!("Preparing to unpack {dots}/{file}{ellipsis}")).await;
    csleep(rng.random_range(30..300)).await;
    // The package's preinst asks debconf something, and debconf can't find a frontend.
    if run.debconf_complains(pkg, Debconf::BeforeUnpack) {
        debconf_noise(run, None).await;
    }
    match &pkg.old {
        Some(old) => {
            line(format!(
                "Unpacking {} ({}) over ({old}){ellipsis}",
                pkg.qualified(),
                pkg.new
            ))
            .await
        }
        None => {
            line(format!(
                "Unpacking {} ({}){ellipsis}",
                pkg.qualified(),
                pkg.new
            ))
            .await
        }
    }
    csleep(rng.random_range(50..400)).await;
}

async fn dpkg(rng: &mut ThreadRng, appconfig: &AppConfig, run: &Run, plan: &Plan) -> Option<()> {
    let mut packages: Vec<&Pkg> = plan.packages().collect();
    packages.shuffle(rng);
    let mut files = run.installed_files;

    // Essential packages get configured right after unpacking, so apt runs dpkg once per
    // package. Otherwise it unpacks everything in one go and sets it all up afterwards.
    let one_by_one = !plan.upgrades.is_empty() && rng.random_bool(0.3);
    if one_by_one {
        // A few packages only get unpacked here and are set up at the very end. They share a
        // dpkg run with the next package, which therefore doesn't read the database again.
        let mut deferred = vec![];
        let mut database_read = false;
        for pkg in &packages {
            if pkg.old.is_none() {
                line(format!(
                    "Selecting previously unselected package {}.",
                    pkg.qualified()
                ))
                .await;
            }
            if !database_read {
                read_database(rng, run, files).await;
                // Upgrades add and remove a few files, so the count drifts between dpkg runs.
                if rng.random_bool(0.3) {
                    files = files.saturating_add_signed(rng.random_range(-2..=8));
                }
            }
            unpack(rng, run, pkg, &pkg.deb_file()).await;
            if rng.random_bool(0.12) {
                deferred.push(*pkg);
                database_read = true;
            } else {
                setting_up(rng, run, pkg).await;
                database_read = false;
            }
            go(appconfig)?;
        }
        for pkg in deferred {
            setting_up(rng, run, pkg).await;
            go(appconfig)?;
        }
    } else {
        let numbered = packages.len() > 1;
        // apt numbers the archives it hands to dpkg with just enough digits: `0-` .. `9-`, `00-` ..
        let width = packages.len().saturating_sub(1).to_string().len();
        for (i, pkg) in packages.iter().enumerate() {
            if pkg.old.is_none() {
                line(format!(
                    "Selecting previously unselected package {}.",
                    pkg.qualified()
                ))
                .await;
            }
            if i == 0 {
                read_database(rng, run, files).await;
            }
            let file = if numbered {
                format!("{i:0width$}-{}", pkg.deb_file())
            } else {
                pkg.deb_file()
            };
            unpack(rng, run, pkg, &file).await;
            go(appconfig)?;
        }
        packages.shuffle(rng);
        for pkg in &packages {
            setting_up(rng, run, pkg).await;
            go(appconfig)?;
        }
    }

    let n_triggers = rng.random_range(1..5);
    let triggers: Vec<&str> = TRIGGERS.sample(rng, n_triggers).copied().collect();
    for trigger in triggers {
        let kernel = run.distro.kernel(rng);
        // Containers don't have a kernel or initramfs to rebuild.
        if trigger == "initramfs-tools" && (run.container || kernel.is_none()) {
            continue;
        }
        let version = run.distro.trigger_version(rng, trigger);
        line(format!(
            "Processing triggers for {trigger} ({version}){}",
            run.ellipsis()
        ))
        .await;
        if let (true, Some(kernel)) = (trigger == "initramfs-tools", kernel) {
            line(format!(
                "update-initramfs: Generating /boot/initrd.img-{kernel}"
            ))
            .await;
            csleep(rng.random_range(2000..6000)).await;
        } else {
            csleep(rng.random_range(200..1500)).await;
        }
        go(appconfig)?;
    }
    Some(())
}

/// needrestart's report, shown after upgrades on Ubuntu.
async fn needrestart(rng: &mut ThreadRng) {
    line("Scanning processes...").await;
    csleep(rng.random_range(500..1500)).await;
    line("Scanning linux images...").await;
    csleep(rng.random_range(500..1500)).await;
    for message in [
        "Running kernel seems to be up-to-date.",
        "No services need to be restarted.",
        "No containers need to be restarted.",
        "No user sessions are running outdated binaries.",
        "No VM guests are running outdated hypervisor (qemu) binaries on this host.",
    ] {
        newline().await;
        line(message).await;
    }
}

async fn session(rng: &mut ThreadRng, appconfig: &AppConfig) -> Option<()> {
    let run = Run::new(rng);
    let install = rng.random_bool(0.4);
    let plan = Plan::new(rng, &run, install);
    let prompt = match (run.distro.is_kali(), run.container) {
        // Kali's two-line zsh prompt.
        (true, true) => format!("┌──(root㉿{})-[/]\r\n└─# ", gen_hex_string(rng, 12)),
        (true, false) => "┌──(kali㉿kali)-[~]\r\n└─$ ".to_string(),
        (false, true) => format!("root@{}:/# ", gen_hex_string(rng, 12)),
        (false, false) => format!("{} ", Paint::green("$").bold()),
    };

    type_command(rng, &prompt, &run.command("update")).await;
    update(rng, appconfig, &run, plan.upgradable()).await?;
    csleep(rng.random_range(500..1500)).await;

    // Kali's zsh setup leaves a blank line after each command's output.
    if run.distro.is_kali() {
        newline().await;
    }

    let yes = if run.assume_yes { " -y" } else { "" };
    let args = if install {
        format!("install{yes} {}", plan.requested.join(" "))
    } else {
        format!("upgrade{yes}")
    };
    type_command(rng, &prompt, &run.command(&args)).await;
    status(rng, &run, "Reading package lists").await;
    status(rng, &run, "Building dependency tree").await;
    status(rng, &run, "Reading state information").await;
    if !install {
        csleep(rng.random_range(200..800)).await;
        if run.style == Style::Classic {
            line("Calculating upgrade... Done").await;
        }
    }
    match run.style {
        Style::Classic => summary_classic(rng, &run, &plan, install).await,
        Style::Modern => summary_modern(rng, &run, &plan, install).await,
    }
    go(appconfig)?;

    let items: Vec<Item> = plan
        .packages()
        .filter(|p| !p.cached)
        .map(|p| Item::Get {
            desc: format!("{} amd64 {} {} {}", p.origin, p.name, p.arch, p.new),
            short: p.name.to_string(),
            size: p.size,
        })
        .collect();
    if !items.is_empty() {
        let total = acquire(rng, appconfig, &run, &items, run.distro.is_kali()).await?;
        fetched(rng, &run, total).await;
    }

    if run.container {
        if rng.random_bool(0.5) {
            debconf_noise(&run, Some(plan.packages().count())).await;
            line("Preconfiguring packages ...").await;
        } else {
            line("debconf: delaying package configuration, since apt-utils is not installed").await;
        }
    }

    dpkg(rng, appconfig, &run, &plan).await?;
    if run.is_ubuntu() && !run.container && rng.random_bool(0.6) {
        needrestart(rng).await;
    }
    Some(())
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
    fn sizes_match_apt_formatting() {
        assert_eq!(size_to_str(512, true), "512 B");
        assert_eq!(size_to_str(9_999, true), "9,999 B");
        assert_eq!(size_to_str(48_000, true), "48.0 kB");
        assert_eq!(size_to_str(123_456, true), "123 kB");
        assert_eq!(size_to_str(1_395_000, true), "1,395 kB");
        assert_eq!(size_to_str(17_500_000, true), "17.5 MB");
    }

    #[test]
    fn sizes_in_c_locale_are_not_grouped() {
        // From a real `apt update` / `apt upgrade` in an Ubuntu 26.04 container.
        assert_eq!(size_to_str(7_168, false), "7168 B");
        assert_eq!(size_to_str(1_052_000, false), "1052 kB");
        assert_eq!(size_to_str(20_100_000, false), "20.1 MB");
    }

    #[test]
    fn times_match_apt_formatting() {
        assert_eq!(time_to_str(4), "4s");
        assert_eq!(time_to_str(65), "1min 5s");
        assert_eq!(time_to_str(3725), "1h 2min 5s");
    }

    #[test]
    fn wrap_respects_width() {
        let names = vec!["libc6"; 40];
        for l in wrap(&names) {
            assert!(l.len() <= LINE_WIDTH);
            assert!(l.starts_with("  "));
        }
    }

    #[test]
    fn columns_match_apt_3() {
        // Real `apt upgrade` output from apt 3.2.1 on Ubuntu 26.04.
        let names = sorted(vec![
            "apt",
            "bsdutils",
            "gcc-16-base",
            "gpgv",
            "libapt-pkg7.0",
            "libblkid1",
            "libc-bin",
            "libc-gconv-modules-extra",
            "libc6",
            "libgcc-s1",
            "libmount1",
            "libsmartcols1",
            "libssl3t64",
            "libstdc++6",
            "libuuid1",
            "libzstd1",
            "login",
            "login.defs",
            "mount",
            "openssl-provider-legacy",
            "passwd",
            "perl-base",
            "tar",
            "util-linux",
        ]);
        assert_eq!(
            columns(&names),
            vec![
                "  apt            libc-bin                  libssl3t64  mount",
                "  bsdutils       libc-gconv-modules-extra  libstdc++6  openssl-provider-legacy",
                "  gcc-16-base    libc6                     libuuid1    passwd",
                "  gpgv           libgcc-s1                 libzstd1    perl-base",
                "  libapt-pkg7.0  libmount1                 login       tar",
                "  libblkid1      libsmartcols1             login.defs  util-linux",
            ]
        );
    }

    #[test]
    fn columns_match_apt_3_install() {
        // Real `apt install nginx` output from apt 3.0.4 on Debian 13. Five columns come to
        // exactly 80 characters.
        let names = sorted(vec![
            "iproute2",
            "krb5-locales",
            "libbpf1",
            "libcap2-bin",
            "libcom-err2",
            "libelf1t64",
            "libgssapi-krb5-2",
            "libk5crypto3",
            "libkeyutils1",
            "libkrb5-3",
            "libkrb5support0",
            "libmnl0",
            "libpam-cap",
            "libtirpc-common",
            "libtirpc3t64",
            "libxtables12",
            "nginx-common",
        ]);
        assert_eq!(
            columns(&names),
            vec![
                "  iproute2      libcom-err2       libkeyutils1     libpam-cap       nginx-common",
                "  krb5-locales  libelf1t64        libkrb5-3        libtirpc-common",
                "  libbpf1       libgssapi-krb5-2  libkrb5support0  libtirpc3t64",
                "  libcap2-bin   libk5crypto3      libmnl0          libxtables12",
            ]
        );
        assert_eq!(
            columns(&[
                "python3:any",
                "krb5-doc",
                "krb5-user",
                "fcgiwrap",
                "nginx-doc",
                "ssl-cert"
            ]),
            vec!["  python3:any  krb5-doc  krb5-user  fcgiwrap  nginx-doc  ssl-cert"]
        );
    }

    #[test]
    fn upgrade_versions_differ() {
        let mut rng = rng();
        for distro in DISTROS {
            for _ in 0..100 {
                let (old, new) = gen_versions(&mut rng, distro, true);
                assert_ne!(old.unwrap(), new);
            }
        }
    }

    #[test]
    fn epochs_are_encoded_in_file_names() {
        let pkg = Pkg {
            name: "openssh-client",
            arch: "amd64",
            old: None,
            new: "1:9.2p1-2+deb12u3".to_string(),
            size: 0,
            cached: false,
            origin: String::new(),
        };
        assert_eq!(
            pkg.deb_file(),
            "openssh-client_1%3a9.2p1-2+deb12u3_amd64.deb"
        );
    }

    #[test]
    fn perl_inc_wording_depends_on_version() {
        let resolute = DISTROS.iter().find(|d| d.suite == "resolute").unwrap();
        let bookworm = DISTROS.iter().find(|d| d.suite == "bookworm").unwrap();
        assert!(
            resolute
                .perl_inc()
                .starts_with("@INC entries checked: /etc/perl")
        );
        assert!(resolute.perl_inc().contains("/usr/share/perl/5.40 "));
        assert!(bookworm.perl_inc().starts_with("@INC contains: /etc/perl"));
        // Real output from an Ubuntu 20.04 container: perl-base comes last before Perl 5.32.
        let focal = DISTROS.iter().find(|d| d.suite == "focal").unwrap();
        assert_eq!(
            focal.perl_inc(),
            "@INC contains: /etc/perl /usr/local/lib/x86_64-linux-gnu/perl/5.30.0 \
             /usr/local/share/perl/5.30.0 /usr/lib/x86_64-linux-gnu/perl5/5.30 /usr/share/perl5 \
             /usr/lib/x86_64-linux-gnu/perl/5.30 /usr/share/perl/5.30 /usr/local/lib/site_perl \
             /usr/lib/x86_64-linux-gnu/perl-base"
        );
    }
}

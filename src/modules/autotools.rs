//! Pretend to build a GNU package with autotools: `./configure && make && make install`
use async_trait::async_trait;
use rand::rngs::ThreadRng;
use rand::seq::IndexedRandom;
use rand::{RngExt, rng};
use yansi::Paint;

use crate::args::AppConfig;
use crate::data::{AUTOTOOLS_CHECKS_LIST, AUTOTOOLS_OBJECTS_LIST};
use crate::io::{csleep, dprint, newline, print};
use crate::modules::Module;

/// Checks every configure script starts with, and their usual answers.
static TOOLCHAIN_CHECKS: &[(&str, &str)] = &[
    ("for a BSD-compatible install", "/usr/bin/install -c"),
    ("whether sleep supports fractional seconds", "yes"),
    ("filesystem timestamp resolution", "0.01"),
    ("whether build environment is sane", "yes"),
    ("for a race-free mkdir -p", "/usr/bin/mkdir -p"),
    ("for gawk", "no"),
    ("for mawk", "mawk"),
    ("whether make sets $(MAKE)", "yes"),
    ("whether make supports nested variables", "yes"),
    ("for gcc", "gcc"),
    ("whether the C compiler works", "yes"),
    ("for C compiler default output file name", "a.out"),
    ("for suffix of executables", ""),
    ("whether we are cross compiling", "no"),
    ("for suffix of object files", "o"),
    ("whether the compiler supports GNU C", "yes"),
    ("whether gcc accepts -g", "yes"),
    ("for gcc option to enable C23 features", "none needed"),
    ("whether gcc understands -c and -o together", "yes"),
    ("dependency style of gcc", "gcc3"),
    ("build system type", "x86_64-pc-linux-gnu"),
    ("host system type", "x86_64-pc-linux-gnu"),
    ("how to run the C preprocessor", "gcc -E"),
    ("for grep that handles long lines and -e", "/usr/bin/grep"),
    ("for egrep", "/usr/bin/grep -E"),
];

/// What libtool's macros add to configure.
static LIBTOOL_CHECKS: &[(&str, &str)] = &[
    ("how to print strings", "printf"),
    ("for a sed that does not truncate output", "/usr/bin/sed"),
    ("for fgrep", "/usr/bin/grep -F"),
    ("for ld used by gcc", "/usr/bin/x86_64-linux-gnu-ld"),
    (
        "if the linker (/usr/bin/x86_64-linux-gnu-ld) is GNU ld",
        "yes",
    ),
    (
        "for BSD- or MS-compatible name lister (nm)",
        "/usr/bin/nm -B",
    ),
    ("the name lister (/usr/bin/nm -B) interface", "BSD nm"),
    ("the maximum length of command line arguments", "1572864"),
    ("how to recognize dependent libraries", "pass_all"),
    ("for archiver @FILE support", "@"),
    ("for sysroot", "no"),
    ("for objdir", ".libs"),
    ("for gcc option to produce PIC", "-fPIC -DPIC"),
    ("if gcc PIC flag -fPIC -DPIC works", "yes"),
    ("if gcc static flag -static works", "yes"),
    ("dynamic linker characteristics", "GNU/Linux ld.so"),
    ("how to hardcode library paths into programs", "immediate"),
    ("whether stripping libraries is possible", "yes"),
    ("if libtool supports shared libraries", "yes"),
    ("whether to build shared libraries", "yes"),
    ("whether to build static libraries", "yes"),
];

static COREUTILS_TOOLS: &[&str] = &[
    "basename", "cat", "chgrp", "chmod", "chown", "cksum", "comm", "cp", "csplit", "cut", "date",
    "dd", "df", "dirname", "du", "echo", "env", "expand", "expr", "factor", "fmt", "head", "id",
    "join", "kill", "link", "ln", "ls", "md5sum", "mkdir", "mktemp", "mv", "nl", "nproc", "od",
    "paste", "printf", "pwd", "rm", "rmdir", "seq", "shuf", "sleep", "sort", "split", "stat",
    "tac", "tail", "tee", "touch", "tr", "true", "uname", "uniq", "wc", "whoami", "yes",
];

static LIBRARIES: &[(&str, &str)] = &[
    ("libunistring", "1.3"),
    ("libidn2", "2.3.8"),
    ("gdbm", "1.26"),
    ("libtasn1", "4.20.0"),
];

static LOCALES: &[&str] = &[
    "af", "be", "bg", "ca", "cs", "da", "de", "el", "eo", "es", "fi", "fr", "ga", "gl", "hu", "id",
    "it", "ja", "ko", "nb", "nl", "pl", "pt", "pt_BR", "ro", "ru", "sk", "sl", "sv", "tr", "uk",
    "vi", "zh_CN", "zh_TW",
];

const WARNINGS: &str = "-Wno-cast-qual -Wno-conversion -Wno-float-equal -Wno-sign-compare \
                        -Wno-undef -Wno-unused-function -Wno-unused-parameter";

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

/// Print `checking …... ` and, after the test has "run", its answer.
async fn check(rng: &mut ThreadRng, description: &str, answer: &str) {
    print(format!("checking {description}... ")).await;
    // configure races through most checks and stalls on a few.
    let pause = if rng.random_bool(0.05) {
        rng.random_range(200..900)
    } else {
        rng.random_range(5..40)
    };
    csleep(pause).await;
    line(answer).await;
}

fn random_answer(rng: &mut ThreadRng) -> &'static str {
    match rng.random_range(0..100) {
        0..72 => "yes",
        72..86 => "no",
        86..94 => "(cached) yes",
        94..96 => "(cached) no",
        96..99 => "guessing yes",
        _ => "guessing no",
    }
}

/// Object names from real gnulib and libunistring builds.
fn objects(rng: &mut ThreadRng, count: usize) -> Vec<&'static str> {
    AUTOTOOLS_OBJECTS_LIST.sample(rng, count).copied().collect()
}

async fn configure(
    rng: &mut ThreadRng,
    appconfig: &AppConfig,
    libtool: bool,
    config_files: &[&str],
) -> Option<()> {
    for (description, answer) in TOOLCHAIN_CHECKS {
        check(rng, description, answer).await;
    }
    if libtool {
        for (description, answer) in LIBTOOL_CHECKS {
            check(rng, description, answer).await;
        }
    }
    // A random subset of the remaining checks, kept in their original order.
    let count = rng.random_range(150..AUTOTOOLS_CHECKS_LIST.len());
    let mut picked: Vec<usize> = (0..AUTOTOOLS_CHECKS_LIST.len())
        .collect::<Vec<_>>()
        .sample(rng, count)
        .copied()
        .collect();
    picked.sort_unstable();
    for index in picked {
        let answer = random_answer(rng);
        check(rng, AUTOTOOLS_CHECKS_LIST[index], answer).await;
        go(appconfig)?;
    }
    if rng.random_bool(0.5) {
        line("configure: WARNING: libacl development library was not found or not usable.").await;
        line("configure: WARNING: GNU coreutils will be built without ACL support.").await;
    }
    line("configure: creating ./config.status").await;
    for file in config_files {
        line(format!("config.status: creating {file}")).await;
        csleep(rng.random_range(20..120)).await;
    }
    line("config.status: executing depfiles commands").await;
    if libtool {
        line("config.status: executing libtool commands").await;
    }
    Some(())
}

/// coreutils-style build with automake's quiet rules (`CC`, `CCLD`, …).
async fn make_quiet(rng: &mut ThreadRng, appconfig: &AppConfig, dir: &str) -> Option<()> {
    line("make  all-recursive").await;
    line(format!("make[1]: Entering directory '{dir}'")).await;
    line("Making all in po").await;
    line(format!("make[2]: Entering directory '{dir}/po'")).await;
    line("make[2]: Nothing to be done for 'all'.").await;
    line(format!("make[2]: Leaving directory '{dir}/po'")).await;
    line("Making all in .").await;
    line(format!("make[2]: Entering directory '{dir}'")).await;

    let headers = [
        "alloca.h",
        "ctype.h",
        "dirent.h",
        "fcntl.h",
        "inttypes.h",
        "limits.h",
    ];
    for header in headers {
        line(format!("  GEN      lib/{header}")).await;
        csleep(rng.random_range(10..60)).await;
    }
    let count = rng.random_range(40..AUTOTOOLS_OBJECTS_LIST.len());
    for object in objects(rng, count) {
        line(format!("  CC       lib/libcoreutils_a-{object}.o")).await;
        csleep(rng.random_range(30..250)).await;
        go(appconfig)?;
    }
    line("  AR       lib/libcoreutils.a").await;
    let count = rng.random_range(15..COREUTILS_TOOLS.len());
    let tools: Vec<&str> = COREUTILS_TOOLS.sample(rng, count).copied().collect();
    for stage in ["CC", "CCLD"] {
        for tool in &tools {
            let target = if stage == "CC" {
                format!("src/{tool}.o")
            } else {
                format!("src/{tool}")
            };
            line(format!("  {stage:<8} {target}")).await;
            csleep(rng.random_range(30..200)).await;
            go(appconfig)?;
        }
    }
    for tool in &tools {
        line(format!("  GEN      man/{tool}.1")).await;
        csleep(rng.random_range(10..60)).await;
    }
    line(format!("make[2]: Leaving directory '{dir}'")).await;
    line(format!("make[1]: Leaving directory '{dir}'")).await;
    Some(())
}

/// Library build with libtool's full command lines.
async fn make_libtool(
    rng: &mut ThreadRng,
    appconfig: &AppConfig,
    dir: &str,
    lib: &str,
    soversion: &str,
) -> Option<()> {
    let flags = format!("-DHAVE_CONFIG_H -I. -I..  {WARNINGS} -g -O2");
    line("make  all-recursive").await;
    line("Making all in lib").await;
    line(format!("make[2]: Entering directory '{dir}/lib'")).await;
    let count = rng.random_range(40..AUTOTOOLS_OBJECTS_LIST.len());
    let objs = objects(rng, count);
    for obj in &objs {
        line(format!(
            "/bin/bash ../libtool  --tag=CC   --mode=compile gcc {flags} -c -o {lib}_la-{obj}.lo `test -f '{obj}.c' || echo './'`{obj}.c"
        ))
        .await;
        line(format!(
            "libtool: compile:  gcc {flags} -c {obj}.c  -fPIC -DPIC -o .libs/{lib}_la-{obj}.o"
        ))
        .await;
        line(format!(
            "libtool: compile:  gcc {flags} -c {obj}.c -o {lib}_la-{obj}.o >/dev/null 2>&1"
        ))
        .await;
        csleep(rng.random_range(50..300)).await;
        go(appconfig)?;
    }
    let pic: Vec<String> = objs
        .iter()
        .map(|o| format!(".libs/{lib}_la-{o}.o"))
        .collect();
    let major = soversion.split('.').next().unwrap_or("0");
    line(format!(
        "libtool: link: gcc -shared  -fPIC -DPIC  {}   -g -O2   -Wl,-soname -Wl,{lib}.so.{major} -o .libs/{lib}.so.{soversion}",
        pic.join(" ")
    ))
    .await;
    csleep(rng.random_range(500..1500)).await;
    for link in [format!("{lib}.so.{major}"), format!("{lib}.so")] {
        line(format!(
            "libtool: link: (cd \".libs\" && rm -f \"{link}\" && ln -s \"{lib}.so.{soversion}\" \"{link}\")"
        ))
        .await;
    }
    line(format!(
        "libtool: link: ar cr .libs/{lib}.a  {}",
        pic.join(" ").replace(".libs/", "")
    ))
    .await;
    line(format!("libtool: link: ranlib .libs/{lib}.a")).await;
    line(format!(
        "libtool: link: ( cd \".libs\" && rm -f \"{lib}.la\" && ln -s \"../{lib}.la\" \"{lib}.la\" )"
    ))
    .await;
    line(format!("make[2]: Leaving directory '{dir}/lib'")).await;
    Some(())
}

async fn install_quiet(rng: &mut ThreadRng) {
    line("Making install in po").await;
    let count = rng.random_range(5..LOCALES.len());
    for locale in LOCALES.sample(rng, count) {
        line(format!(
            "installing {locale}.gmo as /usr/local/share/locale/{locale}/LC_MESSAGES/coreutils.mo"
        ))
        .await;
        csleep(rng.random_range(10..60)).await;
    }
    line("Making install in .").await;
    line(" /usr/bin/mkdir -p '/usr/local/bin'").await;
    let tools: Vec<String> = COREUTILS_TOOLS.iter().map(|t| format!("src/{t}")).collect();
    line(format!(
        "  src/ginstall -c {} '/usr/local/bin'",
        tools.join(" ")
    ))
    .await;
    csleep(rng.random_range(300..1000)).await;
    line(" /usr/bin/mkdir -p '/usr/local/share/man/man1'").await;
    let pages: Vec<String> = COREUTILS_TOOLS
        .iter()
        .map(|t| format!("man/{t}.1"))
        .collect();
    line(format!(
        " src/ginstall -c -m 644 {} '/usr/local/share/man/man1'",
        pages.join(" ")
    ))
    .await;
}

async fn install_libtool(rng: &mut ThreadRng, lib: &str, soversion: &str) {
    let major = soversion.split('.').next().unwrap_or("0");
    line("Making install in lib").await;
    line(" /usr/bin/mkdir -p '/usr/local/lib'").await;
    line(format!(
        " /bin/bash ../libtool   --mode=install /usr/bin/install -c   {lib}.la '/usr/local/lib'"
    ))
    .await;
    let so = format!("{lib}.so.{soversion}");
    line(format!(
        "libtool: install: /usr/bin/install -c .libs/{so} /usr/local/lib/{so}"
    ))
    .await;
    for link in [format!("{lib}.so.{major}"), format!("{lib}.so")] {
        line(format!(
            "libtool: install: (cd /usr/local/lib && {{ ln -s -f {so} {link} || {{ rm -f {link} && ln -s {so} {link}; }}; }})"
        ))
        .await;
    }
    line(format!(
        "libtool: install: /usr/bin/install -c .libs/{lib}.lai /usr/local/lib/{lib}.la"
    ))
    .await;
    line(format!(
        "libtool: install: /usr/bin/install -c .libs/{lib}.a /usr/local/lib/{lib}.a"
    ))
    .await;
    line(format!("libtool: install: ranlib /usr/local/lib/{lib}.a")).await;
    line("libtool: finish: PATH=\"/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/sbin\" ldconfig -n /usr/local/lib").await;
    csleep(rng.random_range(300..1000)).await;
    let rule = "-".repeat(70);
    for text in [
        rule.as_str(),
        "Libraries have been installed in:",
        "   /usr/local/lib",
        "",
        "If you ever happen to want to link against installed libraries",
        "in a given directory, LIBDIR, you must either use libtool, and",
        "specify the full pathname of the library, or use the '-LLIBDIR'",
        "flag during linking and do at least one of the following:",
        "   - add LIBDIR to the 'LD_LIBRARY_PATH' environment variable",
        "     during execution",
        "   - add LIBDIR to the 'LD_RUN_PATH' environment variable",
        "     during linking",
        "   - use the '-Wl,-rpath -Wl,LIBDIR' linker flag",
        "   - have your system administrator add LIBDIR to '/etc/ld.so.conf'",
        "",
        "See any operating system documentation about shared libraries for",
        "more information, such as the ld(1) and ld.so(8) manual pages.",
        rule.as_str(),
    ] {
        line(text).await;
    }
    line(" /usr/bin/mkdir -p '/usr/local/include'").await;
}

async fn session(rng: &mut ThreadRng, appconfig: &AppConfig) -> Option<()> {
    // Either a coreutils-style program build or a libtool library build.
    let libtool = rng.random_bool(0.5);
    let (name, version) = if libtool {
        *LIBRARIES.choose(rng).unwrap()
    } else {
        ("coreutils", "9.12")
    };
    let dir = format!("/usr/src/{name}-{version}");
    let lib = if name.starts_with("lib") {
        name.to_string()
    } else {
        format!("lib{name}")
    };
    let soversion = format!(
        "{}.{}.{}",
        rng.random_range(0..8),
        rng.random_range(0..10),
        rng.random_range(0..5)
    );
    let config_files: &[&str] = if libtool {
        &["Makefile", "lib/Makefile", "tests/Makefile", "config.h"]
    } else {
        &[
            "Makefile",
            "po/Makefile.in",
            "gnulib-tests/Makefile",
            "lib/config.h",
        ]
    };

    type_command(rng, "./configure").await;
    configure(rng, appconfig, libtool, config_files).await?;
    let jobs = rng.random_range(2..17);
    type_command(rng, &format!("make -j{jobs}")).await;
    if libtool {
        make_libtool(rng, appconfig, &dir, &lib, &soversion).await?;
    } else {
        make_quiet(rng, appconfig, &dir).await?;
    }
    type_command(rng, "sudo make install").await;
    if libtool {
        install_libtool(rng, &lib, &soversion).await;
    } else {
        install_quiet(rng).await;
    }
    Some(())
}

pub struct Autotools;

#[async_trait(?Send)]
impl Module for Autotools {
    fn name(&self) -> &'static str {
        "autotools"
    }

    fn signature(&self) -> String {
        "./configure && make && sudo make install".to_string()
    }

    async fn run(&self, appconfig: &AppConfig) {
        let mut rng = rng();
        let _ = session(&mut rng, appconfig).await;
    }
}

//! MPX. One local application, no package downloads and no network listeners.
#[cfg(test)]
mod audio_tests;
mod catalog;
pub use catalog::display;
#[cfg(test)]
mod catalog_tests;
mod codec;
pub mod continuous;
#[cfg(target_os = "macos")]
mod desktop;
mod extra;
mod flac;
#[cfg(unix)]
mod intake_transfer;
mod json;
#[cfg(target_os = "macos")]
mod mac;
mod organize;
#[cfg(target_os = "macos")]
mod output;
mod playlists;
mod probe;
mod room;
mod runtime;
#[cfg(test)]
mod scale_tests;
mod session_cli;
#[cfg(unix)]
mod storage;
#[cfg(windows)]
#[path = "windows.rs"]
mod storage;
mod transport;
mod version;
mod wizard;
use catalog::{scan, Engine};
#[cfg(target_os = "macos")]
use desktop::{desktop_request, desktop_rescan};
use std::path::{Path, PathBuf};
use version::VERSION;
type Result<T> = std::result::Result<T, &'static str>;

#[cfg(test)]
fn reply(engine: &Engine, line: &[u8]) -> String {
    transport::reply(engine, line).line
}
fn execute() -> Result<()> {
    let args = std::env::args_os()
        .skip(1)
        .map(|x| x.into_string().map_err(|_| "invalid"))
        .collect::<Result<Vec<_>>>()?;
    let action = args
        .first()
        .map(String::as_str)
        .unwrap_or(if cfg!(target_os = "macos") {
            "open"
        } else if cfg!(windows) {
            "--help"
        } else {
            "start"
        });
    // emptyDir is owned by the kubelet. Give each disposable release
    // a private child, keeping retained PVC validation identical to index.
    #[cfg(unix)]
    let state = match std::env::var_os("MPX_DISPOSABLE") {
        None => Path::new("/var/lib/mpx"),
        Some(v) if v == "1" => {
            let dir = Path::new("/var/lib/mpx/disposable");
            if action == "start" {
                storage::subdir(dir)?;
            }
            dir
        }
        Some(_) => return Err("invalid"),
    };
    match action {
        "listener" => runtime::listener::run(&args[1..]),
        "session" => session_cli::run(&args[1..]),
        #[cfg(unix)]
        "intake-transfer" => intake_transfer::run(&args[1..]),
        "join-flac" => {
            let paths: Vec<_> = args[1..].iter().map(PathBuf::from).collect();
            let mut out = std::io::BufWriter::with_capacity(65536, std::io::stdout().lock());
            continuous::stream(&paths, &mut out).map(drop)
        }
        #[cfg(target_os = "macos")]
        "output-info" if args.len() == 1 => output::info(),
        #[cfg(target_os = "macos")]
        "play-native" if args.len() > 1 => {
            let paths: Vec<_> = args[1..].iter().map(PathBuf::from).collect();
            output::play(&paths)
        }
        "decode-flac" if args.len() == 1 => {
            use std::io::{BufReader, BufWriter, Write};
            let mut out = BufWriter::with_capacity(65536, std::io::stdout().lock());
            let frames = flac::decode(
                BufReader::with_capacity(65536, std::io::stdin().lock()),
                &mut out,
            )?;
            out.flush().map_err(|_| storage::IO)?;
            eprintln!("{{\"event\":\"decoded\",\"frames\":{frames}}}");
            Ok(())
        }
        "-V" | "--version" => {
            println!("MPX {VERSION}");
            Ok(())
        }
        "-h" | "--help" => {
            print!("{}", wizard::greeting());
            #[cfg(windows)]
            println!("MPX {VERSION}\n  index MEDIA DIRECTORY [--defer-hash]\n  coverage INDEX_DIR\n  serve DIRECTORY    private standard input and output\n  decode-flac        stdin FLAC to stdout integer PCM\n  join-flac FILE...  matching FLAC files to continuous stdout PCM");
            #[cfg(unix)]
            println!("MPX {VERSION}\n  decode-flac      stdin FLAC to stdout integer PCM\n  join-flac FILE...    matching FLAC files to continuous stdout PCM\n  index MEDIA DIRECTORY [--defer-hash]\n  coverage INDEX_DIR   aggregate catalog counts only\n  serve DIRECTORY\n  open [DIRECTORY]     macOS\n  start | check | health | scan | proxy     Linux container");
            println!(
                "  session N state | session N ACTION [VALUE] --client ID    emit one JSON request"
            );
            println!("    play, pause, next, take, select ID, enqueue ID, seek MS    prior reply on stdin");
            println!("  listener DIRECTORY LIBRARY SLOT SECONDS [--control|--selected [--timing]|--published SHA256 [--timing]]    local scoped stdio");
            #[cfg(unix)]
            println!("  intake-transfer SUFFIX LOCK PUBLISHER -- RECEIVER [ARG...]   confirmed copy on stdin");
            #[cfg(target_os = "macos")]
            println!("  output-info     current output formats and rates\n  play-native FILE...     same-format local FLAC on current output");
            Ok(())
        }
        "index" if args.len() == 3 || args.len() == 4 && args[3] == "--defer-hash" => {
            let source = storage::local(Path::new(&args[1]))?;
            let path = PathBuf::from(&args[2]);
            let parent = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            let parent = storage::local(parent)?;
            if parent.starts_with(&source) || source.parent().is_none() {
                return Err("invalid");
            }
            let dir = parent.join(path.file_name().ok_or("invalid")?);
            #[cfg(windows)]
            storage::separate(&dir, &source)?;
            storage::state_dir(&dir)?;
            scan(&dir, &source, args.len() == 4)?;
            Ok(())
        }
        "coverage" if args.len() == 2 => {
            let counts = extra::coverage(Path::new(&args[1]))?;
            println!("{}", counts.stringify());
            Ok(())
        }
        "serve" if args.len() == 2 => runtime::run("serve", &storage::local(Path::new(&args[1]))?),
        #[cfg(target_os = "macos")]
        "open" if args.len() <= 2 => desktop::open(args.get(1).map(PathBuf::from)),
        #[cfg(unix)]
        "start" | "proxy" | "serve" | "scan" | "health" | "check" if args.len() <= 1 => {
            runtime::run(action, state)
        }
        _ => Err("invalid"),
    }
}
fn main() {
    std::panic::set_hook(Box::new(|_| {
        eprintln!("{{\"event\":\"error\",\"stage\":\"internal\"}}")
    }));
    if let Err(e) = execute() {
        eprintln!("{{\"event\":\"error\",\"error\":\"{e}\"}}");
        std::process::exit(1);
    }
}

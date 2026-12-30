#![forbid(unsafe_code)]

mod config;
mod gallery;
mod gallery_style;
mod picker;
mod renderer;
mod session;
mod smooth_wheel;
mod wallpaper;

use std::{
    env,
    process::ExitCode,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Result, bail};
use session::Session;

fn run() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.as_slice() {
        [] => gallery::run()?,
        [arg] if arg == "restore" => {
            let session = Session::current()?;
            if let Some(instance) = session.claim()? {
                renderer::run(config::path()?, instance)?;
            } else {
                let deadline = Instant::now() + Duration::from_secs(8);
                loop {
                    if let Some(stream) = session.connect()? {
                        session::restore(stream)?;
                        break;
                    }
                    if Instant::now() >= deadline {
                        bail!("the existing Veil renderer did not become ready");
                    }
                    thread::sleep(Duration::from_millis(50));
                }
            }
        }
        [arg] if arg == "--help" || arg == "-h" => {
            println!(
                "Usage: veil [restore]\n\nWithout an argument, Veil opens the wallpaper gallery.\nrestore  Load saved wallpaper and keep the renderer running."
            );
        }
        [arg] if arg == "--version" || arg == "-V" => {
            println!("veil {}", env!("CARGO_PKG_VERSION"))
        }
        _ => bail!("usage: veil [restore]"),
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("veil: {err:#}");
            ExitCode::FAILURE
        }
    }
}

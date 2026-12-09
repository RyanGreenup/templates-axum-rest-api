//! Command line entry point for `axum-1`.
//!
//! This crate stays thin: it parses arguments, owns the async runtime, hands
//! the `axum_1` application to `http_server` and prints the result.

mod args;

use std::error::Error;
use std::io;
use std::process::ExitCode;

use clap::{CommandFactory, Parser};
use http_server::{Listeners, SocketAddrs, check_ready, serve, shutdown_signal};
use tracing_subscriber::filter::LevelFilter;

use crate::args::{Cli, Command};

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    init_logging(cli.verbose);
    match run(cli.command).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            report(error.as_ref());
            ExitCode::FAILURE
        }
    }
}

async fn run(command: Command) -> Result<(), Box<dyn Error>> {
    match command {
        Command::Serve(args) => {
            let app = axum_1::app();

            let listeners = Listeners::bind(args.addrs(), args.limits()).await?;
            let SocketAddrs { api, probes } = listeners.local_addrs();
            println!("listening on http://{api}");
            println!("probes on http://{probes}");
            serve(listeners, app)
                .with_graceful_shutdown(shutdown_signal())
                .await;
        }
        Command::Ready(args) => check_ready(args.probes()).await?,
        Command::Completions { shell } => {
            clap_complete::generate(
                shell,
                &mut Cli::command(),
                env!("CARGO_BIN_NAME"),
                &mut io::stdout(),
            );
        }
    }
    Ok(())
}

/// Sends the log to stderr, so that stdout holds only the output of the command.
fn init_logging(verbose: u8) {
    let level = match verbose {
        0 => LevelFilter::INFO,
        1 => LevelFilter::DEBUG,
        _ => LevelFilter::TRACE,
    };
    tracing_subscriber::fmt()
        .with_max_level(level)
        .with_writer(io::stderr)
        .init();
}

/// Prints an error and each of its causes to stderr, one per line.
fn report(error: &dyn Error) {
    eprintln!("error: {error}");
    let mut cause = error.source();
    while let Some(error) = cause {
        eprintln!("  caused by: {error}");
        cause = error.source();
    }
}

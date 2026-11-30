//! Command line entry point for `axum-1`.
//!
//! This crate stays thin: it parses arguments, owns the async runtime, calls
//! into the `axum_1` library and prints the result.

mod args;

use std::error::Error;
use std::io;
use std::process::ExitCode;

use axum_1::{Server, ServerError, shutdown_signal};
use clap::{CommandFactory, Parser};
use tracing_subscriber::filter::LevelFilter;

use crate::args::{Cli, Command};

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    init_logging(cli.verbose);
    match run(cli.command).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            report(&error);
            ExitCode::FAILURE
        }
    }
}

async fn run(command: Command) -> Result<(), ServerError> {
    match command {
        Command::Serve(serve) => {
            let server = Server::bind(serve.addr(), serve.probe_addr(), serve.limits()).await?;
            println!("listening on http://{}", server.local_addr());
            println!("probes on http://{}", server.probe_addr());
            server.run(shutdown_signal()).await;
        }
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

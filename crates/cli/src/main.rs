//! Command line entry point for `axum-1`.
//!
//! This crate stays thin: it parses arguments, calls into the
//! `axum_1` library and prints the result.

mod args;

use std::error::Error;
use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};

use clap::{CommandFactory, Parser};

use axum_1::serve;

use crate::args::{Cli, Command};

fn main() -> Result<(), Box<dyn Error>> {
    let cli = Cli::parse();
    let _ = (cli.git_dir, cli.verbose, cli.token, cli.format);
    match cli.command {
        Command::Serve { host, port } => {
            serve(Some(SocketAddrV4::new(
                host.unwrap_or(Ipv4Addr::LOCALHOST),
                port.unwrap_or(0),
            )))?;
        }
        Command::Push { dir: _, quiet: _ } => todo!(),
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

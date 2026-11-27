//! Command line entry point for `axum-1`.
//!
//! This crate stays thin: it parses arguments, calls into the
//! `axum_1` library and prints the result.

mod args;

use std::error::Error;
use std::io;

use clap::{CommandFactory, Parser};

use axum_1::add;

use crate::args::{Cli, Command, Format};

fn main() -> Result<(), Box<dyn Error>> {
    let cli = Cli::parse();
    let _ = (cli.git_dir, cli.verbose, cli.token);
    match cli.command {
        Command::Add { a, b } => {
            let sum = add(a, b);
            match cli.format {
                Format::Text => println!("{}", sum.total),
                Format::Json => println!("{}", serde_json::to_string(&sum)?),
            }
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

// Project: gree-local
// File: src/bin/gree-ac.rs
// Description: Process entry point: parses arguments, runs, maps errors to exit codes.
// Author: Jan Alexandr Kopřiva
// License: AGPL-3.0-or-later

use gree_local::{cli, run_with_retry, selftest, Error};
use std::process::exit;

fn main() {
    let argv: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    if argv.iter().any(|a| a == "--selftest") {
        selftest();
        return;
    }
    let args = match cli::parse(&argv) {
        Ok(args) => args,
        Err(e) => {
            print!("{}", e.stdout);
            eprint!("{}", e.stderr);
            exit(e.code);
        }
    };
    match run_with_retry(&args) {
        Ok(()) => {}
        Err(Error::Exit(msg)) => {
            eprintln!("{msg}");
            exit(1);
        }
        Err(Error::Fatal(msg) | Error::Retry(msg)) => {
            let msg = if msg.is_empty() { "timed out" } else { &msg };
            eprintln!("error: {msg}");
            exit(1);
        }
    }
}

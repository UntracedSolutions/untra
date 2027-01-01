//! Бинарник `untra`: вся командная строка — в библиотеке крейта, той же, что у `untra.dll` (ADR 130).
#![forbid(unsafe_code)]

use std::process::ExitCode;

fn main() -> ExitCode {
    let code = untra_cli::main(std::env::args_os().collect());
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

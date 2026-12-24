//! `dsm`: scans drives and folders and reports what uses the space. It cannot change files,
//! apart from writing the reports the user asks for.
#![forbid(unsafe_code)]

#[cfg(windows)]
mod app;

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    app::main()
}

#[cfg(not(windows))]
fn main() {
    eprintln!("dsm works on Windows only.");
    std::process::exit(2);
}

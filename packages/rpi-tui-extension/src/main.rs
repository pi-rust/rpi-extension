fn main() -> std::process::ExitCode {
    let result = rpi_tui_extension::run_cli(std::env::args_os().skip(1));
    if let Err(error) = result {
        eprintln!("rpi-tui: {error}");
        std::process::ExitCode::FAILURE
    } else {
        std::process::ExitCode::SUCCESS
    }
}

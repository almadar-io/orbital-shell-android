fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("verify-bundle") {
        let Some(dir) = args.get(2) else {
            eprintln!("usage: orb-shell-android verify-bundle <native-gpu/android dir>");
            return std::process::ExitCode::from(2);
        };
        return match orbital_shell_android::verify_bundle(std::path::Path::new(dir)) {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("verify-bundle: {error}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    orbital_core_base::shell_protocol::run(&orbital_shell_android::shell_program::AndroidProgram)
}

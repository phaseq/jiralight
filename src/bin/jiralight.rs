#[path = "web/server.rs"]
mod server;

fn main() -> std::process::ExitCode {
    if std::env::args_os().len() > 1 {
        eprintln!("Usage: jiralight");
        return std::process::ExitCode::FAILURE;
    }
    match server::run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("JiraLight: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

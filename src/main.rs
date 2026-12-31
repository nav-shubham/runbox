use clap::Parser;
use runbox::cli::{dispatch, Cli};
use runbox::update::cleanup_old_binary;

#[cfg(unix)]
fn reset_sigpipe() {
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
}

fn main() {
    #[cfg(unix)]
    reset_sigpipe();
    cleanup_old_binary();
    let cli = Cli::parse();
    std::process::exit(dispatch(cli));
}

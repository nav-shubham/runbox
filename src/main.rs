use clap::Parser;
use runbox::cli::{dispatch, Cli};
use runbox::update::cleanup_old_binary;

fn main() {
    cleanup_old_binary();
    let cli = Cli::parse();
    std::process::exit(dispatch(cli));
}

use clap::Parser;
use pytool::cli::{dispatch, Cli};
use pytool::update::cleanup_old_binary;

fn main() {
    cleanup_old_binary();
    let cli = Cli::parse();
    std::process::exit(dispatch(cli));
}

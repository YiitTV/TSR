use std::{env, io, path::PathBuf, process::ExitCode};

use mc_protocol::version::{DATA_VERSION, GAME_VERSION, PROTOCOL_VERSION};
use mc_server::{Config, Server};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    match parse_args()? {
        Action::Help => {
            println!("mc-server [--config PATH] [--print-protocol] [--help]");
            Ok(())
        }
        Action::PrintProtocol => {
            println!(
                "game_version={GAME_VERSION} protocol={PROTOCOL_VERSION} data_version={DATA_VERSION}"
            );
            Ok(())
        }
        Action::Run { config_path } => {
            let config = Config::load(&config_path)?;
            tracing_subscriber::fmt()
                .with_env_filter(EnvFilter::try_new(&config.logging.level)?)
                .with_target(false)
                .try_init()?;
            let root = config_path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(std::path::Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from("."));
            Server::with_root(config, root)?.run().await?;
            Ok(())
        }
    }
}

enum Action {
    Run { config_path: PathBuf },
    PrintProtocol,
    Help,
}

fn parse_args() -> io::Result<Action> {
    let mut config_path = PathBuf::from("server.toml");
    let mut print_protocol = false;
    let mut args = env::args().skip(1);
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--config" => {
                let path = args.next().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "--config requires a path")
                })?;
                config_path = PathBuf::from(path);
            }
            "--print-protocol" => print_protocol = true,
            "--help" | "-h" => return Ok(Action::Help),
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("unknown argument: {argument}"),
                ));
            }
        }
    }
    if print_protocol {
        Ok(Action::PrintProtocol)
    } else {
        Ok(Action::Run { config_path })
    }
}

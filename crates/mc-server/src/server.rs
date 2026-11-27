use std::{io, sync::Arc};

use tokio::{net::TcpListener, signal, sync::Semaphore};
use tracing::{debug, info, warn};

use crate::{
    Config,
    authentication::LoginService,
    connection,
    world::{World, WorldError},
};

#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    #[error(transparent)]
    Authentication(#[from] crate::authentication::AuthenticationError),
    #[error(transparent)]
    World(#[from] WorldError),
}

pub struct Server {
    config: Arc<Config>,
    login: Arc<LoginService>,
    world: Arc<World>,
}

impl Server {
    pub fn new(config: Config) -> Result<Self, ServerError> {
        let login = Arc::new(LoginService::new(config.login.clone())?);
        let world = Arc::new(World::open(config.world.clone())?);
        Ok(Self {
            config: Arc::new(config),
            login,
            world,
        })
    }

    pub async fn run(self) -> io::Result<()> {
        let listener = TcpListener::bind(self.config.network.bind).await?;
        let address = listener.local_addr()?;
        let permits = Arc::new(Semaphore::new(self.config.network.max_connections));
        info!(%address, version = mc_protocol::version::GAME_VERSION, "server listening");
        if !self.login.online_mode() {
            warn!("offline mode is enabled; player identities are not authenticated");
        }

        loop {
            tokio::select! {
                signal = signal::ctrl_c() => {
                    match signal {
                        Ok(()) => info!("shutdown requested"),
                        Err(error) => warn!(%error, "could not listen for shutdown signal"),
                    }
                    return Ok(());
                }
                accepted = listener.accept() => {
                    match accepted {
                        Ok((stream, peer)) => {
                            let permit = match permits.clone().try_acquire_owned() {
                                Ok(permit) => permit,
                                Err(_) => {
                                    warn!(%peer, "connection rejected because the connection limit was reached");
                                    continue;
                                }
                            };
                            let config = self.config.clone();
                            let login = self.login.clone();
                            let world = self.world.clone();
                            tokio::spawn(async move {
                                let _permit = permit;
                                if let Err(error) = connection::handle(stream, config, login, world, peer.ip()).await {
                                    debug!(%peer, %error, "connection closed");
                                }
                            });
                        }
                        Err(error) => warn!(%error, "could not accept connection"),
                    }
                }
            }
        }
    }
}
